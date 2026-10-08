//! GPU colour conversion + scaling: BGRA (captured) → NV12 (encoder input) using the
//! D3D11 video processor. Aspect ratio is preserved (letterboxing in black).

use anyhow::{Context, Result};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

use crate::capture::D3D;

/// Number of NV12 output textures rotated through (the async HW encoder may still read the
/// previous one while we write the next).
const RING: usize = 4;

pub struct Converter {
    d3d: D3D,
    vdev: ID3D11VideoDevice,
    vctx: ID3D11VideoContext,
    enumr: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
    /// Our own copy of the last captured frame (BGRA, pool sized). Also serves as the
    /// "last frame" cache to re-encode keyframes when the source is static.
    input: ID3D11Texture2D,
    input_view: ID3D11VideoProcessorInputView,
    in_w: u32,
    in_h: u32,
    outputs: Vec<(ID3D11Texture2D, ID3D11VideoProcessorOutputView)>,
    next_out: usize,
    pub out_w: u32,
    pub out_h: u32,
    /// Size of the valid content inside `input`.
    content: (u32, u32),
}

unsafe impl Send for Converter {}

impl Converter {
    pub fn new(d3d: &D3D, in_w: u32, in_h: u32, out_w: u32, out_h: u32) -> Result<Self> {
        unsafe {
            let vdev: ID3D11VideoDevice = d3d.device.cast()?;
            let vctx: ID3D11VideoContext = d3d.context.cast()?;
            let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
                InputWidth: in_w,
                InputHeight: in_h,
                OutputFrameRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
                OutputWidth: out_w,
                OutputHeight: out_h,
                Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
            };
            let enumr = vdev.CreateVideoProcessorEnumerator(&desc).context("CreateVideoProcessorEnumerator")?;
            let vp = vdev.CreateVideoProcessor(&enumr, 0).context("CreateVideoProcessor")?;

            let input = d3d.create_texture(
                in_w,
                in_h,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE,
                D3D11_USAGE_DEFAULT,
                D3D11_CPU_ACCESS_FLAG(0),
            )?;
            let ivd = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 },
                },
            };
            let mut input_view = None;
            vdev.CreateVideoProcessorInputView(&input, &enumr, &ivd, Some(&mut input_view))
                .context("CreateVideoProcessorInputView")?;

            let mut outputs = Vec::with_capacity(RING);
            for _ in 0..RING {
                let tex = d3d.create_texture(
                    out_w,
                    out_h,
                    DXGI_FORMAT_NV12,
                    D3D11_BIND_RENDER_TARGET,
                    D3D11_USAGE_DEFAULT,
                    D3D11_CPU_ACCESS_FLAG(0),
                )?;
                let ovd = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                    ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } },
                };
                let mut ov = None;
                vdev.CreateVideoProcessorOutputView(&tex, &enumr, &ovd, Some(&mut ov))
                    .context("CreateVideoProcessorOutputView")?;
                outputs.push((tex, ov.unwrap()));
            }

            // Colour spaces: sRGB full range in, BT.709 limited range out (matches the VUI we signal).
            if let Ok(vctx1) = vctx.cast::<ID3D11VideoContext1>() {
                vctx1.VideoProcessorSetStreamColorSpace1(&vp, 0, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
                vctx1.VideoProcessorSetOutputColorSpace1(&vp, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
            }
            vctx.VideoProcessorSetStreamFrameFormat(&vp, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            // Black letterbox (YCbCr normalized).
            let black = D3D11_VIDEO_COLOR {
                Anonymous: D3D11_VIDEO_COLOR_0 { YCbCr: D3D11_VIDEO_COLOR_YCbCrA { Y: 0.0625, Cb: 0.5, Cr: 0.5, A: 1.0 } },
            };
            vctx.VideoProcessorSetOutputBackgroundColor(&vp, true, &black);
            // Disable auto-processing (denoise, edge enhancement...) that some drivers enable.
            vctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);

            Ok(Self {
                d3d: d3d.clone(),
                vdev,
                vctx,
                enumr,
                vp,
                input,
                input_view: input_view.unwrap(),
                in_w,
                in_h,
                outputs,
                next_out: 0,
                out_w,
                out_h,
                content: (in_w, in_h),
            })
        }
    }

    pub fn input_size(&self) -> (u32, u32) {
        (self.in_w, self.in_h)
    }

    /// Copies the captured texture (content region only) into our input texture.
    pub fn upload(&mut self, src: &ID3D11Texture2D, content_w: u32, content_h: u32) {
        let w = content_w.min(self.in_w);
        let h = content_h.min(self.in_h);
        let bx = D3D11_BOX { left: 0, top: 0, front: 0, right: w, bottom: h, back: 1 };
        unsafe {
            self.d3d.context.CopySubresourceRegion(&self.input, 0, 0, 0, 0, src, 0, Some(&bx));
        }
        self.content = (w.max(2), h.max(2));
    }

    /// Converts the current input into the next NV12 ring texture and returns it.
    pub fn convert(&mut self) -> Result<ID3D11Texture2D> {
        let (cw, ch) = self.content;
        let src = RECT { left: 0, top: 0, right: cw as i32, bottom: ch as i32 };
        let dst = fit_rect(cw, ch, self.out_w, self.out_h);
        let (tex, view) = &self.outputs[self.next_out];
        self.next_out = (self.next_out + 1) % self.outputs.len();
        unsafe {
            self.vctx.VideoProcessorSetStreamSourceRect(&self.vp, 0, true, Some(&src));
            self.vctx.VideoProcessorSetStreamDestRect(&self.vp, 0, true, Some(&dst));
            let full = RECT { left: 0, top: 0, right: self.out_w as i32, bottom: self.out_h as i32 };
            self.vctx.VideoProcessorSetOutputTargetRect(&self.vp, true, Some(&full));
            let stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: std::mem::ManuallyDrop::new(Some(self.input_view.clone())),
                ..Default::default()
            };
            let streams = [stream];
            let r = self.vctx.VideoProcessorBlt(&self.vp, view, 0, &streams);
            // Release the reference we put into the ManuallyDrop.
            let [mut s] = streams;
            std::mem::ManuallyDrop::drop(&mut s.pInputSurface);
            r.context("VideoProcessorBlt")?;
        }
        Ok(tex.clone())
    }

    #[allow(dead_code)]
    fn device(&self) -> (&ID3D11VideoDevice, &ID3D11VideoProcessorEnumerator) {
        (&self.vdev, &self.enumr)
    }
}

/// Largest rect with the source aspect ratio centred in `out_w × out_h` (even coordinates).
pub fn fit_rect(src_w: u32, src_h: u32, out_w: u32, out_h: u32) -> RECT {
    let (sw, sh, ow, oh) = (src_w as u64, src_h as u64, out_w as u64, out_h as u64);
    let (w, h) = if sw * oh > sh * ow { (ow, (sh * ow / sw).max(2)) } else { ((sw * oh / sh).max(2), oh) };
    let (w, h) = (w & !1, h & !1);
    let x = ((ow - w) / 2) & !1;
    let y = ((oh - h) / 2) & !1;
    RECT { left: x as i32, top: y as i32, right: (x + w) as i32, bottom: (y + h) as i32 }
}

/// Output (encode) size for a content size: fit inside `max_w × max_h`, never upscale,
/// rounded down to even dimensions (H.264 4:2:0).
pub fn output_size(content_w: u32, content_h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    let (cw, ch) = (content_w.max(2) as u64, content_h.max(2) as u64);
    let (mw, mh) = (max_w.max(2) as u64, max_h.max(2) as u64);
    let (w, h) = if cw <= mw && ch <= mh {
        (cw, ch)
    } else if cw * mh > ch * mw {
        (mw, ch * mw / cw)
    } else {
        (cw * mh / ch, mh)
    };
    ((w as u32 & !1).max(16), (h as u32 & !1).max(16))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(output_size(2560, 1440, 1920, 1080), (1920, 1080));
        assert_eq!(output_size(1001, 701, 1920, 1080), (1000, 700));
        assert_eq!(output_size(3840, 1000, 1920, 1080), (1920, 500));
        assert_eq!(output_size(500, 3000, 1920, 1080), (180, 1080));
        let r = fit_rect(1000, 500, 1000, 1000);
        assert_eq!((r.left, r.top, r.right, r.bottom), (0, 250, 1000, 750));
    }
}
