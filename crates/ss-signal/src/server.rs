//! HTTP(S) server: viewer page (embedded assets), `/ws` signaling, `/api/time`, `/api/info`.

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Context;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use futures::{SinkExt, StreamExt};
use rust_embed::RustEmbed;
use serde::Deserialize;
use ss_protocol::*;
use tracing::{debug, info, warn};

use crate::hub::{Hub, now_unix_ms};

#[derive(RustEmbed)]
#[folder = "$CARGO_MANIFEST_DIR/../../frontend/dist"]
struct Assets;

#[derive(Debug, Clone, Default)]
pub enum TlsMode {
    #[default]
    None,
    /// Generate a self-signed certificate for the given hostnames/IPs at startup.
    SelfSigned { names: Vec<String> },
    /// Load PEM files (e.g. created with mkcert or issued by a corporate CA).
    Pem { cert: PathBuf, key: PathBuf },
}

#[derive(Debug, Clone)]
pub struct ServeOptions {
    pub bind: SocketAddr,
    pub tls: TlsMode,
}

/// Running server; dropping it does not stop the server, call [`ServerHandle::shutdown`].
pub struct ServerHandle {
    pub local_addr: SocketAddr,
    pub tls: bool,
    handle: axum_server::Handle<SocketAddr>,
    task: tokio::task::JoinHandle<()>,
}

impl ServerHandle {
    /// Whether the listener task has unexpectedly ended (for supervised embedded sessions).
    pub fn is_finished(&self) -> bool { self.task.is_finished() }


    /// Foreground standalone service: do not keep the PID alive after a listener failure.
    pub async fn until_ctrl_c(mut self) -> anyhow::Result<()> {
        tokio::select! {
            result = tokio::signal::ctrl_c() => result?,
            _ = &mut self.task => anyhow::bail!("signaling listener stopped"),
        }
        self.shutdown().await;
        Ok(())
    }

    pub async fn shutdown(self) {
        self.handle.graceful_shutdown(Some(Duration::from_millis(500)));
        let _ = self.task.await;
    }
}

pub fn router(hub: Hub) -> Router {
    Router::new()
        .route("/ws", get(ws_handler))
        .route("/api/time", get(api_time))
        .route("/api/info", get(api_info))
        .fallback(static_handler)
        .with_state(hub)
}

/// Binds synchronously (so "port in use" errors surface immediately) and serves in a task.
pub async fn serve(hub: Hub, opts: ServeOptions) -> anyhow::Result<ServerHandle> {
    let listener = std::net::TcpListener::bind(opts.bind)
        .with_context(|| format!("binding HTTP listener on {}", opts.bind))?;
    listener.set_nonblocking(true)?;
    let local_addr = listener.local_addr()?;
    let handle = axum_server::Handle::new();
    let app = router(hub).into_make_service_with_connect_info::<SocketAddr>();

    let (task, tls) = match opts.tls {
        TlsMode::None => {
            let server = axum_server::from_tcp(listener)?.handle(handle.clone());
            (
                tokio::spawn(async move {
                    if let Err(e) = server.serve(app).await {
                        warn!("http server stopped: {e}");
                    }
                }),
                false,
            )
        }
        tls => {
            let _ = rustls::crypto::ring::default_provider().install_default();
            let config = match tls {
                TlsMode::Pem { cert, key } => axum_server::tls_rustls::RustlsConfig::from_pem_file(&cert, &key)
                    .await
                    .with_context(|| format!("loading TLS cert {} / key {}", cert.display(), key.display()))?,
                TlsMode::SelfSigned { names } => {
                    let ck = rcgen::generate_simple_self_signed(names).context("generating self-signed cert")?;
                    axum_server::tls_rustls::RustlsConfig::from_pem(
                        ck.cert.pem().into_bytes(),
                        ck.signing_key.serialize_pem().into_bytes(),
                    )
                    .await?
                }
                TlsMode::None => unreachable!(),
            };
            let server = axum_server::from_tcp_rustls(listener, config)?.handle(handle.clone());
            (
                tokio::spawn(async move {
                    if let Err(e) = server.serve(app).await {
                        warn!("https server stopped: {e}");
                    }
                }),
                true,
            )
        }
    };
    info!("{} server listening on {local_addr}", if tls { "HTTPS" } else { "HTTP" });
    Ok(ServerHandle { local_addr, tls, handle, task })
}

/// Names (hostname + all non-loopback IPv4 addresses) for a self-signed certificate.
pub fn default_cert_names() -> Vec<String> {
    let mut names = vec!["localhost".to_string(), "127.0.0.1".to_string()];
    if let Ok(h) = std::env::var("COMPUTERNAME") {
        names.push(h.to_lowercase());
    }
    if let Ok(ifs) = if_addrs::get_if_addrs() {
        for i in ifs {
            if let IpAddr::V4(v4) = i.ip()
                && !v4.is_loopback() {
                    names.push(v4.to_string());
                }
        }
    }
    names.sort();
    names.dedup();
    names
}

// ------------------------------------------------------------------------------------- handlers

async fn api_time() -> impl IntoResponse {
    no_store(Json(serde_json::json!({ "serverTime": now_unix_ms() })))
}

async fn api_info(State(hub): State<Hub>) -> impl IntoResponse {
    no_store(Json(hub.info()))
}

fn no_store(r: impl IntoResponse) -> Response {
    let mut r = r.into_response();
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

async fn static_handler(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    let file = Assets::get(path).or_else(|| {
        // SPA-style fallback for extension-less paths.
        if path.contains('.') { None } else { Assets::get("index.html") }
    });
    match file {
        Some(f) => {
            let mime = mime_guess::from_path(path).first_or(mime_guess::mime::TEXT_HTML);
            let cache = if path.starts_with("assets/") { "public, max-age=31536000, immutable" } else { "no-cache" };
            (
                [(header::CONTENT_TYPE, mime.as_ref().to_string()), (header::CACHE_CONTROL, cache.to_string())],
                f.data.into_owned(),
            )
                .into_response()
        }
        None => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct WsQuery {
    role: Option<String>,
    token: Option<String>,
}

fn publisher_credential(headers: &HeaderMap, legacy: Option<String>) -> Option<String> {
    // Browsers and older standalone/Windows clients still use the query. If a
    // header was supplied, don't silently fall back to a different credential.
    match headers.get(header::AUTHORIZATION) {
        Some(value) => value.to_str().ok()?.strip_prefix("Bearer ").map(str::to_owned),
        None => legacy,
    }
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    Query(q): Query<WsQuery>,
    State(hub): State<Hub>,
    headers: HeaderMap,
) -> Response {
    let publisher = q.role.as_deref() == Some("publisher");
    let token = publisher_credential(&headers, q.token);
    ws.on_upgrade(move |socket| async move {
        if publisher {
            publisher_socket(socket, hub, token).await
        } else {
            viewer_socket(socket, hub).await
        }
    })
}

async fn viewer_socket(socket: WebSocket, hub: Hub) {
    let (mut sink, mut stream) = socket.split();
    let mut conn = match hub.connect_viewer() {
        Ok(c) => c,
        Err(err) => {
            let _ = sink.send(Message::Text(serde_json::to_string(&err).unwrap().into())).await;
            let _ = sink.close().await;
            return;
        }
    };
    let id = conn.id.clone();

    let send_task = tokio::spawn(async move {
        while let Some(msg) = conn.rx.recv().await {
            let txt = serde_json::to_string(&msg).unwrap();
            if sink.send(Message::Text(txt.into())).await.is_err() {
                break;
            }
        }
    });

    while let Some(Ok(msg)) = stream.next().await {
        match msg {
            Message::Text(t) => match serde_json::from_str::<ViewerToServer>(&t) {
                Ok(m) => hub.viewer_message(&id, m),
                Err(e) => debug!(viewer = %id, "bad viewer message: {e}"),
            },
            Message::Close(_) => break,
            _ => {}
        }
    }
    hub.disconnect_viewer(&id);
    send_task.abort();
}

async fn publisher_socket(socket: WebSocket, hub: Hub, token: Option<String>) {
    let (mut sink, mut stream) = socket.split();
    let mut conn = match hub.connect_publisher(token.as_deref(), true) {
        Ok(c) => c,
        Err(err) => {
            let _ = sink.send(Message::Text(serde_json::to_string(&err).unwrap().into())).await;
            let _ = sink.close().await;
            return;
        }
    };
    let pub_id = conn.id;
    let send_task = tokio::spawn(async move {
        while let Some(msg) = conn.rx.recv().await {
            let txt = serde_json::to_string(&msg).unwrap();
            if sink.send(Message::Text(txt.into())).await.is_err() {
                break;
            }
        }
    });
    while let Some(Ok(msg)) = stream.next().await {
        match msg {
            Message::Text(t) => match serde_json::from_str::<PublisherToServer>(&t) {
                Ok(m) => hub.publisher_message(pub_id, m),
                Err(e) => debug!("bad publisher message: {e}"),
            },
            Message::Close(_) => break,
            _ => {}
        }
    }
    hub.disconnect_publisher(pub_id);
    send_task.abort();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_bearer_and_legacy_publishers_have_unambiguous_credentials() {
        let mut headers = HeaderMap::new();
        assert_eq!(publisher_credential(&headers, Some("legacy".into())).as_deref(), Some("legacy"));
        headers.insert(header::AUTHORIZATION, HeaderValue::from_static("Bearer native"));
        assert_eq!(publisher_credential(&headers, None).as_deref(), Some("native"));
        headers.insert(header::AUTHORIZATION, HeaderValue::from_static("Basic other"));
        assert_eq!(publisher_credential(&headers, Some("legacy".into())), None);
    }
}
