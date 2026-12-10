use std::cell::{Cell, RefCell};
use std::io::Cursor;
use std::os::fd::OwnedFd;
use std::rc::Rc;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use pipewire as pw;
use pw::spa;
use pw::spa::buffer::{ChunkFlags, DataType};
use pw::spa::param::{
    ParamType,
    format::{FormatProperties, MediaSubtype, MediaType},
    video::{VideoFlags, VideoFormat, VideoInfoRaw},
};
use pw::spa::pod::{ChoiceValue, Object, Pod, Property, Value, serialize::PodSerializer};
use pw::spa::utils::{Choice, ChoiceEnum, ChoiceFlags, Direction, Fraction, Rectangle, SpaTypes};
use pw::stream::{Stream, StreamFlags, StreamState};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::frame::{Frame, Layout, MAX_HEIGHT, MAX_MAPPED_BYTES, MAX_WIDTH, PixelFormat};
use crate::portal::Target;

const FIRST_FRAME_LIMIT: Duration = Duration::from_secs(12);
// Finite blocking waits even when PipeWire sends no events; no daemon thread survives Stop.
const STOP_POLL: Duration = Duration::from_millis(50);
const MAX_BAD_FRAMES: u8 = 30;

pub(crate) struct Worker {
    stop: Arc<AtomicBool>,
    pub(crate) task: JoinHandle<Result<()>>,
}

impl Worker {
    pub fn start(fd: OwnedFd, target: Target, frames: watch::Sender<Option<Arc<Frame>>>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = Arc::clone(&stop);
        let task = tokio::task::spawn_blocking(move || read(fd, target, frames, cancel));
        Self { stop, task }
    }

    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::Release);
    }

    pub async fn stop(mut self) -> Result<()> {
        self.request_stop();
        (&mut self.task)
            .await
            .context("joining the PipeWire worker")?
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

struct State {
    layout: Option<Layout>,
    first_frame: Rc<Cell<bool>>,
    stop: Arc<AtomicBool>,
    fault: Rc<RefCell<Option<anyhow::Error>>>,
    frames: watch::Sender<Option<Arc<Frame>>>,
    invalid: u8,
}

impl State {
    fn stop_with(&self, why: anyhow::Error) {
        self.fault.borrow_mut().get_or_insert(why);
    }

    fn publish(&mut self, frame: Result<Option<Frame>>) {
        match frame {
            Ok(Some(frame)) => {
                self.invalid = 0;
                // Check the stop flag under the same watch lock that the
                // session uses to wipe the last frame. A racing callback
                // cannot republish pixels after the actor clears that slot.
                if self.frames.send_if_modified(|slot| {
                    if self.stop.load(Ordering::Acquire) {
                        return false;
                    }
                    *slot = Some(Arc::new(frame));
                    true
                }) {
                    self.first_frame.set(true);
                }
            }
            Ok(None) => {} // Empty or corrupted markers are not displayable frames.
            Err(error) => {
                self.invalid = self.invalid.saturating_add(1);
                if self.invalid >= MAX_BAD_FRAMES {
                    self.stop_with(error.context("repeated invalid PipeWire frame layout"));
                }
            }
        }
    }
}

fn read(
    fd: OwnedFd,
    target: Target,
    frames: watch::Sender<Option<Arc<Frame>>>,
    stop: Arc<AtomicBool>,
) -> Result<()> {
    if stop.load(Ordering::Acquire) {
        return Ok(());
    }
    let loop_ =
        pw::main_loop::MainLoopBox::new(None).context("creating the PipeWire event loop")?;
    let context =
        pw::context::ContextBox::new(loop_.loop_(), None).context("creating a PipeWire context")?;
    // No default server path or user-provided FD/target exists. Connect only
    // to the restricted lease granted by this exact ScreenCast session.
    let core = context
        .connect_fd(fd, None)
        .context("connecting the approved PipeWire FD")?;
    let mut props = pw::properties::properties! {
        *pw::keys::MEDIA_TYPE => "Video",
        *pw::keys::MEDIA_CATEGORY => "Capture",
        *pw::keys::MEDIA_ROLE => "Screen",
        "node.name" => "screen-share-portal-capture",
        "node.dont-fallback" => "true",
        "node.dont-reconnect" => "true",
        "node.dont-move" => "true",
        "node.follow-default-target" => "false",
        "stream.restore-target" => "false",
    };
    let legacy_pin = match target {
        Target::Serial(serial) => {
            props.insert(*pw::keys::TARGET_OBJECT, serial.to_string());
            None
        }
        Target::Node(id) => Some(id),
    };
    let stream = pw::stream::StreamBox::new(&core, "Screen Share capture", props)
        .context("creating the restricted PipeWire stream")?;

    let first_frame = Rc::new(Cell::new(false));
    let fault = Rc::new(RefCell::new(None));
    let _core_listener = core
        .add_listener_local()
        .error({
            let fault = Rc::clone(&fault);
            move |id, _, code, message| {
                if id == 0 && code < 0 {
                    fault.borrow_mut().get_or_insert_with(|| {
                        anyhow::anyhow!("PipeWire connection ended ({code}): {message}")
                    });
                }
            }
        })
        .register();

    let data = State {
        layout: None,
        first_frame: Rc::clone(&first_frame),
        stop: Arc::clone(&stop),
        fault: Rc::clone(&fault),
        frames,
        invalid: 0,
    };
    let _listener = stream
        .add_local_listener_with_user_data(data)
        .state_changed(|_, data, before, after| {
            if let StreamState::Error(message) = after {
                data.stop_with(anyhow::anyhow!(
                    "the approved PipeWire stream failed: {message}"
                ));
            } else if before != StreamState::Unconnected && after == StreamState::Unconnected {
                data.stop_with(anyhow::anyhow!("the approved PipeWire stream disconnected"));
            }
        })
        .param_changed(|stream, data, id, pod| {
            if id != ParamType::Format.as_raw() {
                return;
            }
            data.layout = None;
            data.frames.send_replace(None);
            if let Some(pod) = pod {
                match negotiate(stream, pod) {
                    Ok(layout) => {
                        data.invalid = 0;
                        data.layout = Some(layout);
                    }
                    Err(error) => data.stop_with(error),
                }
            }
        })
        .process(process)
        .register()
        .context("registering PipeWire stream callbacks")?;

    let formats = pod_bytes(formats())?;
    let mut params = [Pod::from_bytes(&formats).context("building the packed video format")?];
    stream
        .connect(
            Direction::Input,
            legacy_pin,
            StreamFlags::AUTOCONNECT
                | StreamFlags::MAP_BUFFERS
                | StreamFlags::DONT_RECONNECT
                | StreamFlags::NO_CONVERT,
            &mut params,
        )
        .context("negotiating the portal-approved capture stream")?;

    let start = Instant::now();
    while !stop.load(Ordering::Acquire) {
        if let Some(error) = fault.borrow_mut().take() {
            return Err(error);
        }
        let dispatched = loop_.loop_().iterate(pw::loop_::Timeout::Finite(STOP_POLL));
        if dispatched < 0 {
            let error = std::io::Error::from_raw_os_error(-dispatched);
            ensure!(
                error.kind() == std::io::ErrorKind::Interrupted,
                "PipeWire dispatch failed: {error}"
            );
        }
        if !first_frame.get() && start.elapsed() > FIRST_FRAME_LIMIT {
            bail!("no supported CPU-readable frame from the approved PipeWire stream");
        }
    }
    let _ = stream.disconnect();
    Ok(())
}

fn formats() -> Object {
    spa::pod::object!(
        SpaTypes::ObjectParamFormat,
        ParamType::EnumFormat,
        spa::pod::property!(FormatProperties::MediaType, Id, MediaType::Video),
        spa::pod::property!(FormatProperties::MediaSubtype, Id, MediaSubtype::Raw),
        spa::pod::property!(
            FormatProperties::VideoFormat,
            Choice,
            Enum,
            Id,
            VideoFormat::BGRx,
            VideoFormat::BGRx,
            VideoFormat::BGRA,
            VideoFormat::RGBx,
            VideoFormat::RGBA
        ),
        spa::pod::property!(
            FormatProperties::VideoSize,
            Choice,
            Range,
            Rectangle,
            Rectangle {
                width: 1920,
                height: 1080
            },
            Rectangle {
                width: 1,
                height: 1
            },
            Rectangle {
                width: MAX_WIDTH,
                height: MAX_HEIGHT
            }
        ),
        spa::pod::property!(
            FormatProperties::VideoFramerate,
            Choice,
            Range,
            Fraction,
            Fraction { num: 30, denom: 1 },
            Fraction { num: 0, denom: 1 },
            Fraction { num: 240, denom: 1 }
        ),
    )
}

fn memory_only() -> Object {
    let mask = (1 << DataType::MemFd.as_raw()) | (1 << DataType::MemPtr.as_raw());
    Object {
        type_: SpaTypes::ObjectParamBuffers.as_raw(),
        id: ParamType::Buffers.as_raw(),
        properties: vec![
            Property::new(spa::sys::SPA_PARAM_BUFFERS_blocks, Value::Int(1)),
            Property::new(
                spa::sys::SPA_PARAM_BUFFERS_dataType,
                Value::Choice(ChoiceValue::Int(Choice(
                    ChoiceFlags::empty(),
                    ChoiceEnum::Flags {
                        default: mask,
                        flags: vec![mask],
                    },
                ))),
            ),
        ],
    }
}

fn pod_bytes(object: Object) -> Result<Vec<u8>> {
    let (out, _) = PodSerializer::serialize(Cursor::new(Vec::new()), &Value::Object(object))
        .context("serializing a PipeWire stream parameter")?;
    Ok(out.into_inner())
}

fn negotiate(stream: &Stream, pod: &Pod) -> Result<Layout> {
    let layout = format_layout(pod)?;
    let bytes = pod_bytes(memory_only())?;
    stream
        .update_params(&mut [Pod::from_bytes(&bytes).context("building the SHM buffer parameter")?])
        .context("negotiating CPU-readable PipeWire buffers")?;
    Ok(layout)
}

fn format_layout(pod: &Pod) -> Result<Layout> {
    let (ty, sub) = spa::param::format_utils::parse_format(pod)
        .context("parsing the negotiated stream format")?;
    ensure!(
        ty == MediaType::Video && sub == MediaSubtype::Raw,
        "not a raw video stream"
    );
    let mut info = VideoInfoRaw::new();
    info.parse(pod).context("parsing raw video dimensions")?;
    ensure!(
        !info.flags().contains(VideoFlags::MODIFIER),
        "the compositor only offered DMA-BUF video; no SHM format"
    );
    let format = match info.format() {
        VideoFormat::BGRx => PixelFormat::Bgrx,
        VideoFormat::BGRA => PixelFormat::Bgra,
        VideoFormat::RGBx => PixelFormat::Rgbx,
        VideoFormat::RGBA => PixelFormat::Rgba,
        other => bail!("unsupported raw PipeWire pixel format: {other:?}"),
    };
    let size = info.size();
    let layout = Layout {
        width: size.width,
        height: size.height,
        format,
    };
    layout.validate()?;
    Ok(layout)
}

fn process(stream: &Stream, data: &mut State) {
    let Some(mut newest) = stream.dequeue_buffer() else {
        return;
    };
    // Drop older queued buffers without copying; never hold a PipeWire lease
    // across an await or return it to the application.
    for _ in 0..15 {
        let Some(next) = stream.dequeue_buffer() else {
            break;
        };
        newest = next;
    }
    if data.stop.load(Ordering::Acquire) || data.fault.borrow().is_some() {
        return;
    }
    let Some(layout) = data.layout else { return };
    let time = Instant::now();
    let frame = (|| {
        let [plane] = newest.datas_mut() else {
            bail!("expected one packed pixel buffer");
        };
        ensure!(
            matches!(plane.type_(), DataType::MemFd | DataType::MemPtr),
            "PipeWire frame is not CPU-readable SHM"
        );
        ensure!(
            !plane.as_raw().chunk.is_null(),
            "PipeWire frame is missing its chunk"
        );
        let chunk = plane.chunk();
        let skip = spa::sys::SPA_CHUNK_FLAG_EMPTY | (ChunkFlags::CORRUPTED.bits() as u32);
        if chunk.size() == 0 || ((chunk.flags().bits() as u32) & skip) != 0 {
            return Ok(None);
        }
        let (offset, size, stride) = (chunk.offset(), chunk.size(), chunk.stride());
        ensure!(
            plane.as_raw().maxsize as usize <= MAX_MAPPED_BYTES,
            "oversized shared frame buffer"
        );
        let bytes = plane
            .data()
            .context("PipeWire frame has no mapped SHM data")?;
        Ok(Some(layout.copy(bytes, offset, size, stride, time)?))
    })();
    data.publish(frame);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn format(format: VideoFormat, with_modifier: bool, width: u32) -> Vec<u8> {
        let mut obj = spa::pod::object!(
            SpaTypes::ObjectParamFormat,
            ParamType::Format,
            spa::pod::property!(FormatProperties::MediaType, Id, MediaType::Video),
            spa::pod::property!(FormatProperties::MediaSubtype, Id, MediaSubtype::Raw),
            spa::pod::property!(FormatProperties::VideoFormat, Id, format),
            spa::pod::property!(
                FormatProperties::VideoSize,
                Rectangle,
                Rectangle { width, height: 200 }
            ),
        );
        if with_modifier {
            obj.properties.push(Property::new(
                FormatProperties::VideoModifier.as_raw(),
                Value::Long(0xDEADBEEF),
            ));
        }
        pod_bytes(obj).unwrap()
    }

    #[test]
    fn accepts_packed_only_and_checks_extent() {
        let bytes = format(VideoFormat::BGRA, false, 300);
        let layout = format_layout(Pod::from_bytes(&bytes).unwrap()).unwrap();
        assert_eq!(
            (layout.width, layout.height, layout.format),
            (300, 200, PixelFormat::Bgra)
        );
        for bytes in [
            format(VideoFormat::I420, false, 300),
            format(VideoFormat::BGRA, true, 300),
            format(VideoFormat::BGRA, false, 0),
        ] {
            assert!(format_layout(Pod::from_bytes(&bytes).unwrap()).is_err());
        }
    }
}
