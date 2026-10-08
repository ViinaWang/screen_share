//! Notification-area ("tray") icon, and hiding/showing the main window.
//!
//! A hidden window on the UI thread owns the icon; GPUI's message loop dispatches its messages, so
//! no extra thread is needed. Clicks and menu choices arrive as [`TrayEvent`]s on a channel.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use tokio::sync::mpsc::UnboundedSender;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_LARGE_ICON, NIIF_USER, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NIM_SETVERSION, NIN_SELECT, NOTIFY_ICON_DATA_FLAGS, NOTIFYICON_VERSION_4, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    /// Bring the main window back (icon clicked, notification clicked, "Show").
    Show,
    StopSharing,
    ToggleCloseToTray,
    Quit,
}

/// Icon groups embedded by `build.rs`.
const ICON_APP: u16 = 1;
const ICON_LIVE: u16 = 2;

const WM_TRAY: u32 = WM_APP + 1;
const ICON_ID: u32 = 1;
// With NOTIFYICON_VERSION_4 (not in every `windows` crate feature set as named constants).
const NIN_KEYSELECT: u32 = NIN_SELECT + 1;
const NIN_BALLOONUSERCLICK: u32 = WM_USER + 5;

const CMD_SHOW: usize = 1;
const CMD_STOP: usize = 2;
const CMD_CLOSE_TO_TRAY: usize = 3;
const CMD_QUIT: usize = 4;

struct State {
    tx: UnboundedSender<TrayEvent>,
    /// Broadcast when Explorer (re)starts: the icon must be added again.
    taskbar_created: u32,
    idle: HICON,
    live_icon: HICON,
    balloon: HICON,
    live: Cell<bool>,
    tip: RefCell<String>,
    sharing: Cell<bool>,
    close_to_tray: Cell<bool>,
}

impl State {
    fn data(&self, hwnd: HWND, flags: NOTIFY_ICON_DATA_FLAGS) -> NOTIFYICONDATAW {
        let mut d = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: ICON_ID,
            uFlags: flags,
            uCallbackMessage: WM_TRAY,
            hIcon: if self.live.get() { self.live_icon } else { self.idle },
            ..Default::default()
        };
        fill(&mut d.szTip, &self.tip.borrow());
        d
    }

    fn add(&self, hwnd: HWND) {
        let mut d = self.data(hwnd, NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_ADD, &d);
            d.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            let _ = Shell_NotifyIconW(NIM_SETVERSION, &d);
        }
    }
}

/// The tray icon. Lives on the UI thread; dropping it removes the icon.
pub struct Tray {
    hwnd: HWND,
    state: Rc<State>,
}

impl Tray {
    pub fn new(tx: UnboundedSender<TrayEvent>) -> windows::core::Result<Self> {
        unsafe {
            let hinstance: HINSTANCE = GetModuleHandleW(None)?.into();
            let class = w!("ScreenShareTray");
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wndproc),
                hInstance: hinstance,
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassExW(&wc); // fails harmlessly if already registered
            // A real (never shown) window rather than a message-only one: the tray menu needs a
            // window that can become foreground, or it does not close when clicking elsewhere.
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class,
                w!("Screen Share"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(hinstance),
                None,
            )?;
            let load = |id: u16, metric| {
                let n = GetSystemMetrics(metric);
                LoadImageW(Some(hinstance), PCWSTR(id as usize as *const u16), IMAGE_ICON, n, n, LR_DEFAULTCOLOR)
                    .map(|h| HICON(h.0))
                    .unwrap_or_default()
            };
            let state = Rc::new(State {
                tx,
                taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
                idle: load(ICON_APP, SM_CXSMICON),
                live_icon: load(ICON_LIVE, SM_CXSMICON),
                balloon: load(ICON_APP, SM_CXICON),
                live: Cell::new(false),
                tip: RefCell::new("Screen Share".into()),
                sharing: Cell::new(false),
                close_to_tray: Cell::new(true),
            });
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::as_ptr(&state) as isize);
            state.add(hwnd);
            Ok(Self { hwnd, state })
        }
    }

    /// Tooltip text and idle/live icon (no-op when unchanged).
    pub fn set_status(&self, tip: &str, live: bool) {
        if self.state.live.get() == live && *self.state.tip.borrow() == tip {
            return;
        }
        self.state.live.set(live);
        *self.state.tip.borrow_mut() = tip.to_string();
        let d = self.state.data(self.hwnd, NIF_ICON | NIF_TIP | NIF_SHOWTIP);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &d);
        }
    }

    /// What the context menu offers.
    pub fn set_menu_state(&self, sharing: bool, close_to_tray: bool) {
        self.state.sharing.set(sharing);
        self.state.close_to_tray.set(close_to_tray);
    }

    /// Shows a notification next to the icon; clicking it sends [`TrayEvent::Show`].
    pub fn notify(&self, title: &str, text: &str) {
        let mut d = self.state.data(self.hwnd, NIF_INFO);
        fill(&mut d.szInfoTitle, title);
        fill(&mut d.szInfo, text);
        d.dwInfoFlags = NIIF_USER | NIIF_LARGE_ICON;
        d.hBalloonIcon = self.state.balloon;
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &d);
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        let d = self.state.data(self.hwnd, NOTIFY_ICON_DATA_FLAGS(0));
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &d);
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd);
            for h in [self.state.idle, self.state.live_icon, self.state.balloon] {
                if !h.is_invalid() {
                    let _ = DestroyIcon(h);
                }
            }
        }
    }
}

/// Copies `s` into a fixed, NUL-terminated UTF-16 buffer (truncated to fit).
fn fill(dst: &mut [u16], s: &str) {
    let mut n = 0;
    for u in s.encode_utf16().take(dst.len() - 1) {
        dst[n] = u;
        n += 1;
    }
    dst[n] = 0;
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const State;
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    // SAFETY: set by `Tray::new` and cleared before the `Rc` can be dropped.
    let state = unsafe { &*ptr };
    if msg == WM_TRAY {
        match (lparam.0 & 0xFFFF) as u32 {
            NIN_SELECT | NIN_KEYSELECT | NIN_BALLOONUSERCLICK => {
                let _ = state.tx.send(TrayEvent::Show);
            }
            WM_CONTEXTMENU => {
                // Version 4: the anchor point (screen coordinates) is in wparam.
                let pt = POINT { x: (wparam.0 & 0xFFFF) as i16 as i32, y: ((wparam.0 >> 16) & 0xFFFF) as i16 as i32 };
                if let Some(ev) = unsafe { context_menu(hwnd, state, pt) } {
                    let _ = state.tx.send(ev);
                }
            }
            _ => {}
        }
        return LRESULT(0);
    }
    if msg == state.taskbar_created && msg != 0 {
        state.add(hwnd);
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

unsafe fn context_menu(hwnd: HWND, state: &State, pt: POINT) -> Option<TrayEvent> {
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        let grayed = |off: bool| if off { MF_GRAYED } else { MF_ENABLED };
        let checked = |on: bool| if on { MF_CHECKED } else { MF_UNCHECKED };
        let _ = AppendMenuW(menu, MF_STRING, CMD_SHOW, w!("Show Screen Share"));
        let _ = AppendMenuW(menu, MF_STRING | grayed(!state.sharing.get()), CMD_STOP, w!("Stop sharing"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(
            menu,
            MF_STRING | checked(state.close_to_tray.get()),
            CMD_CLOSE_TO_TRAY,
            w!("Close button hides to tray"),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, MF_STRING, CMD_QUIT, w!("Quit"));
        let _ = SetMenuDefaultItem(menu, CMD_SHOW as u32, 0);
        let align = if GetSystemMetrics(SM_MENUDROPALIGNMENT) != 0 { TPM_RIGHTALIGN } else { TPM_LEFTALIGN };
        // Standard tray-menu dance: foreground first, so the menu closes on an outside click.
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenuEx(
            menu,
            (TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | align).0,
            pt.x,
            pt.y,
            hwnd,
            None,
        );
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        match cmd.0 as usize {
            CMD_SHOW => Some(TrayEvent::Show),
            CMD_STOP => Some(TrayEvent::StopSharing),
            CMD_CLOSE_TO_TRAY => Some(TrayEvent::ToggleCloseToTray),
            CMD_QUIT => Some(TrayEvent::Quit),
            _ => None,
        }
    }
}

// ------------------------------------------------------------------------- main window

fn hwnd(h: isize) -> HWND {
    HWND(h as *mut _)
}

pub fn hide_window(h: isize) {
    unsafe {
        let _ = ShowWindow(hwnd(h), SW_HIDE);
    }
}

pub fn is_window_visible(h: isize) -> bool {
    unsafe { IsWindowVisible(hwnd(h)).as_bool() }
}

/// Shows (or restores from minimized) and brings the window to the front.
pub fn show_window(h: isize) {
    unsafe {
        let w = hwnd(h);
        let _ = ShowWindow(w, if IsIconic(w).as_bool() { SW_RESTORE } else { SW_SHOW });
        let _ = SetForegroundWindow(w);
    }
}
