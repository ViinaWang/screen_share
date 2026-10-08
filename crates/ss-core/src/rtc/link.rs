//! Connection between the RTC engine and the signaling hub: in-process (embedded LAN mode) or a
//! WebSocket to an external `screen-share-signal` server (reconnects with backoff).

use std::time::Duration;

use futures::{SinkExt, StreamExt};
use ss_protocol::{PublisherToServer, ServerToPublisher};
use ss_signal::Hub;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;
use tracing::{info, warn};

use super::engine::EngineCmd;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkStatus {
    Connecting,
    Connected,
    Disconnected(String),
}

pub enum LinkMode {
    Embedded(Hub),
    External { url: String, token: Option<String> },
}

pub fn spawn(
    mode: LinkMode,
    engine: UnboundedSender<EngineCmd>,
    mut out: UnboundedReceiver<PublisherToServer>,
    status: UnboundedSender<LinkStatus>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        match mode {
            LinkMode::Embedded(hub) => {
                let mut conn = match hub.connect_publisher(None, false) {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = status.send(LinkStatus::Disconnected(format!("{e:?}")));
                        return;
                    }
                };
                let _ = status.send(LinkStatus::Connected);
                loop {
                    tokio::select! {
                        m = conn.rx.recv() => match m {
                            Some(m) => { let _ = engine.send(EngineCmd::Signal(m)); }
                            None => break,
                        },
                        m = out.recv() => match m {
                            Some(m) => hub.publisher_message(conn.id, m),
                            None => break,
                        },
                    }
                }
                hub.disconnect_publisher(conn.id);
            }
            LinkMode::External { url, token } => external(url, token, engine, out, status).await,
        }
    })
}

fn publisher_url(url: &str, token: Option<&str>) -> String {
    let sep = if url.contains('?') { '&' } else { '?' };
    let mut u = format!("{url}{sep}role=publisher");
    if let Some(t) = token {
        u.push_str("&token=");
        for b in t.bytes() {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                u.push(b as char);
            } else {
                u.push_str(&format!("%{b:02X}"));
            }
        }
    }
    u
}

async fn external(
    url: String,
    token: Option<String>,
    engine: UnboundedSender<EngineCmd>,
    mut out: UnboundedReceiver<PublisherToServer>,
    status: UnboundedSender<LinkStatus>,
) {
    let full = publisher_url(&url, token.as_deref());
    let mut backoff = Duration::from_millis(500);
    loop {
        let _ = status.send(LinkStatus::Connecting);
        match tokio_tungstenite::connect_async(full.as_str()).await {
            Ok((ws, _)) => {
                info!("connected to signaling server {url}");
                backoff = Duration::from_millis(500);
                let _ = status.send(LinkStatus::Connected);
                let (mut sink, mut stream) = ws.split();
                let mut ping = tokio::time::interval(Duration::from_secs(15));
                let reason = loop {
                    tokio::select! {
                        m = stream.next() => match m {
                            Some(Ok(Message::Text(t))) => match serde_json::from_str::<ServerToPublisher>(&t) {
                                Ok(m) => {
                                    if let ServerToPublisher::Error { message, .. } = &m {
                                        let _ = status.send(LinkStatus::Disconnected(message.clone()));
                                    }
                                    let _ = engine.send(EngineCmd::Signal(m));
                                }
                                Err(e) => warn!("bad server message: {e}"),
                            },
                            Some(Ok(Message::Close(_))) | None => break "connection closed".to_string(),
                            Some(Err(e)) => break e.to_string(),
                            _ => {}
                        },
                        m = out.recv() => match m {
                            Some(m) => {
                                let txt = serde_json::to_string(&m).unwrap();
                                if let Err(e) = sink.send(Message::Text(txt.into())).await {
                                    break e.to_string();
                                }
                            }
                            None => return,
                        },
                        _ = ping.tick() => {
                            let txt = serde_json::to_string(&PublisherToServer::Ping).unwrap();
                            if let Err(e) = sink.send(Message::Text(txt.into())).await {
                                break e.to_string();
                            }
                        }
                    }
                };
                warn!("signaling connection lost: {reason}");
                let _ = engine.send(EngineCmd::SignalLost);
                let _ = status.send(LinkStatus::Disconnected(reason));
            }
            Err(e) => {
                warn!("cannot reach signaling server {url}: {e}");
                let _ = status.send(LinkStatus::Disconnected(e.to_string()));
            }
        }
        // Drop messages produced while offline; the server re-announces viewers on reconnect.
        while out.try_recv().is_ok() {}
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(Duration::from_secs(10));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn url() {
        assert_eq!(super::publisher_url("ws://h:1/ws", None), "ws://h:1/ws?role=publisher");
        assert_eq!(super::publisher_url("wss://h/ws?x=1", Some("a b")), "wss://h/ws?x=1&role=publisher&token=a%20b");
    }
}
