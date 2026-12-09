//! Standalone signaling server + viewer host. The sharer connects to it with
//! `--signal-url ws(s)://host:port/ws` and the optional publisher token.

use std::io::Write;
use std::net::SocketAddr;
use std::path::PathBuf;

use clap::Parser;
use ss_protocol::IceServer;
use ss_signal::{Hub, HubConfig, ServeOptions, TlsMode};

#[derive(Parser, Debug)]
#[command(version, about = "screen-share external signaling server")]
struct Args {
    /// Listen address.
    #[arg(long, default_value = "0.0.0.0:7800")]
    listen: SocketAddr,
    /// Emit a single address on stdout once this process binds its listener (for the LAN launcher).
    #[arg(long, hide = true)]
    announce_ready: bool,
    /// Publisher credential. Managed native clients send an Authorization header.
    #[arg(long, env = "SS_PUBLISHER_TOKEN", hide_env_values = true)]
    publisher_token: Option<String>,
    /// Maximum concurrent viewers.
    #[arg(long, default_value_t = ss_protocol::DEFAULT_MAX_VIEWERS)]
    max_viewers: usize,
    /// Serve HTTPS with a self-signed certificate.
    #[arg(long)]
    self_signed: bool,
    /// TLS certificate (PEM). Requires --tls-key.
    #[arg(long, requires = "tls_key")]
    tls_cert: Option<PathBuf>,
    /// TLS private key (PEM).
    #[arg(long, requires = "tls_cert")]
    tls_key: Option<PathBuf>,
    /// ICE server URL handed to viewers (repeatable), e.g. `stun:stun.example.com:3478`
    /// or `turn:turn.example.com:3478?transport=udp`.
    #[arg(long = "ice-server")]
    ice_servers: Vec<String>,
    /// Username/credential for all `turn:` ICE servers.
    #[arg(long)]
    turn_username: Option<String>,
    #[arg(long)]
    turn_credential: Option<String>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let args = Args::parse();
    let ice_servers = args
        .ice_servers
        .iter()
        .map(|u| IceServer {
            urls: vec![u.clone()],
            username: u.starts_with("turn").then(|| args.turn_username.clone()).flatten(),
            credential: u.starts_with("turn").then(|| args.turn_credential.clone()).flatten(),
        })
        .collect();
    let hub = Hub::new(HubConfig {
        max_viewers: args.max_viewers,
        publisher_token: args.publisher_token.clone(),
        ice_servers,
    });
    let tls = match (args.tls_cert, args.tls_key, args.self_signed) {
        (Some(cert), Some(key), _) => TlsMode::Pem { cert, key },
        (_, _, true) => TlsMode::SelfSigned { names: ss_signal::default_cert_names() },
        _ => TlsMode::None,
    };
    let server = ss_signal::serve(hub, ServeOptions { bind: args.listen, tls }).await?;
    let scheme = if server.tls { "https" } else { "http" };
    tracing::info!("viewer page: {scheme}://<this-host>:{}/", server.local_addr.port());
    if args.announce_ready {
        println!("SS_READY_V1 {}", server.local_addr);
        std::io::stdout().flush()?;
    }
    server.until_ctrl_c().await
}
