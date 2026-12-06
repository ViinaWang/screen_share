//! Video: colour conversion and H.264 encoders (hardware via Media Foundation, software via openh264).

pub mod convert;
pub mod mf;
pub mod pipeline;
pub mod sw;

use std::sync::Arc;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;

use crate::clock::FrameTime;

/// One H.264 access unit in Annex-B format (start codes), SPS/PPS included on IDR frames.
#[derive(Debug, Clone)]
pub struct EncodedVideo {
    pub data: Arc<[u8]>,
    pub hevc: bool,
    pub keyframe: bool,
    pub time: FrameTime,
    pub encoded_us: u64,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum EncoderKind {
    /// Hardware if available, else software.
    #[default]
    Auto,
    Hardware,
    Software,
}

#[derive(Debug, Clone)]
pub struct EncoderSettings {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_bps: u32,
}

pub trait VideoEncoder: Send {
    fn name(&self) -> String;
    /// Encodes one NV12 texture. Returns zero or more finished access units (hardware encoders
    /// may complete a frame asynchronously, but in low-latency mode output is 1:1 and immediate).
    fn encode(&mut self, nv12: &ID3D11Texture2D, time: FrameTime, force_idr: bool) -> Result<Vec<EncodedVideo>>;
    fn set_bitrate(&mut self, bps: u32) -> Result<()>;
}

/// Returns true when an Annex-B buffer contains an IDR slice (NAL type 5).
pub fn annexb_has_idr(data: &[u8]) -> bool {
    annexb_nal_types(data).any(|t| t == 5)
}

/// Iterates over NAL unit types in an Annex-B buffer.
pub fn annexb_nal_types(data: &[u8]) -> impl Iterator<Item = u8> + '_ {
    let mut i = 0usize;
    std::iter::from_fn(move || {
        while i + 3 < data.len() {
            if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
                let t = data[i + 3] & 0x1f;
                i += 3;
                return Some(t);
            }
            i += 1;
        }
        None
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nal_scan() {
        let d = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 9];
        assert_eq!(annexb_nal_types(&d).collect::<Vec<_>>(), vec![7, 8, 5]);
        assert!(annexb_has_idr(&d));
        assert!(!annexb_has_idr(&[0, 0, 1, 0x41, 1]));
    }
}

pub fn hevc_nal_types(data: &[u8]) -> impl Iterator<Item = u8> + '_ {
    data.windows(5).filter(|w| w[0..3] == [0,0,1] && w[3] & 0x80 == 0 && w[4] & 7 != 0)
        .map(|w| (w[3] >> 1) & 0x3f)
}
pub fn hevc_random_access(data: &[u8]) -> bool {
    hevc_nal_types(data).any(|n| (16..=21).contains(&n))
}
pub fn hevc_parameter_sets(data: &[u8]) -> bool {
    let mask = hevc_nal_types(data).fold(0u8,|mask,n| match n {32..=34=>mask | (1 << (n-32)),_=>mask});
    mask == 7
}
#[cfg(test)]
mod hevc_tests {
    use super::*;
    #[test] fn annex_b_requires_vps_sps_pps_and_actual_irap() {
        let p=[0,0,1,64,1, 0,0,0,1,66,1, 0,0,1,68,1];
        assert!(hevc_parameter_sets(&p));assert!(!hevc_random_access(&p));
        assert!(!hevc_parameter_sets(&p[5..]));assert!(hevc_random_access(&[0,0,1,38,1,0]));
        assert!(!hevc_random_access(&[0,0,1,38,0]));assert!(!hevc_random_access(&[0,0,1,38]));
    }
}
