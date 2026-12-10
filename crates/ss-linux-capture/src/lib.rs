//! Scoped Linux screen capture feasibility target. The only producer is a live,
//! user-approved ScreenCast session, consumed through its restricted PipeWire FD.
#![cfg(target_os = "linux")]
#![forbid(unsafe_code)]

mod frame;
mod portal;
mod worker;

use std::sync::Arc;
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;

pub use ashpd::WindowIdentifier;
pub use frame::{Frame, PixelFormat};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    #[default]
    Monitor,
    Window,
}

#[derive(Debug, Default)]
pub struct CaptureOptions {
    pub source: Source,
    pub cursor: bool,
    /// Keep the exported Wayland identifier alive for the pending chooser.
    pub parent_window: Option<WindowIdentifier>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureEnd {
    /// Stopped by the app, including while the chooser is displayed.
    Stopped,
    /// The system chooser returned its explicit user-cancel code.
    PickerCancelled,
    /// The session or its D-Bus service ended.
    PortalClosed,
}

/// Latest-frame reader. Its internal watch lock never crosses an await or
/// a caller's processing, so an idle/slow subscriber cannot block Stop.
#[derive(Clone)]
pub struct FrameReader(watch::Receiver<Option<Arc<Frame>>>);

impl FrameReader {
    /// Returns a newer frame, or None once capture is finished.
    pub async fn next(&mut self) -> Option<Arc<Frame>> {
        loop {
            self.0.changed().await.ok()?;
            let frame = self.0.borrow_and_update().clone();
            if self.0.has_changed().is_err() {
                return None;
            }
            if frame.is_some() {
                return frame;
            }
        }
    }
}

/// Single capture lease. Starting again asks the OS picker again. No background
/// capture can outlive the lease: dropping it cancels the actor, explicit stop
/// also awaits portal and worker cleanup.
pub struct Capture {
    cancel: Option<oneshot::Sender<()>>,
    latest: watch::Receiver<Option<Arc<Frame>>>,
    task: Option<JoinHandle<anyhow::Result<CaptureEnd>>>,
}

impl Capture {
    /// Call from the application's running Tokio runtime. Notification of a
    /// first frame, not a successful spawn, means media actually works.
    pub fn request(options: CaptureOptions) -> Self {
        let (cancel, rx) = oneshot::channel();
        let (tx, latest) = watch::channel(None);
        let task = tokio::spawn(async move {
            let outcome = portal::run(options, rx, &tx).await;
            // Remove cached pixels and close the watch sender on every exit.
            tx.send_replace(None);
            outcome
        });
        Self {
            cancel: Some(cancel),
            latest,
            task: Some(task),
        }
    }

    /// Slow readers skip old frames rather than accumulating a queue.
    pub fn subscribe(&self) -> FrameReader {
        FrameReader(self.latest.clone())
    }

    fn cancel(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            let _ = cancel.send(());
        }
    }

    pub async fn stop(mut self) -> anyhow::Result<CaptureEnd> {
        self.cancel();
        self.wait().await
    }

    pub async fn wait(mut self) -> anyhow::Result<CaptureEnd> {
        use anyhow::Context;
        let result = self
            .task
            .take()
            .context("capture task already completed")?
            .await
            .context("capture task failed")?;
        result
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn immediate_stop_ends_before_opening_a_bus_and_publishes_no_frames() {
        let capture = Capture::request(CaptureOptions::default());
        let mut frames = capture.subscribe();
        assert_eq!(capture.stop().await.unwrap(), CaptureEnd::Stopped);
        assert!(frames.next().await.is_none());
    }

    #[tokio::test]
    async fn samples_latest_and_does_not_return_buffered_pixels_after_end() {
        let (tx, rx) = watch::channel(None);
        let mut frames = FrameReader(rx);
        let frame = |value| {
            Arc::new(Frame {
                width: 1,
                height: 1,
                format: PixelFormat::Rgba,
                captured_at: std::time::Instant::now(),
                bytes: Box::new([value; 4]),
            })
        };
        tx.send_replace(Some(frame(12)));
        tx.send_replace(Some(frame(42)));
        assert_eq!(&*frames.next().await.unwrap().bytes, &[42; 4]);
        tx.send_replace(Some(frame(84)));
        drop(tx);
        assert!(frames.next().await.is_none());
    }
}
