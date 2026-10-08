//! Audio: WASAPI loopback → Opus (10 ms frames) → RTC engine.
//!
//! * Window shares capture the audio of the window's process tree (process loopback, Windows 10 2004+).
//! * Monitor shares capture the whole system mix *excluding this process tree* (same API in exclude mode).
//!
//! Loopback delivers nothing while the source is silent, so the RTP timeline is re-anchored to the
//! wall clock after gaps (otherwise timestamps would lag real time and the receiver would buffer).

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use tokio::sync::mpsc::UnboundedSender;
use tracing::{info, warn};
use wasapi::{AudioClient, Direction, SampleType, StreamMode, WaveFormat};

use crate::clock::FrameTime;
use crate::media::{EncodedAudio, MediaMsg, SourceState};

const RATE: u32 = 48_000;
const CHANNELS: usize = 2;
/// 10 ms frames: lowest Opus framing that keeps good quality, minimal packetisation delay.
const FRAME: usize = 480;
const BYTES_PER_FRAME: usize = FRAME * CHANNELS * 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioSource {
    /// Audio of this process and its children.
    ProcessTree(u32),
    /// Everything except this application's own process tree.
    SystemExceptSelf,
}

pub struct AudioCapture {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl AudioCapture {
    pub fn start(source: AudioSource, bitrate: u32, tx: UnboundedSender<MediaMsg>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = stop.clone();
        let thread = std::thread::Builder::new()
            .name("audio-capture".into())
            .spawn(move || {
                let res = run(source, bitrate, &s2, &tx);
                let error = res.err().map(|e| format!("{e:#}"));
                if let Some(e) = &error {
                    warn!("audio capture stopped: {e}");
                }
                let _ = tx.send(MediaMsg::AudioState(SourceState::Stopped { error }));
            })
            .expect("spawn audio thread");
        Self { stop, thread: Some(thread) }
    }

    pub fn stop(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn run(source: AudioSource, bitrate: u32, stop: &AtomicBool, tx: &UnboundedSender<MediaMsg>) -> Result<()> {
    let _ = wasapi::initialize_mta();
    let format = WaveFormat::new(32, 32, &SampleType::Float, RATE as usize, CHANNELS, None);
    let mut client = match source {
        AudioSource::ProcessTree(pid) => AudioClient::new_application_loopback_client(pid, true),
        AudioSource::SystemExceptSelf => AudioClient::new_application_loopback_client(std::process::id(), false),
    }
    .map_err(|e| anyhow!("process loopback unavailable (Windows 10 2004+ required): {e}"))?;
    client
        .initialize_client(&format, &Direction::Capture, &StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: 0 })
        .map_err(|e| anyhow!("initialize loopback client: {e}"))?;
    let event = client.set_get_eventhandle().map_err(|e| anyhow!("event handle: {e}"))?;
    let capture = client.get_audiocaptureclient().map_err(|e| anyhow!("capture client: {e}"))?;

    let mut enc = opus::Encoder::new(RATE, opus::Channels::Stereo, opus::Application::LowDelay).context("opus encoder")?;
    enc.set_bitrate(opus::Bitrate::Bits(bitrate as i32)).context("opus bitrate")?;
    let _ = enc.set_inband_fec(true);
    let _ = enc.set_packet_loss_perc(5);

    client.start_stream().map_err(|e| anyhow!("start loopback stream: {e}"))?;
    info!(?source, "audio capture started");
    let _ = tx.send(MediaMsg::AudioState(SourceState::Started { encoder: "opus".into(), width: 0, height: 0, fps: 100 }));

    let start = Instant::now();
    let mut queue: VecDeque<u8> = VecDeque::with_capacity(BYTES_PER_FRAME * 8);
    let mut pcm = vec![0f32; FRAME * CHANNELS];
    let mut out = vec![0u8; 1500];
    let mut pos: u64 = 0;

    while !stop.load(Ordering::SeqCst) {
        // Timeouts are normal while the source is silent.
        let _ = event.wait_for_event(100);
        while let Some(n) = capture.get_next_packet_size().map_err(|e| anyhow!("{e}"))? {
            if n == 0 {
                break;
            }
            capture.read_from_device_to_deque(&mut queue).map_err(|e| anyhow!("{e}"))?;
        }

        while queue.len() >= BYTES_PER_FRAME {
            // Re-anchor the RTP timeline if it drifted from the wall clock (silence gaps).
            let queued = (queue.len() / (CHANNELS * 4)) as u64;
            let now_pos = (start.elapsed().as_secs_f64() * RATE as f64) as u64;
            let frame_start = now_pos.saturating_sub(queued);
            if pos.abs_diff(frame_start) > 2 * RATE as u64 / 50 {
                pos = frame_start / FRAME as u64 * FRAME as u64;
            }
            for (i, s) in pcm.iter_mut().enumerate() {
                let b = [queue[i * 4], queue[i * 4 + 1], queue[i * 4 + 2], queue[i * 4 + 3]];
                *s = f32::from_le_bytes(b);
            }
            queue.drain(..BYTES_PER_FRAME);
            let len = enc.encode_float(&pcm, &mut out).context("opus encode")?;
            let age = Duration::from_secs_f64(queued as f64 / RATE as f64);
            let msg = MediaMsg::Audio(EncodedAudio { data: out[..len].into(), sample_pos: pos, time: FrameTime::now_minus(age) });
            if tx.send(msg).is_err() {
                return Ok(());
            }
            pos += FRAME as u64;
        }
    }
    let _ = client.stop_stream();
    Ok(())
}
