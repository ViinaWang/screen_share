//! Test-only adapter entry point for a private Wayland session. No IPC, streamer,
//! optional fallback, or executable screen capture command in the shipped GPUI app.
#[cfg(target_os = "linux")]
use anyhow::{Context, Result, bail, ensure};
#[cfg(target_os = "linux")]
use ss_linux_capture::{Capture, CaptureEnd, CaptureOptions, Frame, FrameReader, PixelFormat};
#[cfg(target_os = "linux")]
use std::{path::Path, time::Duration};

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("Linux portal capture is unavailable");
}

#[cfg(target_os = "linux")]
#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [mode, directory] = args.as_slice() else {
        bail!("usage: portal_frames picker-cancel|stop-picker|stop|portal-gone EVIDENCE_DIR");
    };
    let mode = mode.to_str().context("invalid test mode")?;
    let out = Path::new(directory);
    ensure!(
        matches!(
            mode,
            "picker-cancel" | "stop-picker" | "stop" | "portal-gone"
        ),
        "invalid test mode"
    );
    ensure!(
        std::env::var("WLR_BACKENDS").as_deref() == Ok("headless")
            && std::env::var_os("DISPLAY").is_none(),
        "use a private headless test session"
    );
    ensure!(out.is_dir(), "missing evidence directory");
    let mut stop = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    let capture = Capture::request(CaptureOptions::default());
    let mut frames = capture.subscribe();
    let end = if mode == "picker-cancel" {
        ensure!(
            tokio::time::timeout(Duration::from_secs(35), frames.next())
                .await?
                .is_none(),
            "frame before approval"
        );
        capture.wait().await?
    } else if mode == "stop-picker" {
        tokio::select! {
            _ = stop.recv() => {}
            _ = frames.next() => bail!("capture produced an event before the host stopped the picker"),
            _ = tokio::time::sleep(Duration::from_secs(35)) => bail!("host did not stop the picker"),
        }
        capture.stop().await?
    } else {
        let dark =
            tokio::time::timeout(Duration::from_secs(20), until_luma(&mut frames, |y| y < 60))
                .await??
                .context("approved stream ended before the dark frame")?;
        evidence(out, mode, "dark", dark)?;
        let light = tokio::time::timeout(
            Duration::from_secs(20),
            until_luma(&mut frames, |y| y > 180),
        )
        .await??
        .context("approved stream ended before the light frame")?;
        ensure!(
            (light.0, light.1) == (dark.0, dark.1),
            "test display resolution changed unexpectedly"
        );
        evidence(out, mode, "light", light)?;
        if mode == "stop" {
            tokio::time::timeout(Duration::from_secs(4), capture.stop()).await??
        } else {
            // The harness kills only the portal frontend it just started and
            // keeps the approved compositor and PipeWire daemon alive.
            tokio::time::timeout(Duration::from_secs(8), capture.wait()).await??
        }
    };
    let expected = match mode {
        "picker-cancel" => CaptureEnd::PickerCancelled,
        "portal-gone" => CaptureEnd::PortalClosed,
        _ => CaptureEnd::Stopped,
    };
    ensure!(
        end == expected,
        "incorrect terminal state: got {end:?}, expected {expected:?}"
    );
    ensure!(
        tokio::time::timeout(Duration::from_millis(250), frames.next())
            .await?
            .is_none(),
        "frame after closure"
    );
    std::fs::write(out.join(format!("{mode}.ended")), format!("{end:?}\n"))?;
    println!("PASS: {mode} → {end:?}, no frames after closure");
    Ok(())
}

#[cfg(target_os = "linux")]
async fn until_luma(
    frames: &mut FrameReader,
    expect: impl Fn(u8) -> bool,
) -> Result<Option<(u32, u32, PixelFormat, u8)>> {
    while let Some(frame) = frames.next().await {
        let area = frame.width as usize * frame.height as usize;
        ensure!(
            frame.bytes.len() == area * 4,
            "packed frame length mismatch"
        );
        let y = luma(&frame);
        if expect(y) {
            return Ok(Some((frame.width, frame.height, frame.format, y)));
        }
    }
    Ok(None)
}

#[cfg(target_os = "linux")]
fn luma(frame: &Frame) -> u8 {
    // Sample R/G/B, never the alpha/unused byte. All test colors are grayscale
    // and well separated, so native BGR vs RGB order is irrelevant here.
    let points = frame.bytes.chunks_exact(4).step_by(67);
    let num = points.len() as u32;
    let sum: u32 = points
        .map(|pixel| (u32::from(pixel[0]) + u32::from(pixel[1]) + u32::from(pixel[2])) / 3)
        .sum();
    (sum / num) as u8
}

#[cfg(target_os = "linux")]
fn evidence(
    out: &Path,
    mode: &str,
    stage: &str,
    sample: (u32, u32, PixelFormat, u8),
) -> Result<()> {
    let final_path = out.join(format!("{mode}.{stage}"));
    let temp = final_path.with_extension(format!("{stage}.tmp"));
    let line = format!(
        "{}x{} {:?} mean_y={}\n",
        sample.0, sample.1, sample.2, sample.3
    );
    std::fs::write(&temp, &line)?;
    std::fs::rename(temp, final_path)?;
    print!("{mode} {stage}: {line}");
    Ok(())
}
