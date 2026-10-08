//! Core of the screen-share sharer: capture (WGC), GPU conversion, H.264 encoding,
//! WebRTC transport (str0m) and signaling. GUI-agnostic; see [`sharer::Sharer`].

pub mod audio;
pub mod capture;
pub mod clock;
pub mod config;
pub mod control;
pub mod media;
pub mod net;
pub mod rtc;
pub mod sharer;
pub mod video;

pub use config::Config;
pub use sharer::{Sharer, SharerEvent};

/// Installs the str0m crypto provider (Windows CNG). Call once at startup.
pub fn init_crypto() {
    str0m::crypto::from_feature_flags().install_process_default();
}

/// Opts the process into per-monitor DPI awareness so window/monitor sizes are physical pixels
/// (otherwise a 2560×1600 display at 166 % reports 1536×960). Call before creating any window.
pub fn init_dpi_awareness() {
    use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

#[cfg(test)]
pub(crate) fn init_crypto_once() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(init_crypto);
}
