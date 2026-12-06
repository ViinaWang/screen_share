//! Software H.264 encoder (openh264, Constrained Baseline, real-time profile, MTU-sized slices). NV12 is read back from the GPU
//! through a staging texture and de-interleaved to I420.

use anyhow::{Context, Result, anyhow};
use openh264::OpenH264API;
use openh264::encoder::{
    BitRate, Complexity, Encoder, EncoderConfig, FrameRate, FrameType, IntraFramePeriod, Profile, RateControlMode,
    SpsPpsStrategy, UsageType, VuiConfig,
};
use openh264::formats::YUVSlices;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12;

use super::{EncodedVideo, EncoderSettings, VideoEncoder};
use crate::capture::D3D;
use crate::clock::{FrameTime, unix_us};

pub struct SoftwareEncoder {
    d3d: D3D,
    staging: ID3D11Texture2D,
    settings: EncoderSettings,
    encoder: Encoder,
    y: Vec<u8>,
    u: Vec<u8>,
    v: Vec<u8>,
    out: Vec<u8>,
    frames: u64,
}

unsafe impl Send for SoftwareEncoder {}

fn make_encoder(s: &EncoderSettings) -> Result<Encoder> {
    let config = EncoderConfig::new()
        .bitrate(BitRate::from_bps(s.bitrate_bps))
        .max_frame_rate(FrameRate::from_hz(s.fps as f32))
        // Measured: ScreenContentRealTime is ~6x slower (≈38 ms vs 6 ms per 1080p frame on an Arc B390
        // laptop) for no visible gain at LAN bitrates, so the real-time camera profile is used.
        .usage_type(UsageType::CameraVideoRealTime)
        .rate_control_mode(RateControlMode::Bitrate)
        .skip_frames(false)
        .profile(Profile::Baseline)
        .complexity(Complexity::Low)
        .intra_frame_period(IntraFramePeriod::from_num_frames(0))
        .sps_pps_strategy(SpsPpsStrategy::ConstantId)
        .num_threads(4)
        // MTU-sized slices: lets openh264 parallelise and avoids FU-A fragmentation.
        .max_slice_len(1100)
        .vui(VuiConfig::bt709());
    Encoder::with_api_config(OpenH264API::from_source(), config).map_err(|e| anyhow!("openh264 init: {e}"))
}

impl SoftwareEncoder {
    pub fn new(d3d: &D3D, settings: EncoderSettings) -> Result<Self> {
        let staging = d3d.create_texture(
            settings.width,
            settings.height,
            DXGI_FORMAT_NV12,
            D3D11_BIND_FLAG(0),
            D3D11_USAGE_STAGING,
            D3D11_CPU_ACCESS_READ,
        )?;
        let (w, h) = (settings.width as usize, settings.height as usize);
        Ok(Self {
            d3d: d3d.clone(),
            staging,
            encoder: make_encoder(&settings)?,
            settings,
            y: vec![0; w * h],
            u: vec![0; w * h / 4],
            v: vec![0; w * h / 4],
            out: Vec::with_capacity(1 << 20),
            frames: 0,
        })
    }

    fn read_back(&mut self, nv12: &ID3D11Texture2D) -> Result<()> {
        let (w, h) = (self.settings.width as usize, self.settings.height as usize);
        unsafe {
            self.d3d.context.CopyResource(&self.staging, nv12);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.d3d
                .context
                .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .context("Map staging NV12")?;
            let pitch = mapped.RowPitch as usize;
            let base = mapped.pData as *const u8;
            for row in 0..h {
                let src = std::slice::from_raw_parts(base.add(row * pitch), w);
                self.y[row * w..(row + 1) * w].copy_from_slice(src);
            }
            let uv_base = base.add(pitch * h);
            let cw = w / 2;
            for row in 0..h / 2 {
                let src = std::slice::from_raw_parts(uv_base.add(row * pitch), w);
                let (ud, vd) = (&mut self.u[row * cw..(row + 1) * cw], &mut self.v[row * cw..(row + 1) * cw]);
                for (i, pair) in src.chunks_exact(2).enumerate() {
                    ud[i] = pair[0];
                    vd[i] = pair[1];
                }
            }
            self.d3d.context.Unmap(&self.staging, 0);
        }
        Ok(())
    }
}

impl VideoEncoder for SoftwareEncoder {
    fn name(&self) -> String {
        "openh264 (software)".into()
    }

    fn encode(&mut self, nv12: &ID3D11Texture2D, time: FrameTime, force_idr: bool) -> Result<Vec<EncodedVideo>> {
        let t0 = std::time::Instant::now();
        self.read_back(nv12)?;
        let t1 = std::time::Instant::now();
        let (w, h) = (self.settings.width as usize, self.settings.height as usize);
        if force_idr {
            self.encoder.force_intra_frame();
        }
        let yuv = YUVSlices::new((&self.y, &self.u, &self.v), (w, h), (w, w / 2, w / 2));
        let bs = self.encoder.encode(&yuv).map_err(|e| anyhow!("openh264 encode: {e}"))?;
        self.frames += 1;
        if self.frames.is_multiple_of(120) {
            tracing::debug!(readback_ms = (t1 - t0).as_secs_f64() * 1e3, encode_ms = t1.elapsed().as_secs_f64() * 1e3, "sw encoder timing");
        }
        let ft = bs.frame_type();
        if matches!(ft, FrameType::Skip | FrameType::Invalid) {
            return Ok(vec![]);
        }
        self.out.clear();
        bs.write_vec(&mut self.out);
        if self.out.is_empty() {
            return Ok(vec![]);
        }
        Ok(vec![EncodedVideo {
            hevc: false,
            data: self.out.as_slice().into(),
            keyframe: matches!(ft, FrameType::IDR),
            time,
            encoded_us: unix_us(),
            width: self.settings.width,
            height: self.settings.height,
        }])
    }

    fn set_bitrate(&mut self, bps: u32) -> Result<()> {
        if bps == self.settings.bitrate_bps {
            return Ok(());
        }
        // openh264 has no cheap safe runtime bitrate API in the wrapper; re-create (next frame is IDR).
        self.settings.bitrate_bps = bps;
        self.encoder = make_encoder(&self.settings)?;
        Ok(())
    }
}
