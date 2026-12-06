//! Hardware H.264 encoder through Media Foundation (Intel QSV / NVIDIA NVENC / AMD AMF MFTs).
//!
//! * Input: NV12 `ID3D11Texture2D` from the shared device (zero-copy via `IMFDXGIDeviceManager`).
//! * Low latency: `MF_LOW_LATENCY`, `CODECAPI_AVLowLatencyMode`, no B-frames, 1 reference frame,
//!   CBR, effectively infinite GOP (IDR only on demand via `CODECAPI_AVEncVideoForceKeyFrame`).
//! * Profile: Constrained Baseline (falls back to Baseline) to match the SDP `42e01f`.
//! * Output: Annex-B; SPS/PPS are prepended to IDR frames if the MFT does not repeat them.
//!
//! Hardware MFTs are asynchronous: the MFT signals `METransformNeedInput` / `METransformHaveOutput`
//! events; we poll the event queue (non-blocking, sub-millisecond) around each frame.

use std::collections::VecDeque;
use std::mem::ManuallyDrop;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use tracing::{debug, info, warn};
use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Variant::VARIANT;
use windows::core::{GUID, Interface};

use super::{EncodedVideo, EncoderSettings, VideoEncoder, annexb_nal_types};
use crate::capture::D3D;
use crate::clock::{FrameTime, unix_us};

pub struct MfEncoder {
    hevc: bool,
    name: String,
    transform: IMFTransform,
    codec: Option<ICodecAPI>,
    events: Option<IMFMediaEventGenerator>,
    _manager: IMFDXGIDeviceManager,
    settings: EncoderSettings,
    /// Outstanding `METransformNeedInput` events (async MFTs).
    need_input: u32,
    provides_samples: bool,
    output_size: u32,
    pending: VecDeque<(i64, FrameTime)>,
    frame_index: i64,
    sequence_header: Option<Vec<u8>>,
    warned_missing_sps: bool,
}

// COM objects are used from the single pipeline thread only (created there as well).
unsafe impl Send for MfEncoder {}

fn set_u32(codec: &ICodecAPI, key: &GUID, v: u32) -> bool {
    let var = VARIANT::from(v);
    unsafe { codec.SetValue(key, &var).is_ok() }
}

fn set_bool(codec: &ICodecAPI, key: &GUID, v: bool) -> bool {
    let var = VARIANT::from(v);
    unsafe { codec.SetValue(key, &var).is_ok() }
}

fn pack(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | lo as u64
}

struct Mft {
    activate: IMFActivate,
    name: String,
    luid: Option<LUID>,
}

fn enum_hw_encoders(hevc: bool) -> Result<Vec<Mft>> {
    let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
    let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: if hevc { MFVideoFormat_HEVC } else { MFVideoFormat_H264 } };
    let mut ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    unsafe {
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            Some(&input),
            Some(&output),
            &mut ptr,
            &mut count,
        )?;
        let mut out = vec![];
        for i in 0..count as usize {
            if let Some(activate) = std::ptr::read(ptr.add(i)) {
                let name = friendly_name(&activate);
                let mut luid = LUID::default();
                let luid = activate
                    .GetBlob(
                        &MFT_ENUM_ADAPTER_LUID,
                        std::slice::from_raw_parts_mut(&mut luid as *mut LUID as *mut u8, std::mem::size_of::<LUID>()),
                        None,
                    )
                    .ok()
                    .map(|_| luid);
                out.push(Mft { activate, name, luid });
            }
        }
        if !ptr.is_null() {
            CoTaskMemFree(Some(ptr as *const _));
        }
        Ok(out)
    }
}

fn friendly_name(a: &IMFActivate) -> String {
    unsafe {
        let Ok(len) = a.GetStringLength(&MFT_FRIENDLY_NAME_Attribute) else {
            return "hardware H.264 MFT".into();
        };
        let mut buf = vec![0u16; len as usize + 1];
        if a.GetString(&MFT_FRIENDLY_NAME_Attribute, &mut buf, None).is_err() {
            return "hardware H.264 MFT".into();
        }
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

static MF_STARTED: std::sync::Once = std::sync::Once::new();

impl MfEncoder {
    pub fn hevc_registered() -> bool {
        cfg!(feature = "native-hevc") && enum_hw_encoders(true).is_ok_and(|m| !m.is_empty())
    }
    pub fn new(d3d: &D3D, settings: EncoderSettings) -> Result<Self> { Self::for_codec(d3d,settings,false) }
    pub fn for_codec(d3d: &D3D, settings: EncoderSettings, hevc: bool) -> Result<Self> {
        MF_STARTED.call_once(|| unsafe {
            if let Err(e) = MFStartup(MF_VERSION, MFSTARTUP_LITE) {
                warn!("MFStartup failed: {e}");
            }
        });
        let mfts = enum_hw_encoders(hevc)?;
        if mfts.is_empty() {
            bail!("no hardware encoder MFT for the requested codec");
        }
        // Prefer the encoder that lives on the same adapter as our D3D device (zero-copy).
        let same_adapter = |m: &Mft| {
            m.luid.is_some_and(|l| l.LowPart == d3d.adapter_luid.LowPart && l.HighPart == d3d.adapter_luid.HighPart)
        };
        let mut ordered: Vec<&Mft> = mfts.iter().filter(|m| same_adapter(m)).collect();
        ordered.extend(mfts.iter().filter(|m| !same_adapter(m)));

        let mut last_err = anyhow!("no encoder tried");
        for m in ordered {
            match Self::open(d3d, m, settings.clone(), hevc) {
                Ok(e) => return Ok(e),
                Err(e) => {
                    warn!("{} failed to initialise: {e:#}", m.name);
                    last_err = e;
                }
            }
        }
        Err(last_err)
    }

    fn open(d3d: &D3D, mft: &Mft, settings: EncoderSettings, hevc: bool) -> Result<Self> {
        let (w, h, fps) = (settings.width, settings.height, settings.fps.max(1));
        unsafe {
            let transform: IMFTransform = mft.activate.ActivateObject().context("ActivateObject")?;
            let attrs = transform.GetAttributes().context("GetAttributes")?;
            let is_async = attrs.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) != 0;
            if is_async {
                attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
            }
            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);

            let mut token = 0u32;
            let mut manager = None;
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.context("null device manager")?;
            manager.ResetDevice(&d3d.device, token)?;
            transform
                .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)
                .context("MFT_MESSAGE_SET_D3D_MANAGER")?;

            let codec: Option<ICodecAPI> = transform.cast().ok();
            let apply_codec_api = |codec: &ICodecAPI, bitrate: u32| {
                set_bool(codec, &CODECAPI_AVLowLatencyMode, true);
                set_u32(codec, &CODECAPI_AVEncCommonRateControlMode, eAVEncCommonRateControlMode_CBR.0 as u32);
                set_u32(codec, &CODECAPI_AVEncCommonMeanBitRate, bitrate);
                // ~0.5 s VBV: big enough for clean IDRs, small enough to bound queuing.
                set_u32(codec, &CODECAPI_AVEncCommonBufferSize, bitrate / 2);
                set_u32(codec, &CODECAPI_AVEncMPVDefaultBPictureCount, 0);
                set_u32(codec, &CODECAPI_AVEncMPVGOPSize, fps * 3600);
                set_u32(codec, &CODECAPI_AVEncVideoMaxNumRefFrame, 1);
                set_u32(codec, &CODECAPI_AVEncCommonQualityVsSpeed, 33);
            };
            if let Some(c) = &codec {
                apply_codec_api(c, settings.bitrate_bps);
            }

            // Output type first (encoders require it before the input type).
            let set_output = |profile: u32| -> Result<IMFMediaType> {
                let t = MFCreateMediaType()?;
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                t.SetGUID(&MF_MT_SUBTYPE, if hevc { &MFVideoFormat_HEVC } else { &MFVideoFormat_H264 })?;
                t.SetUINT32(&MF_MT_AVG_BITRATE, settings.bitrate_bps)?;
                t.SetUINT64(&MF_MT_FRAME_SIZE, pack(w, h))?;
                t.SetUINT64(&MF_MT_FRAME_RATE, pack(fps, 1))?;
                t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
                t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                t.SetUINT32(&MF_MT_MPEG2_PROFILE, profile)?;
                t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
                t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
                t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
                t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
                transform.SetOutputType(0, &t, 0)?;
                Ok(t)
            };
            let profile_name = if hevc {
                // HEVC Main (8-bit NV12). A Main10-only transform must not be misadvertised as Main.
                set_output(1).context("SetOutputType (HEVC Main)")?;
                "H.265 Main"
            } else { match set_output(eAVEncH264VProfile_ConstrainedBase.0 as u32) {
                Ok(_) => "H.264 CB",
                Err(e) => {
                    debug!("constrained baseline rejected ({e}), trying baseline");
                    set_output(eAVEncH264VProfile_Base.0 as u32).context("SetOutputType (baseline)")?;
                    "H.264 Base"
                }
            }};

            // Input type: pick the NV12 entry from the encoder's list and complete it.
            let mut input_set = false;
            for i in 0.. {
                let Ok(t) = transform.GetInputAvailableType(0, i) else { break };
                if t.GetGUID(&MF_MT_SUBTYPE).ok() != Some(MFVideoFormat_NV12) {
                    continue;
                }
                t.SetUINT64(&MF_MT_FRAME_SIZE, pack(w, h))?;
                t.SetUINT64(&MF_MT_FRAME_RATE, pack(fps, 1))?;
                t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                transform.SetInputType(0, &t, 0).context("SetInputType NV12")?;
                input_set = true;
                break;
            }
            if !input_set {
                bail!("encoder does not accept NV12 input");
            }
            // Some encoders only honour rate control after the types are set.
            if let Some(c) = &codec {
                apply_codec_api(c, settings.bitrate_bps);
            }

            let sequence_header = transform.GetOutputCurrentType(0).ok().and_then(|t| {
                let size = t.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER).ok()?;
                let mut buf = vec![0u8; size as usize];
                t.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut buf, None).ok()?;
                Some(buf)
            });

            let info = transform.GetOutputStreamInfo(0)?;
            let provides_samples = info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0;

            transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;

            let events = if is_async { Some(transform.cast::<IMFMediaEventGenerator>()?) } else { None };
            let name = format!("{} ({profile_name}, Media Foundation)", mft.name);
            info!(encoder = %name, w, h, fps, kbps = settings.bitrate_bps / 1000, is_async, "hardware encoder ready");
            Ok(Self {
                hevc,
                name,
                transform,
                codec,
                events,
                _manager: manager,
                settings,
                need_input: 0,
                provides_samples,
                output_size: info.cbSize.max(1 << 20),
                pending: VecDeque::new(),
                frame_index: 0,
                sequence_header,
                warned_missing_sps: false,
            })
        }
    }

    /// Drains queued MFT events without blocking. Returns true if an output became available.
    fn poll_events(&mut self, outputs: &mut Vec<EncodedVideo>) -> Result<()> {
        let Some(events) = self.events.clone() else { return Ok(()) };
        loop {
            let ev = match unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(ev) => ev,
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(()),
                Err(e) => return Err(e.into()),
            };
            let ty = unsafe { ev.GetType()? };
            if ty == METransformNeedInput.0 as u32 {
                self.need_input += 1;
            } else if ty == METransformHaveOutput.0 as u32 {
                self.pull_output(outputs)?;
            } else if ty == METransformDrainComplete.0 as u32 {
            } else {
                debug!("MFT event {ty}");
            }
        }
    }

    fn pull_output(&mut self, outputs: &mut Vec<EncodedVideo>) -> Result<()> {
        unsafe {
            loop {
                let sample = if self.provides_samples {
                    None
                } else {
                    let s = MFCreateSample()?;
                    s.AddBuffer(&MFCreateMemoryBuffer(self.output_size)?)?;
                    Some(s)
                };
                let mut buf = [MFT_OUTPUT_DATA_BUFFER {
                    dwStreamID: 0,
                    pSample: ManuallyDrop::new(sample),
                    dwStatus: 0,
                    pEvents: ManuallyDrop::new(None),
                }];
                let mut status = 0u32;
                let res = self.transform.ProcessOutput(0, &mut buf, &mut status);
                let sample = ManuallyDrop::take(&mut buf[0].pSample);
                let _events = ManuallyDrop::take(&mut buf[0].pEvents);
                match res {
                    Ok(()) => {}
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        let t = self.transform.GetOutputAvailableType(0, 0)?;
                        self.transform.SetOutputType(0, &t, 0)?;
                        continue;
                    }
                    Err(e) => return Err(anyhow!("ProcessOutput: {e}")),
                }
                let Some(sample) = sample else { return Ok(()) };
                let keyframe = sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0;
                let st = sample.GetSampleTime().unwrap_or(0);
                let mb = sample.ConvertToContiguousBuffer()?;
                let mut ptr = std::ptr::null_mut();
                let mut len = 0u32;
                mb.Lock(&mut ptr, None, Some(&mut len))?;
                let bytes = std::slice::from_raw_parts(ptr, len as usize);
                let mut data = Vec::with_capacity(len as usize + 64);
                let keyframe = if self.hevc { super::hevc_random_access(bytes) } else { keyframe || super::annexb_has_idr(bytes) };
                let has_sets = if self.hevc { super::hevc_parameter_sets(bytes) } else { annexb_nal_types(bytes).any(|t| t==7) };
                if keyframe && !has_sets {
                    if let Some(sh) = self.sequence_header.as_ref().filter(|s| !self.hevc || super::hevc_parameter_sets(s)) {
                        data.extend_from_slice(sh);
                    } else if !self.warned_missing_sps {
                        self.warned_missing_sps = true;
                        warn!("Random access frame without Annex-B parameter sets");
                    }
                }
                data.extend_from_slice(bytes);
                mb.Unlock()?;
                if self.hevc && (super::hevc_nal_types(&data).next().is_none() || (keyframe && !super::hevc_parameter_sets(&data))) {
                    bail!("HEVC driver did not produce independently decodable Annex-B output");
                }

                // Match the output to its input timestamp (1:1 in low-latency mode).
                let mut time = None;
                while let Some((t, ft)) = self.pending.pop_front() {
                    if t == st {
                        time = Some(ft);
                        break;
                    }
                    if t > st {
                        self.pending.push_front((t, ft));
                        break;
                    }
                }
                let time = time.unwrap_or_else(FrameTime::now);
                outputs.push(EncodedVideo {
                    hevc: self.hevc,
                    data: data.into(),
                    keyframe,
                    time,
                    encoded_us: unix_us(),
                    width: self.settings.width,
                    height: self.settings.height,
                });
                if self.events.is_some() {
                    return Ok(()); // async: one output per HaveOutput event
                }
            }
        }
    }
}

impl VideoEncoder for MfEncoder {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn encode(&mut self, nv12: &ID3D11Texture2D, time: FrameTime, force_idr: bool) -> Result<Vec<EncodedVideo>> {
        let mut outputs = vec![];
        let start = Instant::now();

        // Async MFTs: wait (briefly) until the encoder asks for input.
        if self.events.is_some() {
            self.poll_events(&mut outputs)?;
            while self.need_input == 0 {
                if start.elapsed() > Duration::from_millis(200) {
                    if !outputs.is_empty() { return Ok(outputs); }
                    bail!("hardware encoder stopped requesting input");
                }
                spin_wait(start);
                self.poll_events(&mut outputs)?;
            }
        }

        unsafe {
            if force_idr
                && let Some(c) = &self.codec {
                    set_u32(c, &CODECAPI_AVEncVideoForceKeyFrame, 1);
                }
            let buffer = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, nv12, 0, false)?;
            if let Ok(b2) = buffer.cast::<IMF2DBuffer>()
                && let Ok(len) = b2.GetContiguousLength() {
                    buffer.SetCurrentLength(len)?;
                }
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            let duration = 10_000_000 / self.settings.fps.max(1) as i64;
            let ts = self.frame_index * duration;
            self.frame_index += 1;
            sample.SetSampleTime(ts)?;
            sample.SetSampleDuration(duration)?;
            self.pending.push_back((ts, time));
            if self.pending.len() > 16 {
                self.pending.pop_front();
            }
            self.transform.ProcessInput(0, &sample, 0).context("ProcessInput")?;
        }

        if self.events.is_some() {
            self.need_input -= 1;
            // Wait for this frame's output (low-latency mode: produced right away).
            let before = outputs.len();
            while outputs.len() == before && start.elapsed() < Duration::from_millis(100) {
                spin_wait(start);
                self.poll_events(&mut outputs)?;
            }
        } else {
            self.pull_output(&mut outputs)?;
        }
        Ok(outputs)
    }

    fn set_bitrate(&mut self, bps: u32) -> Result<()> {
        self.settings.bitrate_bps = bps;
        if let Some(c) = &self.codec
            && !set_u32(c, &CODECAPI_AVEncCommonMeanBitRate, bps) {
                warn!("encoder rejected dynamic bitrate change");
            }
        Ok(())
    }
}

/// Short wait between event polls: yield for the first ~2 ms, then sleep 1 ms
/// (timer resolution is raised to 1 ms by `TimerResolutionGuard`).
fn spin_wait(start: Instant) {
    if start.elapsed() < Duration::from_millis(2) {
        std::thread::yield_now();
    } else {
        std::thread::sleep(Duration::from_millis(1));
    }
}

impl Drop for MfEncoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            if let Ok(s) = self.transform.cast::<IMFShutdown>() {
                let _ = s.Shutdown();
            }
        }
    }
}
