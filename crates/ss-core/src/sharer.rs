//! GUI-agnostic controller: owns the embedded server, the signaling link, the RTC engine and the
//! capture pipelines. The GUI (or the headless CLI) drives it and listens to [`SharerEvent`]s.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use anyhow::{Context, Result, bail};
use ss_signal::{Hub, HubConfig, ServeOptions, ServerHandle, TlsMode};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::JoinHandle;
use tracing::info;

use crate::audio::{AudioCapture, AudioSource};
use crate::capture::{CaptureTarget, D3D};
use crate::clock::TimerResolutionGuard;
use crate::config::{AudioMode, Config, HttpsMode, SignalingMode};
use crate::media::MediaMsg;
use crate::rtc::engine::{self, ControlCmd, EngineCmd, EngineConfig, EngineEvent, PeerInfo};
use crate::rtc::link::{self, LinkMode, LinkStatus};
use crate::video::pipeline::{VideoConfig, VideoPipeline};

#[derive(Debug, Clone)]
pub enum SharerEvent {
    Engine(EngineEvent),
    Link(LinkStatus),
}

pub struct Sharer {
    cfg: Config,
    d3d: D3D,
    engine_tx: UnboundedSender<EngineCmd>,
    media_tx: UnboundedSender<MediaMsg>,
    server: Option<ServerHandle>,
    engine_task: JoinHandle<()>,
    link_task: JoinHandle<()>,
    forward_tasks: Vec<JoinHandle<()>>,
    video: Option<VideoPipeline>,
    audio: Option<AudioCapture>,
    sharing: Option<CaptureTarget>,
    host_ips: Vec<IpAddr>,
    _timer: TimerResolutionGuard,
}

impl Sharer {
    /// Starts networking (server/link/engine). Must be called inside a tokio runtime.
    pub async fn start(cfg: Config) -> Result<(Self, UnboundedReceiver<SharerEvent>)> {
        let timer = TimerResolutionGuard::new();
        let d3d = D3D::new().context("creating D3D11 device")?;
        if !crate::capture::wgc::is_supported() {
            bail!("Windows.Graphics.Capture is not supported on this system (Windows 10 1903+ required)");
        }

        let host_ips = crate::net::select_ips(&cfg.host_ips);
        if host_ips.is_empty() {
            bail!("no usable LAN IPv4 address found; set host_ips explicitly");
        }

        let (events_tx, events_rx) = unbounded_channel::<SharerEvent>();
        let (engine_tx, engine_rx) = unbounded_channel::<EngineCmd>();
        let (media_tx, media_rx) = unbounded_channel::<MediaMsg>();
        let (signal_tx, signal_rx) = unbounded_channel();
        let (eng_ev_tx, mut eng_ev_rx) = unbounded_channel::<EngineEvent>();
        let (link_tx, mut link_rx) = unbounded_channel::<LinkStatus>();

        let (server, mode) = match cfg.signaling {
            SignalingMode::Embedded => {
                let hub = Hub::new(HubConfig {
                    max_viewers: cfg.max_viewers,
                    publisher_token: None,
                    ice_servers: cfg.ice_servers.clone(),
                });
                let tls = match cfg.https {
                    HttpsMode::Off => TlsMode::None,
                    HttpsMode::SelfSigned => TlsMode::SelfSigned { names: ss_signal::default_cert_names() },
                    HttpsMode::Pem => TlsMode::Pem {
                        cert: cfg.tls_cert.clone().context("https=pem requires tls_cert")?,
                        key: cfg.tls_key.clone().context("https=pem requires tls_key")?,
                    },
                };
                let bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), cfg.port);
                let server = ss_signal::serve(hub.clone(), ServeOptions { bind, tls }).await?;
                (Some(server), LinkMode::Embedded(hub))
            }
            SignalingMode::External => {
                if cfg.signaling_url.trim().is_empty() {
                    bail!("external signaling selected but no signaling URL configured");
                }
                (None, LinkMode::External { url: cfg.signaling_url.trim().to_string(), token: cfg.publisher_token.clone() })
            }
        };

        let (engine, _bound) = engine::bind(
            EngineConfig {
                port: cfg.port,
                host_ips: host_ips.clone(),
                nat_ips: cfg.nat_ips.clone(),
                playout_delay_ms: cfg.playout_delay_ms,
                sim_loss: cfg.sim_loss,
                control_dry_run: cfg.control_dry_run,
                control_auto_approve: cfg.control_auto_approve,
            },
            signal_tx,
            eng_ev_tx,
        )
        .await?;
        let engine_task = tokio::spawn(engine.run(engine_rx, media_rx));
        let link_task = link::spawn(mode, engine_tx.clone(), signal_rx, link_tx);

        let ev1 = events_tx.clone();
        let f1 = tokio::spawn(async move {
            while let Some(e) = eng_ev_rx.recv().await {
                let _ = ev1.send(SharerEvent::Engine(e));
            }
        });
        let f2 = tokio::spawn(async move {
            while let Some(e) = link_rx.recv().await {
                let _ = events_tx.send(SharerEvent::Link(e));
            }
        });

        Ok((
            Self {
                cfg,
                d3d,
                engine_tx,
                media_tx,
                server,
                engine_task,
                link_task,
                forward_tasks: vec![f1, f2],
                video: None,
                audio: None,
                sharing: None,
                host_ips,
                _timer: timer,
            },
            events_rx,
        ))
    }

    pub fn config(&self) -> &Config {
        &self.cfg
    }

    pub fn adapter_name(&self) -> &str {
        &self.d3d.adapter_name
    }

    pub fn host_ips(&self) -> &[IpAddr] {
        &self.host_ips
    }

    /// Links viewers can open.
    pub fn viewer_urls(&self) -> Vec<String> {
        match (&self.server, self.cfg.signaling) {
            (Some(s), SignalingMode::Embedded) => {
                let scheme = if s.tls { "https" } else { "http" };
                self.host_ips.iter().map(|ip| format!("{scheme}://{ip}:{}/", s.local_addr.port())).collect()
            }
            _ => {
                if let Some(u) = &self.cfg.viewer_url {
                    return vec![u.clone()];
                }
                // ws(s)://host[:port]/ws → http(s)://host[:port]/
                let u = self.cfg.signaling_url.trim();
                let (scheme, rest) = if let Some(r) = u.strip_prefix("wss://") {
                    ("https", r)
                } else if let Some(r) = u.strip_prefix("ws://") {
                    ("http", r)
                } else {
                    return vec![];
                };
                let host = rest.split('/').next().unwrap_or(rest);
                vec![format!("{scheme}://{host}/")]
            }
        }
    }

    pub fn is_sharing(&self) -> Option<&CaptureTarget> {
        self.sharing.as_ref()
    }

    /// Starts sharing `target`. If something is already shared, the source is switched in place
    /// (viewers keep their connections when the audio setup stays the same).
    pub fn start_share(&mut self, target: CaptureTarget) -> Result<()> {
        if let Some(v) = self.video.take() {
            v.stop();
        }
        if let Some(a) = self.audio.take() {
            a.stop();
        }
        let title = crate::capture::targets::target_title(&target);
        let video = VideoPipeline::start(
            self.d3d.clone(),
            VideoConfig {
                target: target.clone(),
                max_width: self.cfg.max_width,
                max_height: self.cfg.max_height,
                fps: self.cfg.fps,
                bitrate_bps: self.cfg.bitrate_kbps * 1000,
                encoder: self.cfg.encoder,
                cursor: self.cfg.cursor,
            },
            self.media_tx.clone(),
        );
        let audio_source = match (self.cfg.audio, crate::capture::targets::target_pid(&target)) {
            (AudioMode::Off, _) => None,
            (AudioMode::Auto, Some(pid)) => Some(AudioSource::ProcessTree(pid)),
            (AudioMode::Auto, None) | (AudioMode::System, _) => Some(AudioSource::SystemExceptSelf),
        };
        let audio = audio_source.map(|s| AudioCapture::start(s, self.cfg.audio_bitrate_kbps * 1000, self.media_tx.clone()));
        let _ = self.engine_tx.send(EngineCmd::StartShare {
            title: title.clone(),
            has_audio: audio.is_some(),
            video: video.control(),
            control_monitor: match target {
                CaptureTarget::Monitor { hmonitor } => Some(hmonitor),
                CaptureTarget::Window { .. } => None,
            },
        });
        self.video = Some(video);
        self.audio = audio;
        self.sharing = Some(target);
        info!("sharing \"{title}\"");
        Ok(())
    }

    /// Remote-control decision of the sharer (approve/deny a request, give or take back control).
    pub fn control(&self, cmd: ControlCmd) {
        let _ = self.engine_tx.send(EngineCmd::Control(cmd));
    }

    pub fn stop_share(&mut self) {
        if let Some(v) = self.video.take() {
            v.stop();
        }
        if let Some(a) = self.audio.take() {
            a.stop();
        }
        if self.sharing.take().is_some() {
            let _ = self.engine_tx.send(EngineCmd::StopShare);
        }
    }

    pub async fn shutdown(mut self) {
        self.stop_share();
        let _ = self.engine_tx.send(EngineCmd::Shutdown);
        let _ = (&mut self.engine_task).await;
        self.link_task.abort();
        for t in &self.forward_tasks {
            t.abort();
        }
        if let Some(s) = self.server.take() {
            s.shutdown().await;
        }
    }
}

/// Convenience used by the GUI to summarise peers.
pub fn connected_count(peers: &[PeerInfo]) -> usize {
    peers.iter().filter(|p| p.state == "connected").count()
}
