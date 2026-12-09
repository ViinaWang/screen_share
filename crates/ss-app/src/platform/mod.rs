//! The shared view uses the capture target and settings appropriate to this OS.
//! Linux never links the Windows capture, media, remote control or tray stack.
#[cfg(windows)]
pub use ss_core::{Config, capture::CaptureTarget};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{CaptureTarget, Config, LinuxPeer};
