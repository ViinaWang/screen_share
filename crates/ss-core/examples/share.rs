//! Headless sharer for testing / prototyping.
//!
//! ```text
//! cargo run -p ss-core --example share -- --list
//! cargo run -p ss-core --example share -- --monitor 0
//! cargo run -p ss-core --example share -- --window "Notepad"
//! cargo run -p ss-core --example share -- --monitor 0 --control-auto-approve --control-dry-run
//! ```
//!
//! Remote-control decisions can be typed on stdin: `approve <viewer>`, `deny <viewer>`,
//! `give <viewer>`, `revoke`, `key <hex>` (control key), `key` (clear it).

use std::net::IpAddr;

use clap::Parser;
use ss_core::capture::{CaptureTarget, list_monitors, list_windows};
use ss_core::rtc::engine::{ControlCmd, EngineEvent};
use ss_core::video::EncoderKind;
use ss_core::{Config, Sharer, SharerEvent};

#[derive(Parser, Debug)]
struct Args {
    /// List windows and monitors and exit.
    #[arg(long)]
    list: bool,
    /// Monitor index to share.
    #[arg(long)]
    monitor: Option<usize>,
    /// Share the first window whose title contains this text.
    #[arg(long)]
    window: Option<String>,
    #[arg(long, default_value_t = ss_protocol::DEFAULT_PORT)]
    port: u16,
    #[arg(long)]
    ip: Vec<IpAddr>,
    #[arg(long, default_value_t = 60)]
    fps: u32,
    #[arg(long, default_value_t = 10_000)]
    bitrate_kbps: u32,
    #[arg(long, value_enum, default_value = "auto")]
    encoder: Enc,
    /// External signaling server, e.g. ws://host:7800/ws
    #[arg(long)]
    signal_url: Option<String>,
    #[arg(long)]
    token: Option<String>,
    /// Serve the viewer over HTTPS with a self-signed certificate.
    #[arg(long)]
    https: bool,
    /// Drop this fraction of outgoing RTP packets (loss testing).
    #[arg(long, default_value_t = 0.0)]
    sim_loss: f32,
    /// Disable the RTP playout-delay extension.
    #[arg(long)]
    no_playout_delay: bool,
    #[arg(long, value_enum, default_value = "auto")]
    audio: Aud,
    #[arg(long, default_value_t = 1920)]
    max_width: u32,
    #[arg(long, default_value_t = 1080)]
    max_height: u32,
    /// Approve every remote-control request automatically (testing).
    #[arg(long)]
    control_auto_approve: bool,
    /// Log remote-control input instead of injecting it (testing).
    #[arg(long)]
    control_dry_run: bool,
}

#[derive(clap::ValueEnum, Clone, Debug)]
enum Aud {
    Off,
    Auto,
    System,
}

#[derive(clap::ValueEnum, Clone, Debug)]
enum Enc {
    Auto,
    Hw,
    Sw,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,str0m=warn,dimpl=warn".into()),
        )
        .init();
    ss_core::init_crypto();
    ss_core::init_dpi_awareness();
    let args = Args::parse();

    if args.list {
        for (i, m) in list_monitors().iter().enumerate() {
            println!("monitor {i}: {}", m.label());
        }
        for w in list_windows() {
            println!("window {:#x}: [{}] {} ({}x{}){}", w.hwnd, w.process_name, w.title, w.width, w.height,
                if w.minimized { " minimized" } else { "" });
        }
        return Ok(());
    }

    let target = if let Some(q) = &args.window {
        let q = q.to_lowercase();
        let w = list_windows()
            .into_iter()
            .find(|w| w.title.to_lowercase().contains(&q))
            .ok_or_else(|| anyhow::anyhow!("no window matches {q:?}"))?;
        println!("sharing window: {}", w.title);
        CaptureTarget::Window { hwnd: w.hwnd }
    } else {
        let idx = args.monitor.unwrap_or(0);
        let m = list_monitors().into_iter().nth(idx).ok_or_else(|| anyhow::anyhow!("no monitor {idx}"))?;
        println!("sharing {}", m.label());
        CaptureTarget::Monitor { hmonitor: m.hmonitor }
    };

    let mut cfg = Config {
        port: args.port,
        host_ips: args.ip.clone(),
        fps: args.fps,
        bitrate_kbps: args.bitrate_kbps,
        max_width: args.max_width,
        max_height: args.max_height,
        encoder: match args.encoder {
            Enc::Auto => EncoderKind::Auto,
            Enc::Hw => EncoderKind::Hardware,
            Enc::Sw => EncoderKind::Software,
        },
        sim_loss: args.sim_loss,
        audio: match args.audio {
            Aud::Off => ss_core::config::AudioMode::Off,
            Aud::Auto => ss_core::config::AudioMode::Auto,
            Aud::System => ss_core::config::AudioMode::System,
        },
        control_auto_approve: args.control_auto_approve,
        control_dry_run: args.control_dry_run,
        ..Config::default()
    };
    if args.no_playout_delay {
        cfg.playout_delay_ms = None;
    }
    if args.https {
        cfg.https = ss_core::config::HttpsMode::SelfSigned;
    }
    if let Some(u) = &args.signal_url {
        cfg.signaling = ss_core::config::SignalingMode::External;
        cfg.signaling_url = u.clone();
        cfg.publisher_token = args.token.clone();
    }

    let (mut sharer, mut events) = Sharer::start(cfg).await?;
    println!("GPU: {}", sharer.adapter_name());
    for u in sharer.viewer_urls() {
        println!("viewer: {u}");
    }
    sharer.start_share(target)?;

    // Remote-control decisions from stdin (one command per line).
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel::<ControlCmd>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            let Ok(line) = line else { break };
            let mut it = line.split_whitespace();
            let cmd = match (it.next(), it.next()) {
                (Some("approve"), Some(v)) => ControlCmd::Approve(v.into()),
                (Some("deny"), Some(v)) => ControlCmd::Deny(v.into()),
                (Some("give"), Some(v)) => ControlCmd::Give(v.into()),
                (Some("revoke"), _) => ControlCmd::Revoke,
                (Some("key"), k) => ControlCmd::SetKey(k.map(str::to_string)),
                (None, _) => continue,
                _ => {
                    eprintln!("commands: approve <viewer> | deny <viewer> | give <viewer> | revoke | key [<hex>]");
                    continue;
                }
            };
            if cmd_tx.send(cmd).is_err() {
                break;
            }
        }
    });

    let mut last_peers = String::new();
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            Some(c) = cmd_rx.recv() => sharer.control(c),
            ev = events.recv() => match ev {
                Some(SharerEvent::Engine(EngineEvent::Peers(p))) => {
                    let s = p.iter().map(|p| format!("{}:{}{}", p.viewer_id, p.state,
                        p.remote.as_ref().map(|r| format!("@{r}")).unwrap_or_default())).collect::<Vec<_>>().join(", ");
                    if s != last_peers { println!("viewers: [{s}]"); last_peers = s; }
                }
                Some(SharerEvent::Engine(EngineEvent::ReceivedExchange{viewer_id,data,..})) => println!("received an item from {viewer_id}: {} bytes",data.bytes.len()),
                Some(SharerEvent::Engine(EngineEvent::Source(s))) => println!("source: {s:?}"),
                Some(e) => println!("{e:?}"),
                None => break,
            }
        }
    }
    sharer.shutdown().await;
    Ok(())
}
