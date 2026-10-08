//! Injects the controller's input on the sharer with `SendInput`.
//!
//! Two threads while a controller exists:
//! * **worker** — applies [`InputEvent`]s in order and remembers which keys/buttons it holds, so
//!   they can all be released on handover, disconnect or local override.
//! * **hooks** — low-level mouse/keyboard hooks that notice *physical* input on the sharer
//!   (injected events carry the `INJECTED` flag). While the sharer's own mouse or keyboard was
//!   used within [`LOCAL_OVERRIDE`], remote input is dropped ("local input wins"). The same thread
//!   owns the global revoke hotkey (Ctrl+Alt+Esc).
//!
//! The hook callbacks only store a timestamp: Windows silently removes low-level hooks that are
//! slow to return.

use std::collections::BTreeSet;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use ss_protocol::{InputEvent, MouseButton};
use tracing::{debug, info, warn};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITORINFO};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::keymap::{Scan, scan_code};

/// Remote input is ignored for this long after the last physical input on the sharer.
pub const LOCAL_OVERRIDE: Duration = Duration::from_millis(1000);

const HOTKEY_ID: i32 = 0x5353;

// Written by the hook callbacks (which cannot capture state), read by everyone else.
static EPOCH: OnceLock<Instant> = OnceLock::new();
/// Milliseconds since `EPOCH` (+1) of the last physical input; 0 = never.
static LAST_LOCAL_INPUT: AtomicU64 = AtomicU64::new(0);
static HOTKEY_PRESSED: AtomicBool = AtomicBool::new(false);

fn now_ms() -> u64 {
    EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

/// Whether the sharer's own mouse/keyboard was used within [`LOCAL_OVERRIDE`].
pub fn local_input_active() -> bool {
    let last = LAST_LOCAL_INPUT.load(Ordering::Relaxed);
    last != 0 && now_ms().saturating_sub(last) < LOCAL_OVERRIDE.as_millis() as u64
}

enum Cmd {
    Input(InputEvent),
    Monitor(isize),
}

pub struct Injector {
    tx: Option<Sender<Cmd>>,
    worker: Option<JoinHandle<()>>,
    hooks: Option<(u32, JoinHandle<()>)>,
}

impl Injector {
    /// Starts injecting onto monitor `hmonitor`. With `dry_run` events are only logged.
    pub fn start(hmonitor: isize, dry_run: bool) -> Self {
        let (tx, rx) = crossbeam_channel::unbounded();
        let worker = std::thread::Builder::new()
            .name("input-inject".into())
            .spawn(move || Worker::new(hmonitor, dry_run).run(rx))
            .expect("spawn input thread");
        HOTKEY_PRESSED.store(false, Ordering::SeqCst);
        let hooks = spawn_hook_thread();
        info!(dry_run, "remote input enabled");
        Self { tx: Some(tx), worker: Some(worker), hooks }
    }

    pub fn input(&self, e: InputEvent) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(Cmd::Input(e));
        }
    }

    pub fn release_all(&self) {
        self.input(InputEvent::ReleaseAll);
    }

    pub fn set_monitor(&self, hmonitor: isize) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(Cmd::Monitor(hmonitor));
        }
    }

    /// True once after the revoke hotkey was pressed.
    pub fn take_hotkey(&self) -> bool {
        HOTKEY_PRESSED.swap(false, Ordering::SeqCst)
    }
}

impl Drop for Injector {
    fn drop(&mut self) {
        self.release_all();
        // Closing the channel ends the worker after it processed the release.
        self.tx = None;
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
        if let Some((tid, h)) = self.hooks.take() {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
            let _ = h.join();
        }
        info!("remote input disabled");
    }
}

// ------------------------------------------------------------------------------------- hooks

unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        if info.flags & LLMHF_INJECTED == 0 {
            LAST_LOCAL_INPUT.store(now_ms(), Ordering::Relaxed);
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        if !info.flags.contains(LLKHF_INJECTED) {
            LAST_LOCAL_INPUT.store(now_ms(), Ordering::Relaxed);
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

fn spawn_hook_thread() -> Option<(u32, JoinHandle<()>)> {
    let (tid_tx, tid_rx) = std::sync::mpsc::channel();
    let handle = std::thread::Builder::new()
        .name("input-hooks".into())
        .spawn(move || unsafe {
            // Make sure the thread has a message queue before anyone posts WM_QUIT to it.
            let mut msg = MSG::default();
            let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
            let _ = tid_tx.send(GetCurrentThreadId());

            let module = GetModuleHandleW(None).ok().map(|m| m.into());
            let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), module, 0);
            let keyboard = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), module, 0);
            if mouse.is_err() || keyboard.is_err() {
                warn!("input hooks unavailable; local input will not pause remote control");
            }
            let hotkey = RegisterHotKey(None, HOTKEY_ID, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, VK_ESCAPE.0 as u32);
            if let Err(e) = &hotkey {
                warn!("cannot register Ctrl+Alt+Esc to revoke remote control: {e}");
            }
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                if msg.message == WM_HOTKEY && msg.wParam.0 == HOTKEY_ID as usize {
                    info!("revoke hotkey pressed");
                    HOTKEY_PRESSED.store(true, Ordering::SeqCst);
                }
            }
            if hotkey.is_ok() {
                let _ = UnregisterHotKey(None, HOTKEY_ID);
            }
            if let Ok(h) = mouse {
                let _ = UnhookWindowsHookEx(h);
            }
            if let Ok(h) = keyboard {
                let _ = UnhookWindowsHookEx(h);
            }
        })
        .ok()?;
    let tid = tid_rx.recv_timeout(Duration::from_secs(2)).ok()?;
    Some((tid, handle))
}

// ------------------------------------------------------------------------------------ worker

struct Worker {
    hmonitor: isize,
    dry_run: bool,
    buttons: BTreeSet<u8>,
    keys: BTreeSet<(u16, bool)>,
}

/// Physical-pixel rectangle of a monitor (the process is per-monitor DPI aware).
pub fn monitor_rect(hmonitor: isize) -> Option<(i32, i32, i32, i32)> {
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    let ok = unsafe { GetMonitorInfoW(HMONITOR(hmonitor as *mut _), &mut info) }.as_bool();
    let r = info.rcMonitor;
    (ok && r.right > r.left && r.bottom > r.top).then_some((r.left, r.top, r.right - r.left, r.bottom - r.top))
}

/// Pointer position on the monitor, normalised to 0..1 (`None` when it is on another monitor).
pub fn cursor_on_monitor(hmonitor: isize) -> Option<(f32, f32)> {
    let (x, y, w, h) = monitor_rect(hmonitor)?;
    let mut p = POINT::default();
    unsafe { GetCursorPos(&mut p) }.ok()?;
    let (nx, ny) = ((p.x - x) as f32 / (w - 1).max(1) as f32, (p.y - y) as f32 / (h - 1).max(1) as f32);
    ((0.0..=1.0).contains(&nx) && (0.0..=1.0).contains(&ny)).then_some((nx, ny))
}

/// Maps a normalised position on the monitor to `SendInput`'s 0..65535 virtual-desktop space.
pub fn to_virtual_desk(nx: f32, ny: f32, monitor: (i32, i32, i32, i32), desk: (i32, i32, i32, i32)) -> (i32, i32) {
    let (mx, my, mw, mh) = monitor;
    let (vx, vy, vw, vh) = desk;
    let px = mx as f64 + nx.clamp(0.0, 1.0) as f64 * (mw - 1).max(0) as f64;
    let py = my as f64 + ny.clamp(0.0, 1.0) as f64 * (mh - 1).max(0) as f64;
    let ax = ((px - vx as f64) * 65535.0 / (vw - 1).max(1) as f64).round() as i32;
    let ay = ((py - vy as f64) * 65535.0 / (vh - 1).max(1) as f64).round() as i32;
    (ax.clamp(0, 65535), ay.clamp(0, 65535))
}

fn virtual_desk() -> (i32, i32, i32, i32) {
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}

fn mouse(dx: i32, dy: i32, data: u32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: data, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    }
}

fn key(scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    }
}

fn scan_input(s: Scan, down: bool) -> INPUT {
    let mut flags = KEYEVENTF_SCANCODE;
    if s.extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if !down {
        flags |= KEYEVENTF_KEYUP;
    }
    key(s.code, flags)
}

fn button_flags(b: u8, down: bool) -> (MOUSE_EVENT_FLAGS, u32) {
    match (b, down) {
        (0, true) => (MOUSEEVENTF_LEFTDOWN, 0),
        (0, false) => (MOUSEEVENTF_LEFTUP, 0),
        (1, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
        (1, false) => (MOUSEEVENTF_MIDDLEUP, 0),
        (2, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
        (2, false) => (MOUSEEVENTF_RIGHTUP, 0),
        (3, true) => (MOUSEEVENTF_XDOWN, 1), // XBUTTON1 = back
        (3, false) => (MOUSEEVENTF_XUP, 1),
        (_, true) => (MOUSEEVENTF_XDOWN, 2), // XBUTTON2 = forward
        (_, false) => (MOUSEEVENTF_XUP, 2),
    }
}

fn button_index(b: MouseButton) -> u8 {
    match b {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
        MouseButton::Back => 3,
        MouseButton::Forward => 4,
    }
}

impl Worker {
    fn new(hmonitor: isize, dry_run: bool) -> Self {
        Self { hmonitor, dry_run, buttons: BTreeSet::new(), keys: BTreeSet::new() }
    }

    fn run(mut self, rx: Receiver<Cmd>) {
        while let Ok(cmd) = rx.recv() {
            match cmd {
                Cmd::Monitor(h) => self.hmonitor = h,
                Cmd::Input(InputEvent::ReleaseAll) => self.release_all(),
                Cmd::Input(e) => {
                    if self.dry_run {
                        info!(?e, "remote input (dry run, not injected)");
                        continue;
                    }
                    if local_input_active() {
                        // Local user wins: drop remote input and let go of anything held remotely.
                        self.release_all();
                        continue;
                    }
                    self.apply(e);
                }
            }
        }
        self.release_all();
    }

    fn send(&self, inputs: &[INPUT]) {
        if inputs.is_empty() {
            return;
        }
        if self.dry_run {
            debug!(n = inputs.len(), "dry run: input not injected");
            return;
        }
        let sent = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
        if sent as usize != inputs.len() {
            // Typically UIPI (target runs elevated) or a secure desktop (UAC prompt, lock screen).
            debug!("SendInput injected {sent}/{} events", inputs.len());
        }
    }

    fn apply(&mut self, e: InputEvent) {
        match e {
            InputEvent::Move { x, y } => {
                let Some(m) = monitor_rect(self.hmonitor) else { return };
                let (ax, ay) = to_virtual_desk(x, y, m, virtual_desk());
                self.send(&[mouse(ax, ay, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK)]);
            }
            InputEvent::Button { b, down } => {
                let i = button_index(b);
                // Ignore unbalanced events (e.g. an "up" after a local override already released it).
                let changed = if down { self.buttons.insert(i) } else { self.buttons.remove(&i) };
                if changed {
                    let (flags, data) = button_flags(i, down);
                    self.send(&[mouse(0, 0, data, flags)]);
                }
            }
            InputEvent::Wheel { dx, dy } => {
                let mut v = vec![];
                if dy != 0 {
                    // Windows: positive = away from the user (scroll up).
                    v.push(mouse(0, 0, (-dy.clamp(-12_000, 12_000)) as u32, MOUSEEVENTF_WHEEL));
                }
                if dx != 0 {
                    v.push(mouse(0, 0, dx.clamp(-12_000, 12_000) as u32, MOUSEEVENTF_HWHEEL));
                }
                self.send(&v);
            }
            InputEvent::Key { code, down } => {
                let Some(s) = scan_code(&code) else {
                    debug!("unmapped key {code:?}");
                    return;
                };
                if down {
                    self.keys.insert((s.code, s.extended));
                } else if !self.keys.remove(&(s.code, s.extended)) {
                    return;
                }
                self.send(&[scan_input(s, down)]);
            }
            InputEvent::Text { text } => {
                let mut v = vec![];
                for ch in text.chars().take(1000) {
                    match ch {
                        '\n' | '\r' => {
                            let enter = Scan { code: 0x1C, extended: false };
                            v.extend([scan_input(enter, true), scan_input(enter, false)]);
                        }
                        '\t' => {
                            let tab = Scan { code: 0x0F, extended: false };
                            v.extend([scan_input(tab, true), scan_input(tab, false)]);
                        }
                        c if c.is_control() => {}
                        c => {
                            let mut buf = [0u16; 2];
                            for unit in c.encode_utf16(&mut buf) {
                                v.push(key(*unit, KEYEVENTF_UNICODE));
                                v.push(key(*unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
                            }
                        }
                    }
                }
                self.send(&v);
            }
            InputEvent::ReleaseAll => self.release_all(),
        }
    }

    fn release_all(&mut self) {
        let mut v: Vec<INPUT> = self
            .keys
            .iter()
            .map(|&(code, extended)| scan_input(Scan { code, extended }, false))
            .collect();
        v.extend(self.buttons.iter().map(|&b| {
            let (flags, data) = button_flags(b, false);
            mouse(0, 0, data, flags)
        }));
        self.keys.clear();
        self.buttons.clear();
        self.send(&v);
    }
}

/// Flashes the taskbar button of `hwnd` until the window comes to the foreground.
pub fn flash_window(hwnd: isize) {
    let info = FLASHWINFO {
        cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
        hwnd: HWND(hwnd as *mut _),
        dwFlags: FLASHW_TRAY | FLASHW_TIMERNOFG,
        uCount: 0,
        dwTimeout: 0,
    };
    unsafe {
        let _ = FlashWindowEx(&info);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_desk_mapping() {
        // Single 1920×1080 monitor: corners map to 0 / 65535.
        let m = (0, 0, 1920, 1080);
        assert_eq!(to_virtual_desk(0.0, 0.0, m, m), (0, 0));
        assert_eq!(to_virtual_desk(1.0, 1.0, m, m), (65535, 65535));
        // Out-of-range input is clamped.
        assert_eq!(to_virtual_desk(-1.0, 2.0, m, m), (0, 65535));
        // Second monitor left of the primary: desktop spans -2560..1920.
        let desk = (-2560, 0, 4480, 1440);
        let left = (-2560, 0, 2560, 1440);
        assert_eq!(to_virtual_desk(0.0, 0.0, left, desk), (0, 0));
        let (x, _) = to_virtual_desk(1.0, 0.0, left, desk);
        // Right edge of the left monitor is pixel -1 → (2559 / 4479) of the range.
        assert_eq!(x, (2559.0 * 65535.0 / 4479.0f64).round() as i32);
    }

    #[test]
    fn button_mapping() {
        assert_eq!(button_flags(0, true).0, MOUSEEVENTF_LEFTDOWN);
        assert_eq!(button_flags(2, false).0, MOUSEEVENTF_RIGHTUP);
        assert_eq!(button_flags(3, true), (MOUSEEVENTF_XDOWN, 1));
        assert_eq!(button_flags(4, false), (MOUSEEVENTF_XUP, 2));
    }
}
