//! Sharer configuration (persisted as TOML by the GUI; overridable from the CLI).

use std::net::IpAddr;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use ss_protocol::{DEFAULT_MAX_VIEWERS, DEFAULT_PORT, IceServer};

use crate::video::EncoderKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SignalingMode {
    /// Built-in signaling server + viewer page (LAN, zero deployment).
    #[default]
    Embedded,
    /// Connect to an external `screen-share-signal` server.
    External,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum HttpsMode {
    #[default]
    Off,
    /// Self-signed certificate generated at startup (browser warning once per viewer).
    SelfSigned,
    /// Use `tls_cert` / `tls_key` PEM files (mkcert or corporate CA).
    Pem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum AudioMode {
    Off,
    /// Window shares: audio of the window's process tree; monitor shares: system audio.
    #[default]
    Auto,
    /// Always the whole system mix (excluding this app).
    System,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// TCP port of the embedded HTTP/WS server and UDP port for WebRTC media.
    pub port: u16,
    /// Explicit host IPs for ICE candidates / links. Empty = auto-detect.
    pub host_ips: Vec<IpAddr>,
    /// Extra advertised IPs (1:1 NAT / port forwarding) — public deployment provision.
    pub nat_ips: Vec<IpAddr>,
    pub signaling: SignalingMode,
    /// e.g. `ws://signal.example.com:7800/ws` or `wss://…/ws` (external mode).
    pub signaling_url: String,
    pub publisher_token: Option<String>,
    /// Public viewer URL to show/copy in external mode (defaults to the signaling URL's origin).
    pub viewer_url: Option<String>,
    pub https: HttpsMode,
    pub tls_cert: Option<PathBuf>,
    pub tls_key: Option<PathBuf>,
    pub max_viewers: usize,
    /// ICE servers handed to viewers (STUN/TURN for future public deployment).
    pub ice_servers: Vec<IceServer>,

    pub fps: u32,
    pub max_width: u32,
    pub max_height: u32,
    pub bitrate_kbps: u32,
    pub encoder: EncoderKind,
    pub cursor: bool,
    pub audio: AudioMode,
    pub audio_bitrate_kbps: u32,
    /// RTP playout-delay min/max in ms; `None` disables the extension.
    pub playout_delay_ms: Option<(u16, u16)>,
    /// Debug: fraction of outgoing RTP packets to drop (loss-recovery testing).
    pub sim_loss: f32,
    /// Testing: accept remote-control requests and log input instead of injecting it.
    #[serde(skip)]
    pub control_dry_run: bool,
    /// Testing (headless CLI): approve every remote-control request automatically.
    #[serde(skip)]
    pub control_auto_approve: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            host_ips: vec![],
            nat_ips: vec![],
            signaling: SignalingMode::Embedded,
            signaling_url: String::new(),
            publisher_token: None,
            viewer_url: None,
            https: HttpsMode::Off,
            tls_cert: None,
            tls_key: None,
            max_viewers: DEFAULT_MAX_VIEWERS,
            ice_servers: vec![],
            fps: 60,
            max_width: 1920,
            max_height: 1080,
            bitrate_kbps: 10_000,
            encoder: EncoderKind::Auto,
            cursor: true,
            audio: AudioMode::Auto,
            audio_bitrate_kbps: 128,
            playout_delay_ms: Some((0, 0)),
            sim_loss: 0.0,
            control_dry_run: false,
            control_auto_approve: false,
        }
    }
}

impl Config {
    /// `screen-share.config.json` in the directory of the running executable (portable layout:
    /// nothing is written to the user profile).
    pub fn default_path() -> PathBuf {
        let dir = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("."));
        dir.join("screen-share.config.json")
    }

    pub fn load_or_default(path: &std::path::Path) -> Self {
        std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    pub fn save(&self, path: &std::path::Path) -> anyhow::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, serde_json::to_string_pretty(self)?)?;
        Ok(())
    }
}
