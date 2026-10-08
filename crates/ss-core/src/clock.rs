//! Timestamps carried through the pipeline (capture → encode → send) for latency accounting.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy)]
pub struct FrameTime {
    /// Monotonic time, used for RTP timestamps and str0m wallclock.
    pub instant: Instant,
    /// Unix time in microseconds, sent to the viewer for end-to-end latency measurement.
    pub unix_us: u64,
}

pub fn unix_us() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_micros() as u64).unwrap_or(0)
}

impl FrameTime {
    pub fn now() -> Self {
        Self { instant: Instant::now(), unix_us: unix_us() }
    }

    pub fn now_minus(age: Duration) -> Self {
        let now = Self::now();
        Self {
            instant: now.instant.checked_sub(age).unwrap_or(now.instant),
            unix_us: now.unix_us.saturating_sub(age.as_micros() as u64),
        }
    }
}

/// Raises the system timer resolution to 1 ms for the life of the guard.
/// Without it, tokio timers and thread sleeps on Windows have ~15.6 ms granularity,
/// which directly adds jitter to pacing, retransmissions and frame scheduling.
pub struct TimerResolutionGuard(());

impl TimerResolutionGuard {
    pub fn new() -> Self {
        unsafe {
            windows::Win32::Media::timeBeginPeriod(1);
        }
        Self(())
    }
}

impl Default for TimerResolutionGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for TimerResolutionGuard {
    fn drop(&mut self) {
        unsafe {
            windows::Win32::Media::timeEndPeriod(1);
        }
    }
}
