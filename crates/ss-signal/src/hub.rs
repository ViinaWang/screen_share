//! Signaling hub: relays messages between exactly one publisher (the sharer) and up to
//! `max_viewers` viewers. Transport-agnostic: WebSocket handlers and the in-process
//! embedded publisher both talk to it through unbounded channels.

use std::collections::BTreeMap;
use std::sync::Arc;

use parking_lot::Mutex;
use ss_protocol::*;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tracing::{debug, info, warn};

#[derive(Debug, Clone)]
pub struct HubConfig {
    pub max_viewers: usize,
    /// Required token for publishers connecting over WebSocket (`None` = no auth).
    pub publisher_token: Option<String>,
    /// ICE servers forwarded to viewers (STUN/TURN for future public deployments).
    pub ice_servers: Vec<IceServer>,
}

impl Default for HubConfig {
    fn default() -> Self {
        Self { max_viewers: DEFAULT_MAX_VIEWERS, publisher_token: None, ice_servers: vec![] }
    }
}

struct PublisherSlot {
    id: u64,
    tx: UnboundedSender<ServerToPublisher>,
}

struct State {
    viewers: BTreeMap<ViewerId, UnboundedSender<ServerToViewer>>,
    publisher: Option<PublisherSlot>,
    share: ShareState,
    next_id: u64,
}

#[derive(Clone)]
pub struct Hub {
    cfg: Arc<HubConfig>,
    state: Arc<Mutex<State>>,
}

pub struct ViewerConn {
    pub id: ViewerId,
    pub rx: UnboundedReceiver<ServerToViewer>,
}

pub struct PublisherConn {
    pub id: u64,
    pub rx: UnboundedReceiver<ServerToPublisher>,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HubInfo {
    pub protocol: u32,
    pub share: ShareState,
    pub viewers: usize,
    pub max_viewers: usize,
    pub publisher_connected: bool,
}

pub fn now_unix_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

impl Hub {
    pub fn new(cfg: HubConfig) -> Self {
        Self {
            cfg: Arc::new(cfg),
            state: Arc::new(Mutex::new(State {
                viewers: BTreeMap::new(),
                publisher: None,
                share: ShareState::offline(),
                next_id: 1,
            })),
        }
    }

    pub fn config(&self) -> &HubConfig {
        &self.cfg
    }

    pub fn info(&self) -> HubInfo {
        let st = self.state.lock();
        HubInfo {
            protocol: PROTOCOL_VERSION,
            share: st.share.clone(),
            viewers: st.viewers.len(),
            max_viewers: self.cfg.max_viewers,
            publisher_connected: st.publisher.is_some(),
        }
    }

    // ----------------------------------------------------------------------------- viewers

    /// Registers a viewer. On success the first message in `rx` is `welcome`.
    pub fn connect_viewer(&self) -> Result<ViewerConn, ServerToViewer> {
        let mut st = self.state.lock();
        if st.viewers.len() >= self.cfg.max_viewers {
            return Err(ServerToViewer::Error {
                code: ErrorCode::RoomFull,
                message: format!("The maximum of {} viewers is reached.", self.cfg.max_viewers),
            });
        }
        let id = format!("v{}", st.next_id);
        st.next_id += 1;
        let (tx, rx) = unbounded_channel();
        let _ = tx.send(ServerToViewer::Welcome {
            viewer_id: id.clone(),
            protocol: PROTOCOL_VERSION,
            ice_servers: self.cfg.ice_servers.clone(),
            share: st.share.clone(),
        });
        st.viewers.insert(id.clone(), tx);
        info!(viewer = %id, total = st.viewers.len(), "viewer connected");
        Ok(ViewerConn { id, rx })
    }

    pub fn viewer_message(&self, id: &ViewerId, msg: ViewerToServer) {
        let st = self.state.lock();
        let to_pub = match msg {
            ViewerToServer::Answer { sdp } => ServerToPublisher::Answer { viewer_id: id.clone(), sdp },
            ViewerToServer::Candidate { candidate } => {
                ServerToPublisher::Candidate { viewer_id: id.clone(), candidate }
            }
            ViewerToServer::RequestOffer => ServerToPublisher::ViewerWantsOffer { viewer_id: id.clone() },
            ViewerToServer::Ping { t } => {
                if let Some(tx) = st.viewers.get(id) {
                    let _ = tx.send(ServerToViewer::Pong { t, server_time: now_unix_ms() });
                }
                return;
            }
        };
        match &st.publisher {
            Some(p) => {
                let _ = p.tx.send(to_pub);
            }
            None => debug!(viewer = %id, "no publisher; dropping viewer message"),
        }
    }

    pub fn disconnect_viewer(&self, id: &ViewerId) {
        let mut st = self.state.lock();
        if st.viewers.remove(id).is_some() {
            info!(viewer = %id, total = st.viewers.len(), "viewer disconnected");
            if let Some(p) = &st.publisher {
                let _ = p.tx.send(ServerToPublisher::ViewerLeft { viewer_id: id.clone() });
            }
        }
    }

    // ----------------------------------------------------------------------------- publisher

    /// Registers the publisher. `token` is checked only when `check_token` is set (remote publishers).
    pub fn connect_publisher(
        &self,
        token: Option<&str>,
        check_token: bool,
    ) -> Result<PublisherConn, ServerToPublisher> {
        if check_token
            && let Some(expected) = &self.cfg.publisher_token
                && token != Some(expected.as_str()) {
                    return Err(ServerToPublisher::Error {
                        code: ErrorCode::Unauthorized,
                        message: "invalid publisher token".into(),
                    });
                }
        let mut st = self.state.lock();
        if st.publisher.is_some() {
            return Err(ServerToPublisher::Error {
                code: ErrorCode::PublisherExists,
                message: "another sharer is already connected".into(),
            });
        }
        let id = st.next_id;
        st.next_id += 1;
        let (tx, rx) = unbounded_channel();
        let _ = tx.send(ServerToPublisher::Welcome {
            protocol: PROTOCOL_VERSION,
            max_viewers: self.cfg.max_viewers,
            publisher_authenticated: check_token && self.cfg.publisher_token.as_deref().is_some_and(|t| !t.is_empty()),
            ice_servers: self.cfg.ice_servers.clone(),
        });
        // Existing viewers are announced so the publisher can offer to them.
        for vid in st.viewers.keys() {
            let _ = tx.send(ServerToPublisher::ViewerWantsOffer { viewer_id: vid.clone() });
        }
        st.publisher = Some(PublisherSlot { id, tx });
        st.share = ShareState::idle();
        Self::broadcast_share(&st);
        info!("publisher connected");
        Ok(PublisherConn { id, rx })
    }

    pub fn publisher_message(&self, pub_id: u64, msg: PublisherToServer) {
        let mut st = self.state.lock();
        if st.publisher.as_ref().map(|p| p.id) != Some(pub_id) {
            warn!("message from stale publisher ignored");
            return;
        }
        match msg {
            PublisherToServer::ShareState { share } => {
                st.share = share;
                Self::broadcast_share(&st);
            }
            PublisherToServer::Offer { viewer_id, sdp } => {
                if let Some(tx) = st.viewers.get(&viewer_id) {
                    let _ = tx.send(ServerToViewer::Offer { sdp });
                }
            }
            PublisherToServer::ViewerError { viewer_id, code, message } => {
                if let Some(tx) = st.viewers.get(&viewer_id) {
                    let _ = tx.send(ServerToViewer::Error { code, message });
                }
            }
            PublisherToServer::Ping => {
                if let Some(p) = &st.publisher {
                    let _ = p.tx.send(ServerToPublisher::Pong);
                }
            }
        }
    }

    pub fn disconnect_publisher(&self, pub_id: u64) {
        let mut st = self.state.lock();
        if st.publisher.as_ref().map(|p| p.id) == Some(pub_id) {
            st.publisher = None;
            st.share = ShareState::offline();
            Self::broadcast_share(&st);
            info!("publisher disconnected");
        }
    }

    fn broadcast_share(st: &State) {
        for tx in st.viewers.values() {
            let _ = tx.send(ServerToViewer::ShareState { share: st.share.clone() });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drain<T>(rx: &mut UnboundedReceiver<T>) -> Vec<T> {
        let mut v = vec![];
        while let Ok(m) = rx.try_recv() {
            v.push(m);
        }
        v
    }

    #[test]
    fn open_and_embedded_publishers_never_advertise_authentication() {
        for (configured, check_token) in [(None, true), (Some(""), true), (Some("required"), false)] {
            let hub = Hub::new(HubConfig {
                publisher_token: configured.map(str::to_owned), ..Default::default()
            });
            let mut p = hub.connect_publisher(configured, check_token).unwrap();
            assert!(matches!(drain(&mut p.rx)[0], ServerToPublisher::Welcome { publisher_authenticated: false, .. }));
        }
    }

    #[test]
    fn relay_and_limits() {
        let hub = Hub::new(HubConfig { max_viewers: 2, publisher_token: Some("t".into()), ..Default::default() });

        let mut v1 = hub.connect_viewer().unwrap();
        assert!(matches!(drain(&mut v1.rx)[0], ServerToViewer::Welcome { .. }));

        // Wrong token rejected, second publisher rejected.
        assert!(hub.connect_publisher(Some("x"), true).is_err());
        let mut p = hub.connect_publisher(Some("t"), true).unwrap();
        assert!(hub.connect_publisher(None, false).is_err());

        let msgs = drain(&mut p.rx);
        assert!(matches!(msgs[0], ServerToPublisher::Welcome { publisher_authenticated: true, .. }));
        assert_eq!(msgs[1], ServerToPublisher::ViewerWantsOffer { viewer_id: v1.id.clone() });
        // Viewer was told the share is now idle.
        assert!(matches!(drain(&mut v1.rx)[0], ServerToViewer::ShareState { .. }));

        hub.publisher_message(p.id, PublisherToServer::Offer { viewer_id: v1.id.clone(), sdp: "o".into() });
        assert_eq!(drain(&mut v1.rx), vec![ServerToViewer::Offer { sdp: "o".into() }]);

        hub.viewer_message(&v1.id, ViewerToServer::Answer { sdp: "a".into() });
        assert_eq!(drain(&mut p.rx), vec![ServerToPublisher::Answer { viewer_id: v1.id.clone(), sdp: "a".into() }]);

        let _v2 = hub.connect_viewer().unwrap();
        assert!(matches!(hub.connect_viewer(), Err(ServerToViewer::Error { code: ErrorCode::RoomFull, .. })));

        hub.disconnect_viewer(&v1.id);
        assert_eq!(drain(&mut p.rx), vec![ServerToPublisher::ViewerLeft { viewer_id: v1.id.clone() }]);
        assert!(hub.connect_viewer().is_ok());

        hub.disconnect_publisher(p.id);
        assert_eq!(hub.info().share.state, ShareStateKind::Offline);
        assert!(hub.connect_publisher(Some("t"), true).is_ok());
    }
}
