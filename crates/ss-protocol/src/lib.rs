//! Signaling protocol shared by the sharer, the signaling hub and the browser viewer.
//!
//! Transport: JSON text frames over a WebSocket at `/ws`.
//! * Viewers connect with `/ws` (default role) and receive [`ServerToViewer`] messages.
//! * The sharer ("publisher") connects with `/ws?role=publisher[&token=...]` when it uses an
//!   external signaling server; in embedded mode the same messages travel over an in-process channel.
//!
//! The TypeScript mirror of these types lives in `frontend/src/protocol.ts` and must be kept in sync
//! (the `json_shapes` test below pins the wire format).

pub mod exchange;

use serde::{Deserialize, Serialize};

/// Protocol version, sent in `welcome` so mismatched viewer bundles can be detected.
pub const PROTOCOL_VERSION: u32 = 1;

/// Default TCP (HTTP/WS) and UDP (WebRTC media) port.
pub const DEFAULT_PORT: u16 = 7800;

/// Default maximum number of concurrent viewers.
pub const DEFAULT_MAX_VIEWERS: usize = 5;

/// Label of the WebRTC data channel carrying sharer → viewer metadata (latency probes, status).
pub const META_CHANNEL_LABEL: &str = "meta";

pub type ViewerId = String;

/// ICE server entry forwarded to the viewer's `RTCPeerConnection` configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IceServer {
    pub urls: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ShareStateKind {
    /// No sharer connected to the signaling server.
    Offline,
    /// Sharer connected but not sharing anything.
    Idle,
    /// Sharing and frames are flowing.
    Live,
    /// Sharing, but the source currently produces no frames (e.g. minimized window).
    Paused,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareState {
    pub state: ShareStateKind,
    /// Title of the shared window / monitor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub has_audio: bool,
    /// Human readable reason for `paused`/`idle`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl ShareState {
    pub fn offline() -> Self {
        Self { state: ShareStateKind::Offline, title: None, has_audio: false, detail: None }
    }
    pub fn idle() -> Self {
        Self { state: ShareStateKind::Idle, title: None, has_audio: false, detail: None }
    }
}

/// Machine-readable error codes surfaced to the viewer UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ErrorCode {
    /// The maximum number of viewers is reached.
    RoomFull,
    /// A publisher is already connected (publisher side).
    PublisherExists,
    /// Bad/missing publisher token.
    Unauthorized,
    /// Malformed message.
    BadRequest,
    /// Sharer failed to create/accept the session description.
    Negotiation,
    /// Sharer-side internal error (capture/encoder).
    Internal,
}

/// A trickled ICE candidate, as produced by `RTCPeerConnection.onicecandidate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IceCandidate {
    pub candidate: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdp_mid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdp_m_line_index: Option<u16>,
}

// ---------------------------------------------------------------------------------------------
// Viewer <-> server
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ViewerToServer {
    /// Answer to the latest offer.
    Answer { sdp: String },
    /// Trickled local candidate of the viewer (mDNS `.local` ones are ignored by the sharer).
    Candidate { candidate: IceCandidate },
    /// Ask for a fresh session (initial join, or after an ICE/DTLS failure).
    RequestOffer,
    /// Keep-alive; answered with `pong`.
    Ping { t: f64 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ServerToViewer {
    Welcome {
        viewer_id: ViewerId,
        protocol: u32,
        ice_servers: Vec<IceServer>,
        share: ShareState,
    },
    Offer { sdp: String },
    ShareState { share: ShareState },
    Error { code: ErrorCode, message: String },
    /// Reply to `ping`, `server_time` is unix epoch milliseconds of the signaling server.
    Pong { t: f64, server_time: f64 },
}

// ---------------------------------------------------------------------------------------------
// Publisher (sharer) <-> server
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum PublisherToServer {
    /// Sets the share state broadcast to all viewers (and to viewers joining later).
    ShareState { share: ShareState },
    /// Offer for one viewer.
    Offer { viewer_id: ViewerId, sdp: String },
    /// Error targeted at one viewer.
    ViewerError { viewer_id: ViewerId, code: ErrorCode, message: String },
    /// Keep-alive (external server mode).
    Ping,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ServerToPublisher {
    Welcome {
        protocol: u32,
        max_viewers: usize,
        #[serde(default)]
        ice_servers: Vec<IceServer>,
        /// True only if this remote publisher actually passed nonempty token authentication.
        /// Old servers omit it; native trusted-device mode fails closed on either false or absent.
        #[serde(default)]
        publisher_authenticated: bool,
    },
    /// A viewer joined or asked for a fresh session; the publisher must (re)create its peer.
    ViewerWantsOffer { viewer_id: ViewerId },
    ViewerLeft { viewer_id: ViewerId },
    Answer { viewer_id: ViewerId, sdp: String },
    Candidate { viewer_id: ViewerId, candidate: IceCandidate },
    Error { code: ErrorCode, message: String },
    Pong,
}

// ---------------------------------------------------------------------------------------------
// Data channel ("meta") messages, sharer -> viewer
// ---------------------------------------------------------------------------------------------

/// Sent on the `meta` data channel. Times are microseconds of the sharer's unix clock.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum MetaMessage {
    /// Per encoded video frame: RTP timestamp → capture/encode completion times.
    Frame { rtp: u32, capture_us: u64, encoded_us: u64, keyframe: bool, width: u32, height: u32 },
    /// Reply to a viewer clock probe (`{"t":"ping","id":..,"c":..}` sent by the viewer).
    Pong { id: u32, c: f64, server_us: u64 },
    /// Encoder information (sent once after connect and on change).
    Info { encoder: String, fps: u32, bitrate_kbps: u32 },
    /// Remote-control state as seen by this viewer (sent after connect and on every change).
    Control(ControlStatus),
    /// Current pointer position on the shared display (0..1), sent to the controller only.
    Cursor { x: f32, y: f32 },
}

/// Viewer → sharer data channel messages.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum MetaRequest {
    Ping { id: u32, c: f64 },
    /// Display name of the viewer, shown to the sharer (sent on connect and on rename).
    Hello { name: String },
    /// Ask the sharer for remote control. A valid control `key` (from the sharer's QR image) is
    /// granted at once while nobody controls; otherwise the sharer approves or denies.
    ControlRequest {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
    },
    /// Withdraw a pending request.
    ControlCancel,
    /// The controller gives control back.
    ControlRelease,
    /// Input from the controller. `g` is the grant number from [`ControlStatus`]; input carrying an
    /// outdated grant (sent before a handover) is dropped.
    Input { g: u32, e: InputEvent },
}

// ---------------------------------------------------------------------------------------------
// Remote control
// ---------------------------------------------------------------------------------------------

/// Maximum length of a viewer display name (characters).
pub const MAX_NAME_CHARS: usize = 32;

/// A request expires when the sharer neither approves nor denies it within this time.
pub const CONTROL_REQUEST_TIMEOUT_MS: u32 = 30_000;

/// After a denial the same viewer may ask again only after this delay.
pub const CONTROL_DENY_COOLDOWN_MS: u32 = 3_000;

/// Length of the sharer's control key (32 random bytes, lowercase hex).
pub const CONTROL_KEY_HEX_LEN: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ControlRole {
    #[default]
    None,
    Pending,
    Controller,
}

/// Why the viewer's control state changed (shown once as a notice).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ControlNotice {
    Granted,
    Denied { retry_after_ms: u32 },
    /// The request is still in the cooldown after a denial.
    TooSoon { retry_after_ms: u32 },
    Expired,
    Revoked,
    /// Control was handed to another viewer.
    Transferred { to: String },
    /// Remote control is not possible for the current share.
    Unavailable { reason: String },
    /// The presented control key is not (or no longer) valid.
    BadKey,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlStatus {
    /// Whether the current share can be controlled at all.
    pub available: bool,
    pub you: ControlRole,
    /// Display name of the current controller.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controller: Option<String>,
    /// Grant number to put into [`MetaRequest::Input`] while `you == controller`.
    pub grant: u32,
    /// Remote input is paused because someone is using the sharer's own mouse/keyboard.
    #[serde(default)]
    pub paused: bool,
    /// The sharer has a control key; a viewer presenting it gets control without approval.
    #[serde(default)]
    pub key_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<ControlNotice>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    Back,
    Forward,
}

/// One input event. Pointer coordinates are normalised to the shared display (0..1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum InputEvent {
    Move { x: f32, y: f32 },
    Button { b: MouseButton, down: bool },
    /// Wheel rotation in Windows units (120 = one notch); positive `dy` scrolls down,
    /// positive `dx` scrolls right.
    Wheel { dx: i32, dy: i32 },
    /// A physical key by its `KeyboardEvent.code` (e.g. `"KeyA"`, `"ArrowLeft"`).
    Key { code: String, down: bool },
    /// Text typed on a soft keyboard / IME, injected as Unicode characters.
    Text { text: String },
    /// Release every key and button this controller still holds.
    ReleaseAll,
}

/// Cleans a viewer-supplied display name: no control characters, trimmed, length-limited.
pub fn sanitize_name(name: &str) -> String {
    let cleaned: String = name.chars().filter(|c| !c.is_control()).collect();
    cleaned.trim().chars().take(MAX_NAME_CHARS).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn json_shapes() {
        let m = ServerToViewer::Welcome {
            viewer_id: "v1".into(),
            protocol: 1,
            ice_servers: vec![],
            share: ShareState::idle(),
        };
        assert_eq!(
            serde_json::to_value(&m).unwrap(),
            json!({"type":"welcome","viewerId":"v1","protocol":1,"iceServers":[],
                   "share":{"state":"idle","hasAudio":false}})
        );

        let v: ViewerToServer = serde_json::from_value(json!({
            "type":"candidate",
            "candidate":{"candidate":"candidate:1 1 udp 1 1.2.3.4 5 typ host","sdpMid":"0","sdpMLineIndex":0}
        }))
        .unwrap();
        assert!(matches!(v, ViewerToServer::Candidate { .. }));

        let v: ViewerToServer = serde_json::from_value(json!({"type":"requestOffer"})).unwrap();
        assert_eq!(v, ViewerToServer::RequestOffer);

        let e = ServerToViewer::Error { code: ErrorCode::RoomFull, message: "x".into() };
        assert_eq!(serde_json::to_value(&e).unwrap()["code"], "room-full");

        let p = PublisherToServer::Offer { viewer_id: "v2".into(), sdp: "s".into() };
        let back: PublisherToServer = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(p, back);

        let f = MetaMessage::Frame { rtp: 1, capture_us: 2, encoded_us: 3, keyframe: true, width: 4, height: 5 };
        assert_eq!(
            serde_json::to_value(&f).unwrap(),
            json!({"t":"frame","rtp":1,"captureUs":2,"encodedUs":3,"keyframe":true,"width":4,"height":5})
        );
        let r: MetaRequest = serde_json::from_value(json!({"t":"ping","id":3,"c":1.5})).unwrap();
        assert_eq!(r, MetaRequest::Ping { id: 3, c: 1.5 });
    }

    #[test]
    fn control_json_shapes() {
        let s = MetaMessage::Control(ControlStatus {
            available: true,
            you: ControlRole::None,
            controller: Some("Alice".into()),
            grant: 4,
            paused: false,
            key_enabled: true,
            notice: Some(ControlNotice::Transferred { to: "Bob".into() }),
        });
        assert_eq!(
            serde_json::to_value(&s).unwrap(),
            json!({"t":"control","available":true,"you":"none","controller":"Alice","grant":4,"paused":false,
                   "keyEnabled":true,"notice":{"kind":"transferred","to":"Bob"}})
        );
        assert_eq!(serde_json::to_value(ControlNotice::BadKey).unwrap(), json!({"kind":"badKey"}));
        let d = ControlNotice::Denied { retry_after_ms: 3000 };
        assert_eq!(serde_json::to_value(&d).unwrap(), json!({"kind":"denied","retryAfterMs":3000}));
        assert_eq!(
            serde_json::to_value(MetaMessage::Cursor { x: 0.5, y: 0.25 }).unwrap(),
            json!({"t":"cursor","x":0.5,"y":0.25})
        );

        let parse = |v| serde_json::from_value::<MetaRequest>(v).unwrap();
        assert_eq!(parse(json!({"t":"hello","name":"Phone"})), MetaRequest::Hello { name: "Phone".into() });
        assert_eq!(parse(json!({"t":"controlRequest"})), MetaRequest::ControlRequest { key: None });
        assert_eq!(
            parse(json!({"t":"controlRequest","key":"ab"})),
            MetaRequest::ControlRequest { key: Some("ab".into()) }
        );
        assert_eq!(parse(json!({"t":"controlCancel"})), MetaRequest::ControlCancel);
        assert_eq!(parse(json!({"t":"controlRelease"})), MetaRequest::ControlRelease);
        assert_eq!(
            parse(json!({"t":"input","g":2,"e":{"k":"move","x":0.1,"y":0.9}})),
            MetaRequest::Input { g: 2, e: InputEvent::Move { x: 0.1, y: 0.9 } }
        );
        assert_eq!(
            parse(json!({"t":"input","g":2,"e":{"k":"button","b":"right","down":true}})),
            MetaRequest::Input { g: 2, e: InputEvent::Button { b: MouseButton::Right, down: true } }
        );
        assert_eq!(
            parse(json!({"t":"input","g":2,"e":{"k":"wheel","dx":0,"dy":120}})),
            MetaRequest::Input { g: 2, e: InputEvent::Wheel { dx: 0, dy: 120 } }
        );
        assert_eq!(
            parse(json!({"t":"input","g":2,"e":{"k":"key","code":"KeyA","down":false}})),
            MetaRequest::Input { g: 2, e: InputEvent::Key { code: "KeyA".into(), down: false } }
        );
        assert_eq!(
            parse(json!({"t":"input","g":2,"e":{"k":"text","text":"你好"}})),
            MetaRequest::Input { g: 2, e: InputEvent::Text { text: "你好".into() } }
        );
        assert_eq!(parse(json!({"t":"input","g":2,"e":{"k":"releaseAll"}})), MetaRequest::Input { g: 2, e: InputEvent::ReleaseAll });
    }

    #[test]
    fn names_are_sanitized() {
        assert_eq!(sanitize_name("  Alice\u{0}\n "), "Alice");
        assert_eq!(sanitize_name(&"x".repeat(100)).chars().count(), MAX_NAME_CHARS);
        assert_eq!(sanitize_name("小明的手机"), "小明的手机");
    }
}
