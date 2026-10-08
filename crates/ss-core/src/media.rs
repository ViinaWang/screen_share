//! Messages from the media producers (video pipeline, audio capture) to the RTC engine.

use std::sync::Arc;

use crate::clock::FrameTime;
use crate::video::EncodedVideo;

/// One Opus packet.
#[derive(Debug, Clone)]
pub struct EncodedAudio {
    pub data: Arc<[u8]>,
    /// Sample position (48 kHz) of the first sample — becomes the RTP timestamp.
    pub sample_pos: u64,
    pub time: FrameTime,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SourceState {
    Started { encoder: String, width: u32, height: u32, fps: u32 },
    /// Resolution changed (encoder re-initialised).
    Resized { width: u32, height: u32 },
    Paused { reason: String },
    Resumed,
    /// The source ended; `error` is set when it was not a user action.
    Stopped { error: Option<String> },
}

#[derive(Debug, Clone)]
pub enum MediaMsg {
    Video(EncodedVideo),
    Audio(EncodedAudio),
    VideoState(SourceState),
    AudioState(SourceState),
}
