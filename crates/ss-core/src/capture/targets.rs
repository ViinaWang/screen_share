//! Enumeration of shareable windows and monitors.
//!
//! The window filter mirrors what the system capture picker shows: visible, titled, top-level,
//! not cloaked (e.g. windows on other virtual desktops / suspended UWP frames), not tool windows.

use std::ffi::c_void;

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows::core::BOOL;
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PWSTR;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum CaptureTarget {
    Window { hwnd: isize },
    Monitor { hmonitor: isize },
}

#[derive(Debug, Clone, Serialize)]
pub struct WindowInfo {
    pub hwnd: isize,
    pub title: String,
    pub class_name: String,
    pub pid: u32,
    pub process_name: String,
    pub width: i32,
    pub height: i32,
    pub minimized: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct MonitorInfo {
    pub hmonitor: isize,
    pub index: usize,
    pub device_name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub primary: bool,
}

impl MonitorInfo {
    pub fn label(&self) -> String {
        format!(
            "Display {} – {}×{}{}",
            self.index + 1,
            self.width,
            self.height,
            if self.primary { " (primary)" } else { "" }
        )
    }
}

fn wide_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

pub fn window_title(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

pub fn process_name(pid: u32) -> String {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        if !ok {
            return String::new();
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        path.rsplit(['\\', '/']).next().unwrap_or_default().to_string()
    }
}

pub fn window_pid(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

pub fn is_window_alive(hwnd: isize) -> bool {
    unsafe { IsWindow(Some(HWND(hwnd as *mut c_void))).as_bool() }
}

pub fn is_window_minimized(hwnd: isize) -> bool {
    unsafe { IsIconic(HWND(hwnd as *mut c_void)).as_bool() }
}

fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut c_void,
            std::mem::size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
    }
}

fn is_shareable(hwnd: HWND, own_pid: u32) -> bool {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || is_cloaked(hwnd) {
            return false;
        }
        if GetAncestor(hwnd, GA_ROOT) != hwnd {
            return false;
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if ex & WS_EX_TOOLWINDOW.0 != 0 && ex & WS_EX_APPWINDOW.0 == 0 {
            return false;
        }
        if ex & WS_EX_NOREDIRECTIONBITMAP.0 != 0 && class_name(hwnd) == "Windows.UI.Core.CoreWindow" {
            return false;
        }
        if GetWindowTextLengthW(hwnd) == 0 {
            return false;
        }
        if window_pid(hwnd) == own_pid {
            return false;
        }
        let class = class_name(hwnd);
        if class == "Progman" || class == "Shell_TrayWnd" || class == "WorkerW" {
            return false;
        }
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_err() {
            return false;
        }
        // Minimized windows report a tiny off-screen rect; keep them (WGC can't capture them
        // while minimized, but sharing starts as soon as they are restored).
        IsIconic(hwnd).as_bool() || (r.right - r.left > 1 && r.bottom - r.top > 1)
    }
}

unsafe extern "system" fn enum_windows_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let out = unsafe { &mut *(lparam.0 as *mut (Vec<HWND>, u32)) };
    if is_shareable(hwnd, out.1) {
        out.0.push(hwnd);
    }
    BOOL(1)
}

/// Lists shareable top-level windows in Z-order (front-most first).
pub fn list_windows() -> Vec<WindowInfo> {
    let own_pid = unsafe { GetCurrentProcessId() };
    let mut acc: (Vec<HWND>, u32) = (Vec::new(), own_pid);
    unsafe {
        let _ = EnumWindows(Some(enum_windows_cb), LPARAM(&mut acc as *mut _ as isize));
    }
    acc.0
        .into_iter()
        .map(|hwnd| {
            let mut r = RECT::default();
            unsafe {
                let _ = GetWindowRect(hwnd, &mut r);
            }
            let pid = window_pid(hwnd);
            WindowInfo {
                hwnd: hwnd.0 as isize,
                title: window_title(hwnd),
                class_name: class_name(hwnd),
                pid,
                process_name: process_name(pid),
                width: r.right - r.left,
                height: r.bottom - r.top,
                minimized: unsafe { IsIconic(hwnd).as_bool() },
            }
        })
        .collect()
}

unsafe extern "system" fn enum_monitors_cb(hmon: HMONITOR, _: HDC, _: *mut RECT, lparam: LPARAM) -> BOOL {
    let out = unsafe { &mut *(lparam.0 as *mut Vec<MonitorInfo>) };
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    if unsafe { GetMonitorInfoW(hmon, &mut info as *mut MONITORINFOEXW as *mut MONITORINFO) }.as_bool() {
        let r = info.monitorInfo.rcMonitor;
        out.push(MonitorInfo {
            hmonitor: hmon.0 as isize,
            index: out.len(),
            device_name: wide_to_string(&info.szDevice),
            x: r.left,
            y: r.top,
            width: r.right - r.left,
            height: r.bottom - r.top,
            primary: info.monitorInfo.dwFlags & 1 != 0, // MONITORINFOF_PRIMARY
        });
    }
    BOOL(1)
}

pub fn list_monitors() -> Vec<MonitorInfo> {
    let mut out: Vec<MonitorInfo> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(enum_monitors_cb), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

/// Human readable name of a target (window title or monitor label).
pub fn target_title(t: &CaptureTarget) -> String {
    match t {
        CaptureTarget::Window { hwnd } => window_title(HWND(*hwnd as *mut c_void)),
        CaptureTarget::Monitor { hmonitor } => list_monitors()
            .into_iter()
            .find(|m| m.hmonitor == *hmonitor)
            .map(|m| m.label())
            .unwrap_or_else(|| "Display".into()),
    }
}

/// Process id owning the target window (for per-application audio loopback).
pub fn target_pid(t: &CaptureTarget) -> Option<u32> {
    match t {
        CaptureTarget::Window { hwnd } => Some(window_pid(HWND(*hwnd as *mut c_void))),
        CaptureTarget::Monitor { .. } => None,
    }
}
