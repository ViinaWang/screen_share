//! Video pipeline thread: WGC capture → GPU convert/scale → H.264 encode → RTC engine.
//!
//! Scheduling rules (all aimed at minimal latency):
//! * Always encode the *newest* captured frame; frames arriving faster than `fps` only update the
//!   input texture and are encoded at the next slot.
//! * Keyframe requests (PLI/FIR/new viewer) are coalesced: at most one IDR per [`IDR_MIN_INTERVAL`].
//!   If the source is static, the cached last frame is re-encoded as IDR immediately.
//! * A static source is still refreshed every [`IDLE_REFRESH`] so stats/timeouts stay healthy.
//! * Resolution changes are debounced ([`RESIZE_DEBOUNCE`]); meanwhile frames are letterboxed.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use parking_lot::Mutex;
use tokio::sync::mpsc::UnboundedSender;
use tracing::{info, warn};

use super::convert::{Converter, output_size};
use super::{EncoderKind, EncoderSettings, VideoEncoder};
use crate::capture::targets::{is_window_alive, is_window_minimized};
use crate::capture::wgc::CaptureWaker;
use crate::capture::{CaptureOptions, CaptureSession, CaptureTarget, D3D};
use crate::clock::FrameTime;
use crate::media::{MediaMsg, SourceState};

pub const IDR_MIN_INTERVAL: Duration = Duration::from_millis(250);
pub const IDLE_REFRESH: Duration = Duration::from_millis(1000);
pub const RESIZE_DEBOUNCE: Duration = Duration::from_millis(300);

#[derive(Debug, Clone)]
pub struct VideoConfig {
    pub target: CaptureTarget,
    pub max_width: u32,
    pub max_height: u32,
    pub fps: u32,
    pub bitrate_bps: u32,
    pub encoder: EncoderKind,
    pub cursor: bool,
}

#[derive(Default)]
struct Shared {
    hevc_available: AtomicBool,
    want_hevc: AtomicBool,
    stop: AtomicBool,
    keyframe: AtomicBool,
    bitrate: AtomicU32,
    waker: Mutex<Option<CaptureWaker>>,
}

/// Cloneable handle used by the RTC engine to ask for keyframes / bitrate changes.
#[derive(Clone)]
pub struct VideoControl(Arc<Shared>);

impl std::fmt::Debug for VideoControl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("VideoControl")
    }
}

impl VideoControl {
    pub fn hevc_available(&self) -> bool { self.0.hevc_available.load(Ordering::Acquire) }
    pub fn prefer_hevc(&self,want:bool) {
        if self.0.want_hevc.load(Ordering::Relaxed)!=want { self.0.want_hevc.store(want,Ordering::Release); self.request_keyframe(); }
    }
    pub fn request_keyframe(&self) {
        self.0.keyframe.store(true, Ordering::SeqCst);
        self.wake();
    }
    pub fn set_bitrate(&self, bps: u32) {
        self.0.bitrate.store(bps, Ordering::SeqCst);
        self.wake();
    }
    fn wake(&self) {
        if let Some(w) = &*self.0.waker.lock() {
            w.wake();
        }
    }
}

pub struct VideoPipeline {
    control: VideoControl,
    thread: Option<JoinHandle<()>>,
}

impl VideoPipeline {
    pub fn start(d3d: D3D, cfg: VideoConfig, tx: UnboundedSender<MediaMsg>) -> Self {
        let shared = Arc::new(Shared::default());
        shared.bitrate.store(cfg.bitrate_bps, Ordering::SeqCst);
        let control = VideoControl(shared.clone());
        let thread = std::thread::Builder::new()
            .name("video-pipeline".into())
            .spawn(move || {
                raise_thread_priority();
                let result = run(&d3d, &cfg, &shared, &tx);
                let error = result.err().map(|e| format!("{e:#}"));
                if let Some(e) = &error {
                    warn!("video pipeline stopped: {e}");
                }
                let _ = tx.send(MediaMsg::VideoState(SourceState::Stopped { error }));
            })
            .expect("spawn video thread");
        Self { control, thread: Some(thread) }
    }

    pub fn control(&self) -> VideoControl {
        self.control.clone()
    }

    pub fn stop(mut self) {
        self.control.0.stop.store(true, Ordering::SeqCst);
        self.control.wake();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for VideoPipeline {
    fn drop(&mut self) {
        self.control.0.stop.store(true, Ordering::SeqCst);
        self.control.wake();
    }
}

fn raise_thread_priority() {
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL};
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }
}

pub fn create_encoder(kind: EncoderKind, d3d: &D3D, s: EncoderSettings) -> Result<Box<dyn VideoEncoder>> {
    if matches!(kind, EncoderKind::Auto | EncoderKind::Hardware) {
        match super::mf::MfEncoder::new(d3d, s.clone()) {
            Ok(e) => return Ok(Box::new(e)),
            Err(e) if kind == EncoderKind::Hardware => return Err(e.context("hardware encoder")),
            Err(e) => warn!("hardware encoder unavailable, falling back to software: {e:#}"),
        }
    }
    Ok(Box::new(super::sw::SoftwareEncoder::new(d3d, s)?))
}

fn run(d3d: &D3D, cfg: &VideoConfig, shared: &Shared, tx: &UnboundedSender<MediaMsg>) -> Result<()> {
    unsafe {
        let _ = windows::Win32::System::WinRT::RoInitialize(windows::Win32::System::WinRT::RO_INIT_MULTITHREADED);
    }
    let opts = CaptureOptions { cursor: cfg.cursor, max_fps: cfg.fps };
    let mut cap = CaptureSession::new(d3d, &cfg.target, &opts).context("starting capture")?;
    *shared.waker.lock() = Some(cap.waker());

    let (iw, ih) = cap.item_size();
    let (mut ow, mut oh) = output_size(iw, ih, cfg.max_width, cfg.max_height);
    let mut conv = Converter::new(d3d, iw.max(2), ih.max(2), ow, oh)?;
    let mut bitrate = shared.bitrate.load(Ordering::SeqCst);
    let settings = |w, h, bitrate| EncoderSettings { width: w, height: h, fps: cfg.fps, bitrate_bps: bitrate };
    let mut baseline_kind=cfg.encoder;
    let mut enc = create_encoder(baseline_kind, d3d, settings(ow, oh, bitrate))?;
    shared.hevc_available.store(cfg.encoder != EncoderKind::Software && super::mf::MfEncoder::hevc_registered(),Ordering::Release);
    let mut hevc = false;
    let mut awaiting_irap: Option<Instant> = None;
    info!(encoder = %enc.name(), ow, oh, "video pipeline started");
    let _ = tx.send(MediaMsg::VideoState(SourceState::Started { encoder: enc.name(), width: ow, height: oh, fps: cfg.fps }));

    let interval = Duration::from_secs_f64(1.0 / cfg.fps.max(1) as f64);
    let mut last_encode = Instant::now() - interval;
    let mut last_idr: Option<Instant> = None;
    let mut dirty = false;
    let mut have_input = false;
    let mut last_time = FrameTime::now();
    let mut pending_resize: Option<((u32, u32), Instant)> = None;
    let mut paused = false;
    let mut last_state_check = Instant::now();
    let window = match cfg.target {
        CaptureTarget::Window { hwnd } => Some(hwnd),
        _ => None,
    };

    loop {
        if shared.stop.load(Ordering::SeqCst) {
            return Ok(());
        }
        if cap.is_closed() || window.is_some_and(|h| !is_window_alive(h)) {
            anyhow::bail!("the shared window was closed");
        }

        let now = Instant::now();
        let kf_wanted = shared.keyframe.load(Ordering::SeqCst);
        let idr_ready_at = last_idr.map_or(now, |t| t + IDR_MIN_INTERVAL);
        let mut deadline = now + Duration::from_millis(100);
        if dirty {
            deadline = deadline.min(last_encode + interval);
        }
        if kf_wanted && have_input {
            deadline = deadline.min(idr_ready_at);
        }
        if have_input {
            deadline = deadline.min(last_encode + IDLE_REFRESH);
        }
        if let Some((_, t)) = pending_resize {
            deadline = deadline.min(t + RESIZE_DEBOUNCE);
        }

        if let Some(frame) = cap.wait_frame(deadline)? {
            let (cw, ch) = (frame.content_width.max(2), frame.content_height.max(2));
            if conv.input_size() != (cw, ch) {
                // Source size changed: new input texture, keep current output size for now.
                conv = Converter::new(d3d, cw, ch, ow, oh)?;
            }
            conv.upload(&frame.texture, cw, ch);
            last_time = frame.time;
            dirty = true;
            have_input = true;
            let desired = output_size(cw, ch, cfg.max_width, cfg.max_height);
            if desired != (ow, oh) {
                if pending_resize.map(|(s, _)| s) != Some(desired) {
                    pending_resize = Some((desired, Instant::now()));
                }
            } else {
                pending_resize = None;
            }
            if paused {
                paused = false;
                let _ = tx.send(MediaMsg::VideoState(SourceState::Resumed));
            }
        }

        let now = Instant::now();

        // Debounced resolution change → new converter output + encoder, forced IDR.
        if let Some(((w, h), t)) = pending_resize
            && now >= t + RESIZE_DEBOUNCE {
                pending_resize = None;
                let (iw, ih) = conv.input_size();
                conv = Converter::new(d3d, iw, ih, w, h)?;
                enc = create_encoder(baseline_kind, d3d, settings(w, h, bitrate))?;
                hevc=false; awaiting_irap=None;
                (ow, oh) = (w, h);
                dirty = true;
                shared.keyframe.store(true, Ordering::SeqCst);
                last_idr = None;
                info!(w, h, "output resolution changed");
                let _ = tx.send(MediaMsg::VideoState(SourceState::Resized { width: w, height: h }));
            }

        let desired_hevc=cfg!(feature="native-hevc") && shared.hevc_available.load(Ordering::Acquire) && shared.want_hevc.load(Ordering::Acquire);
        if desired_hevc != hevc {
            if desired_hevc {
                match super::mf::MfEncoder::for_codec(d3d,settings(ow,oh,bitrate),true) {
                    Ok(e)=>{enc=Box::new(e);hevc=true;awaiting_irap=Some(Instant::now());}
                    Err(e)=>{warn!("HEVC unavailable, retaining H.264: {e:#}");shared.hevc_available.store(false,Ordering::Release);}
                }
            } else {
                enc=create_encoder(baseline_kind,d3d,settings(ow,oh,bitrate))?;
                hevc=false;awaiting_irap=None;
            }
            let _=tx.send(MediaMsg::VideoState(SourceState::Started {encoder:enc.name(),width:ow,height:oh,fps:cfg.fps}));
            dirty=have_input;last_idr=None;shared.keyframe.store(true,Ordering::Release);
        }
        let new_bitrate = shared.bitrate.load(Ordering::SeqCst);
        if new_bitrate != bitrate {
            bitrate = new_bitrate;
            if let Err(e) = enc.set_bitrate(bitrate) {
                warn!("set_bitrate failed: {e:#}");
            }
        }

        // Minimized windows produce no frames; tell viewers why the picture froze.
        if now - last_state_check > Duration::from_millis(250) {
            last_state_check = now;
            if let Some(h) = window {
                let minimized = is_window_minimized(h);
                if minimized && !paused {
                    paused = true;
                    let _ = tx.send(MediaMsg::VideoState(SourceState::Paused { reason: "window minimized".into() }));
                }
            }
        }

        if !have_input {
            continue;
        }
        let kf_wanted = shared.keyframe.load(Ordering::SeqCst);
        let want_idr = kf_wanted && last_idr.is_none_or(|t| now >= t + IDR_MIN_INTERVAL);
        let due = (dirty && now >= last_encode + interval) || want_idr || now >= last_encode + IDLE_REFRESH;
        if !due {
            continue;
        }

        let time = if dirty { last_time } else { FrameTime::now() };
        if want_idr {
            shared.keyframe.store(false, Ordering::SeqCst);
        }
        let nv12 = conv.convert()?;
        let result=enc.encode(&nv12,time,want_idr || awaiting_irap.is_some());
        if hevc && (result.is_err() || awaiting_irap.is_some_and(|t| t.elapsed()>Duration::from_secs(2))) {
            warn!("HEVC driver failed or provided no random-access frame; falling back to H.264");
            shared.hevc_available.store(false,Ordering::Release);
            shared.keyframe.store(true,Ordering::Release);
            continue;
        }
        if !hevc && result.is_err() && baseline_kind==EncoderKind::Auto {
            // A registered hardware MFT may fail after initialization (driver reset / stream change).
            // In Auto mode recover once on OpenH264 instead of ending the share or looping devices.
            baseline_kind=EncoderKind::Software;
            shared.hevc_available.store(false,Ordering::Release);
            enc=create_encoder(baseline_kind,d3d,settings(ow,oh,bitrate))?;
            let _=tx.send(MediaMsg::VideoState(SourceState::Started {encoder:enc.name(),width:ow,height:oh,fps:cfg.fps}));
            shared.keyframe.store(true,Ordering::Release);last_idr=None;continue;
        }
        for out in result? {
            if hevc && awaiting_irap.is_some() {
                if !out.keyframe { continue; }
                awaiting_irap=None;
            }
            if out.keyframe {
                last_idr = Some(now);
            }
            if tx.send(MediaMsg::Video(out)).is_err() {
                return Ok(());
            }
        }
        last_encode = now;
        dirty = false;
    }
}
