//! Windows.Graphics.Capture session for one window or monitor.
//!
//! The free-threaded frame pool signals `FrameArrived` on a system thread; we only flip a flag
//! there. The pipeline thread then drains the pool and keeps the *newest* frame, so a slow
//! consumer drops stale frames instead of queueing latency.

use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use parking_lot::{Condvar, Mutex};
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureAccess, GraphicsCaptureAccessKind,
    GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::WinRT::Direct3D11::IDirect3DDxgiInterfaceAccess;
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::core::{IInspectable, Interface};

use super::d3d::D3D;
use super::targets::CaptureTarget;
use crate::clock::FrameTime;

#[derive(Debug, Clone)]
pub struct CaptureOptions {
    pub cursor: bool,
    pub max_fps: u32,
}

pub struct CapturedFrame {
    /// Pool texture (B8G8R8A8). Valid while `_frame` is alive.
    pub texture: ID3D11Texture2D,
    pub content_width: u32,
    pub content_height: u32,
    pub time: FrameTime,
    _frame: Direct3D11CaptureFrame,
}

#[derive(Default)]
struct Signal {
    pending: Mutex<bool>,
    cv: Condvar,
}

pub struct CaptureSession {
    d3d: D3D,
    item: GraphicsCaptureItem,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    pool_size: SizeInt32,
    signal: Arc<Signal>,
    closed: Arc<AtomicBool>,
    qpc_freq: i64,
}

const PIXEL_FORMAT: DirectXPixelFormat = DirectXPixelFormat::B8G8R8A8UIntNormalized;
const BUFFERS: i32 = 2;

pub fn is_supported() -> bool {
    GraphicsCaptureSession::IsSupported().unwrap_or(false)
}

fn create_item(target: &CaptureTarget) -> Result<GraphicsCaptureItem> {
    let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
    unsafe {
        match target {
            CaptureTarget::Window { hwnd } => interop
                .CreateForWindow(HWND(*hwnd as *mut c_void))
                .context("CreateForWindow (window gone or not capturable?)"),
            CaptureTarget::Monitor { hmonitor } => interop
                .CreateForMonitor(HMONITOR(*hmonitor as *mut c_void))
                .context("CreateForMonitor"),
        }
    }
}

impl CaptureSession {
    pub fn new(d3d: &D3D, target: &CaptureTarget, opts: &CaptureOptions) -> Result<Self> {
        // Borderless capture needs consent on newer builds; unpackaged apps are granted silently.
        if let Ok(op) = GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless) {
            let _ = op.join();
        }

        let item = create_item(target)?;
        let size = item.Size()?;
        let pool_size = SizeInt32 { Width: size.Width.max(2), Height: size.Height.max(2) };
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&d3d.winrt_device, PIXEL_FORMAT, BUFFERS, pool_size)?;
        let session = pool.CreateCaptureSession(&item)?;

        // Optional / version dependent features: ignore failures.
        let _ = session.SetIsCursorCaptureEnabled(opts.cursor);
        let _ = session.SetIsBorderRequired(false);
        if opts.max_fps > 0 {
            // TimeSpan is in 100 ns units. Available since Windows 11 24H2.
            let _ = session.SetMinUpdateInterval(TimeSpan { Duration: 10_000_000 / opts.max_fps as i64 });
        }

        let signal = Arc::new(Signal::default());
        let closed = Arc::new(AtomicBool::new(false));
        {
            let signal = signal.clone();
            pool.FrameArrived(&TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(
                move |_, _| {
                    *signal.pending.lock() = true;
                    signal.cv.notify_one();
                    Ok(())
                },
            ))?;
        }
        {
            let closed = closed.clone();
            let signal = signal.clone();
            item.Closed(&TypedEventHandler::<GraphicsCaptureItem, IInspectable>::new(move |_, _| {
                closed.store(true, Ordering::SeqCst);
                signal.cv.notify_one();
                Ok(())
            }))?;
        }

        let mut qpc_freq = 0i64;
        unsafe { QueryPerformanceFrequency(&mut qpc_freq)? };

        session.StartCapture()?;
        tracing::info!(width = pool_size.Width, height = pool_size.Height, "capture started");
        Ok(Self { d3d: d3d.clone(), item, pool, session, pool_size, signal, closed, qpc_freq })
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    pub fn item_size(&self) -> (u32, u32) {
        self.item.Size().map(|s| (s.Width.max(0) as u32, s.Height.max(0) as u32)).unwrap_or((0, 0))
    }

    /// Wakes a thread blocked in [`wait_frame`](Self::wait_frame) (used for commands).
    pub fn waker(&self) -> CaptureWaker {
        CaptureWaker(self.signal.clone())
    }

    /// Waits until a frame arrives, the item closes, someone calls the waker, or `deadline` passes.
    /// Returns the newest available frame, if any.
    pub fn wait_frame(&mut self, deadline: Instant) -> Result<Option<CapturedFrame>> {
        {
            let mut pending = self.signal.pending.lock();
            while !*pending && !self.is_closed() {
                if self.signal.cv.wait_until(&mut pending, deadline).timed_out() {
                    break;
                }
                // Spurious or waker-triggered wake: return to let the caller handle commands.
                if !*pending {
                    break;
                }
            }
            *pending = false;
        }
        self.take_latest()
    }

    fn take_latest(&mut self) -> Result<Option<CapturedFrame>> {
        let mut latest: Option<Direct3D11CaptureFrame> = None;
        while let Ok(f) = self.pool.TryGetNextFrame() {
            latest = Some(f); // previous frame is dropped -> returned to the pool
        }
        let Some(frame) = latest else { return Ok(None) };

        let content = frame.ContentSize()?;
        if content.Width != self.pool_size.Width || content.Height != self.pool_size.Height {
            // Window resized: recreate the pool so the next frames have the new size.
            let new = SizeInt32 { Width: content.Width.max(2), Height: content.Height.max(2) };
            self.pool.Recreate(&self.d3d.winrt_device, PIXEL_FORMAT, BUFFERS, new)?;
            self.pool_size = new;
        }

        let surface = frame.Surface()?;
        let access: IDirect3DDxgiInterfaceAccess = surface.cast()?;
        let texture: ID3D11Texture2D = unsafe { access.GetInterface()? };

        let time = self.frame_time(frame.SystemRelativeTime()?.Duration);
        Ok(Some(CapturedFrame {
            texture,
            content_width: content.Width.max(0) as u32,
            content_height: content.Height.max(0) as u32,
            time,
            _frame: frame,
        }))
    }

    /// Converts the frame's QPC-based timestamp (100 ns units) into our clocks.
    fn frame_time(&self, ticks_100ns: i64) -> FrameTime {
        let mut now_qpc = 0i64;
        unsafe {
            let _ = QueryPerformanceCounter(&mut now_qpc);
        }
        let now_100ns = (now_qpc as i128 * 10_000_000 / self.qpc_freq as i128) as i64;
        let age = Duration::from_nanos(((now_100ns - ticks_100ns).clamp(0, 10_000_000) * 100) as u64);
        FrameTime::now_minus(age)
    }
}

impl Drop for CaptureSession {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

#[derive(Clone)]
pub struct CaptureWaker(Arc<Signal>);

impl CaptureWaker {
    pub fn wake(&self) {
        self.0.cv.notify_one();
    }
}
