//! WebRTC engine: one str0m `Rtc` per viewer, all multiplexed over one UDP port
//! (one socket per advertised host IP, so the destination address of every datagram is known).
//!
//! The engine runs as a single tokio task and owns all peers (sans-IO: no locks, no extra threads).
//! Media is encoded once and fanned out to every connected peer.

use std::collections::{BTreeSet, HashMap};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde::Serialize;
use ss_protocol::*;
use str0m::change::{SdpAnswer, SdpPendingOffer};
use str0m::channel::ChannelId;
use str0m::format::Codec;
use str0m::media::{Direction, MediaKind, MediaTime, Mid, Pt};
use str0m::net::{Protocol, Receive};
use str0m::rtp::Extension;
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig};
use tokio::net::UdpSocket;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tracing::{debug, info, warn};

use crate::clock::unix_us;
use crate::control::inject::{cursor_on_monitor, local_input_active};
use crate::control::{ControlState, Injector, KeyDecision, Notify};
use crate::media::{EncodedAudio, MediaMsg, SourceState};
use crate::video::EncodedVideo;
use crate::video::pipeline::VideoControl;

/// Constrained Baseline, packetization-mode=1 — exactly what both encoders produce.
const H264_PROFILE_LEVEL_ID: u32 = 0x42e01f;
const PT_H264: u8 = 108;
const PT_H264_RTX: u8 = 109;
const EXT_ID_PLAYOUT_DELAY: u8 = 6;

#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub port: u16,
    /// Host candidate IPs (one UDP socket each, all on `port`).
    pub host_ips: Vec<IpAddr>,
    /// Additional advertised addresses (1:1 NAT / port-forward), sharing `port`.
    pub nat_ips: Vec<IpAddr>,
    /// RTP playout-delay extension (min,max) in ms. `Some((0,0))` = Chrome "render ASAP".
    pub playout_delay_ms: Option<(u16, u16)>,
    /// Debug: drop this fraction of outgoing RTP packets.
    pub sim_loss: f32,
    /// Testing: log remote input instead of injecting it.
    pub control_dry_run: bool,
    /// Testing: approve every control request without asking.
    pub control_auto_approve: bool,
}

/// Sharer decisions about remote control.
#[derive(Debug, Clone)]
pub enum ControlCmd {
    Approve(ViewerId),
    Deny(ViewerId),
    /// Hand control to a viewer directly (no request needed).
    Give(ViewerId),
    /// Take control back from the current controller.
    Revoke,
    /// Sets (or clears) the control key; viewers presenting it must still be approved.
    SetKey(Option<String>),
    /// Scoped to this exact peer connection; asynchronous OS pickers cannot race a reconnection.
    Exchange(ViewerId, u64, exchange::Action),
}

#[derive(Debug)]
pub enum EngineCmd {
    Signal(ServerToPublisher),
    /// The signaling connection dropped; all peers are invalid.
    SignalLost,
    /// `control_monitor`: the shared display when it can be remote-controlled (display shares only).
    StartShare { title: String, has_audio: bool, video: VideoControl, control_monitor: Option<isize> },
    StopShare,
    Control(ControlCmd),
    Shutdown,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerInfo {
    pub viewer_id: ViewerId,
    /// Display name the viewer chose (`hello`).
    pub name: Option<String>,
    pub control: ControlRole,
    /// This viewer controls, but input is paused because the sharer's own mouse/keyboard is in use.
    pub control_paused: bool,
    pub exchange_lease: u64,
    pub exchange: Option<exchange::Summary>,
    pub state: String,
    pub remote: Option<String>,
    pub rtt_ms: Option<f64>,
    pub loss: Option<f32>,
    pub tx_kbps: f64,
    pub nacks: u64,
    pub plis: u64,
    pub firs: u64,
}

#[derive(Debug, Clone)]
pub enum EngineEvent {
    Source(SourceState),
    Peers(Vec<PeerInfo>),
    /// A viewer asks for remote control (the sharer should approve or deny).
    ControlRequest { viewer_id: ViewerId, name: Option<String> },
    ReceivedExchange { viewer_id: ViewerId, lease: u64, data: exchange::Delivery },
    Log(String),
}

struct Peer {
    viewer_id: ViewerId,
    rtc: Rtc,
    pending: Option<SdpPendingOffer>,
    video_mid: Mid,
    audio_mid: Option<Mid>,
    video_pt: Option<Pt>,
    hevc_pt: Option<Pt>,
    offered_hevc: bool,
    last_hevc: Option<bool>,
    audio_pt: Option<Pt>,
    meta: Option<ChannelId>,
    exchange_channel: Option<ChannelId>,
    exchange_state: exchange::Exchange,
    connected: bool,
    /// Hold back delta frames until this peer got an IDR.
    wait_keyframe: bool,
    created: Instant,
    info: PeerInfo,
    last_bytes_tx: Option<(u64, Instant)>,
}

struct Share {
    title: String,
    has_audio: bool,
    video: VideoControl,
    paused: Option<String>,
    encoder: String,
    fps: u32,
    control_monitor: Option<isize>,
}

struct Sockets {
    list: Vec<(SocketAddr, Arc<UdpSocket>)>,
    sim_loss: f32,
    rng: u64,
}

impl Sockets {
    fn send(&mut self, source: SocketAddr, dest: SocketAddr, data: &[u8]) {
        if self.sim_loss > 0.0 && data.first().is_some_and(|b| (128..192).contains(b)) {
            // xorshift64
            self.rng ^= self.rng << 13;
            self.rng ^= self.rng >> 7;
            self.rng ^= self.rng << 17;
            if (self.rng % 10_000) as f32 / 10_000.0 < self.sim_loss {
                return;
            }
        }
        let sock = self.list.iter().find(|(a, _)| *a == source).or_else(|| self.list.first());
        if let Some((_, s)) = sock
            && let Err(e) = s.try_send_to(data, dest) {
                debug!("udp send to {dest} failed: {e}");
            }
    }
}

struct UdpIn {
    data: Vec<u8>,
    source: SocketAddr,
    destination: SocketAddr,
}

pub struct Engine {
    cfg: EngineConfig,
    epoch: Instant,
    sockets: Sockets,
    local_candidates: Vec<SocketAddr>,
    peers: Vec<Peer>,
    viewers: BTreeSet<ViewerId>,
    share: Option<Share>,
    signal_tx: UnboundedSender<PublisherToServer>,
    events: UnboundedSender<EngineEvent>,
    last_peer_report: Instant,
    /// Reason shown to viewers while idle (e.g. "the shared window was closed").
    idle_detail: Option<String>,
    /// Display names by viewer (survive re-offers of the same viewer).
    names: HashMap<ViewerId, String>,
    control: ControlState,
    /// The sharer's control key (see [`ControlCmd::SetKey`]).
    control_key: Option<String>,
    /// Running while somebody controls the shared display.
    injector: Option<Injector>,
    /// Grant the injector last worked for; a new grant releases everything still held.
    injector_grant: u32,
    control_paused: bool,
    last_cursor: Option<(f32, f32)>,
    last_control_tick: Instant,
}

/// Binds the UDP sockets and returns the engine; run it with [`Engine::run`].
pub async fn bind(
    cfg: EngineConfig,
    signal_tx: UnboundedSender<PublisherToServer>,
    events: UnboundedSender<EngineEvent>,
) -> Result<(Engine, Vec<SocketAddr>)> {
    let mut list = vec![];
    for ip in &cfg.host_ips {
        let addr = SocketAddr::new(*ip, cfg.port);
        match bind_udp(addr) {
            Ok(s) => list.push((addr, Arc::new(s))),
            Err(e) => warn!("cannot bind UDP {addr}: {e:#}"),
        }
    }
    anyhow::ensure!(!list.is_empty(), "could not bind any UDP socket on port {}", cfg.port);
    let mut local_candidates: Vec<SocketAddr> = list.iter().map(|(a, _)| *a).collect();
    for ip in &cfg.nat_ips {
        local_candidates.push(SocketAddr::new(*ip, cfg.port));
    }
    info!("WebRTC UDP sockets: {:?}", local_candidates);
    let bound = local_candidates.clone();
    Ok((
        Engine {
            sockets: Sockets { list, sim_loss: cfg.sim_loss, rng: 0x9E3779B97F4A7C15 },
            cfg,
            epoch: Instant::now(),
            local_candidates,
            peers: vec![],
            viewers: BTreeSet::new(),
            share: None,
            signal_tx,
            events,
            last_peer_report: Instant::now(),
            idle_detail: None,
            names: HashMap::new(),
            control: ControlState::default(),
            control_key: None,
            injector: None,
            injector_grant: 0,
            control_paused: false,
            last_cursor: None,
            last_control_tick: Instant::now(),
        },
        bound,
    ))
}

fn bind_udp(addr: SocketAddr) -> Result<UdpSocket> {
    use socket2::{Domain, Socket, Type};
    let sock = Socket::new(Domain::for_address(addr), Type::DGRAM, None)?;
    // Large buffers absorb IDR bursts (a 1080p keyframe can be several hundred KB).
    let _ = sock.set_send_buffer_size(4 << 20);
    let _ = sock.set_recv_buffer_size(1 << 20);
    sock.set_nonblocking(true)?;
    sock.bind(&addr.into()).with_context(|| format!("bind {addr}"))?;
    disable_udp_connreset(&sock);
    Ok(UdpSocket::from_std(sock.into())?)
}

/// On Windows an ICMP "port unreachable" makes the next `recv_from` fail with WSAECONNRESET
/// (e.g. after a viewer tab closed). Turn that behaviour off.
fn disable_udp_connreset(sock: &socket2::Socket) {
    use std::os::windows::io::AsRawSocket;
    use windows::Win32::Networking::WinSock::{SIO_UDP_CONNRESET, SOCKET, WSAIoctl};
    let mut flag: u32 = 0;
    let mut ret = 0u32;
    unsafe {
        let _ = WSAIoctl(
            SOCKET(sock.as_raw_socket() as usize),
            SIO_UDP_CONNRESET,
            Some(&mut flag as *mut u32 as *const core::ffi::c_void),
            4,
            None,
            0,
            &mut ret,
            None,
            None,
        );
    }
}

fn shared_hevc_policy(available: bool, peers: impl IntoIterator<Item=(bool,bool)>) -> bool {
    if !available { return false; }
    let mut peers=peers.into_iter().peekable();
    peers.peek().is_some() && peers.all(|(baseline,hevc)|baseline && hevc)
}

fn new_rtc(playout: bool, hevc: bool) -> Rtc {
    let mut cfg = RtcConfig::new().clear_codecs().enable_opus(true, false).set_stats_interval(Some(Duration::from_secs(1)));
    cfg.codec_config().add_h264(PT_H264.into(), Some(PT_H264_RTX.into()), true, H264_PROFILE_LEVEL_ID);
    if hevc {
        // Explicit unused dynamic PTs; preserve the H.264+RTX pair and Opus.
        cfg.codec_config().add_h265(114.into(), Some(115.into()), 1, 0, 153);
    }
    if playout {
        cfg = cfg.set_extension(EXT_ID_PLAYOUT_DELAY, Extension::PlayoutDelay);
    }
    cfg.build(Instant::now())
}

struct Offer {
    rtc: Rtc,
    sdp: String,
    pending: SdpPendingOffer,
    video_mid: Mid,
    audio_mid: Option<Mid>,
}

/// Creates a sendonly offer: H.264 video (+ Opus audio) on separate streams and the `meta` channel.
fn build_offer(local: &[SocketAddr], playout: bool, has_audio: bool, hevc: bool) -> Option<Offer> {
    let mut rtc = new_rtc(playout, hevc);
    for addr in local {
        match Candidate::host(*addr, "udp") {
            Ok(c) => {
                rtc.add_local_candidate(c);
            }
            Err(e) => warn!("bad local candidate {addr}: {e}"),
        }
    }
    let mut api = rtc.sdp_api();
    // Separate stream ids: Chrome then doesn't lip-sync (= delay) video to audio.
    let video_mid = api.add_media(MediaKind::Video, Direction::SendOnly, Some("ss-video".into()), Some("screen".into()), None);
    let audio_mid = has_audio
        .then(|| api.add_media(MediaKind::Audio, Direction::SendOnly, Some("ss-audio".into()), Some("audio".into()), None));
    api.add_channel(META_CHANNEL_LABEL.into());
    let (offer, pending) = api.apply()?;
    Some(Offer { sdp: offer.to_sdp_string(), rtc, pending, video_mid, audio_mid })
}

impl Engine {
    pub async fn run(mut self, mut cmd_rx: UnboundedReceiver<EngineCmd>, mut media_rx: UnboundedReceiver<MediaMsg>) {
        let (udp_tx, mut udp_rx) = mpsc::channel::<UdpIn>(4096);
        let mut readers = vec![];
        for (addr, sock) in &self.sockets.list {
            let (sock, addr, tx) = (sock.clone(), *addr, udp_tx.clone());
            readers.push(tokio::spawn(async move {
                let mut buf = vec![0u8; 2048];
                loop {
                    match sock.recv_from(&mut buf).await {
                        Ok((n, source)) => {
                            if tx.send(UdpIn { data: buf[..n].to_vec(), source, destination: addr }).await.is_err() {
                                break;
                            }
                        }
                        Err(e) => debug!("udp recv on {addr}: {e}"),
                    }
                }
            }));
        }
        drop(udp_tx);

        loop {
            let next = self.drive();
            tokio::select! {
                Some(pkt) = udp_rx.recv() => {
                    self.handle_udp(pkt);
                    // Drain whatever else is queued before polling outputs.
                    for _ in 0..63 { let Ok(pkt)=udp_rx.try_recv() else { break }; self.handle_udp(pkt); }
                }
                Some(m) = media_rx.recv() => self.handle_media(m),
                cmd = cmd_rx.recv() => match cmd {
                    None | Some(EngineCmd::Shutdown) => break,
                    Some(c) => self.handle_cmd(c),
                },
                _ = tokio::time::sleep_until(next.into()) => {
                    let now = Instant::now();
                    for p in &mut self.peers {
                        if let Err(e) = p.rtc.handle_input(Input::Timeout(now)) {
                            warn!(viewer = %p.viewer_id, "rtc timeout error: {e}");
                            p.rtc.disconnect();
                        }
                    }
                }
            }
        }
        for r in readers {
            r.abort();
        }
        info!("engine stopped");
    }

    fn handle_udp(&mut self, pkt: UdpIn) {
        let Ok(contents) = pkt.data.as_slice().try_into() else { return };
        let input = Input::Receive(
            Instant::now(),
            Receive { proto: Protocol::Udp, source: pkt.source, destination: pkt.destination, contents },
        );
        if let Some(p) = self.peers.iter_mut().find(|p| p.rtc.accepts(&input)) {
            if let Err(e) = p.rtc.handle_input(input) {
                warn!(viewer = %p.viewer_id, "rtc input error: {e}");
                p.rtc.disconnect();
            }
        } else {
            debug!("no peer accepts datagram from {}", pkt.source);
        }
    }

    fn handle_cmd(&mut self, cmd: EngineCmd) {
        match cmd {
            EngineCmd::Signal(m) => self.handle_signal(m),
            EngineCmd::SignalLost => {
                self.peers.clear();
                self.viewers.clear();
                self.names.clear();
                self.control.reset();
                self.sync_injector();
                self.report_peers();
            }
            EngineCmd::StartShare { title, has_audio, video, control_monitor } => {
                self.idle_detail = None;
                let share = Share {
                    title,
                    has_audio,
                    video,
                    paused: None,
                    encoder: String::new(),
                    fps: 0,
                    control_monitor,
                };
                // Source switch with the same media layout: keep the connections, only swap the
                // source; every viewer waits for the next IDR (new SPS/resolution is fine mid-stream).
                if let Some(current) = &mut self.share
                    && current.has_audio == has_audio
                {
                    *current = share;
                    self.control.reset();
                    for p in &mut self.peers {
                        if let Some(id)=p.exchange_channel.take(){p.rtc.direct_api().close_data_channel(id);}
                        p.exchange_state=Default::default();p.info.exchange=None;p.info.exchange_lease=unix_us();
                        p.wait_keyframe = true;
                    }
                    current.video.request_keyframe();
                    self.send_share_state();
                    self.on_control_target_changed();
                    return;
                }
                self.share = Some(share);
                self.send_share_state();
                self.on_control_target_changed();
                // (Re)offer to everybody already waiting.
                self.peers.clear();
                for v in self.viewers.clone() {
                    self.offer_to(&v);
                }
            }
            EngineCmd::StopShare => {
                self.share = None;
                self.idle_detail = None;
                self.peers.clear();
                self.control.reset();
                self.sync_injector();
                self.send_share_state();
                self.report_peers();
            }
            EngineCmd::Control(c) => self.handle_control_cmd(c),
            EngineCmd::Shutdown => unreachable!(),
        }
    }

    fn handle_media(&mut self, m: MediaMsg) {
        match m {
            MediaMsg::Video(v) => self.write_video(&v),
            MediaMsg::Audio(a) => self.write_audio(&a),
            MediaMsg::VideoState(s) => self.on_video_state(s),
            MediaMsg::AudioState(s) => {
                let _ = self.events.send(EngineEvent::Log(format!("audio: {s:?}")));
            }
        }
    }

    fn on_video_state(&mut self, s: SourceState) {
        let _ = self.events.send(EngineEvent::Source(s.clone()));
        let Some(share) = &mut self.share else { return };
        match s {
            SourceState::Started { encoder, fps, .. } => {
                let first_probe = share.encoder.is_empty() && share.video.hevc_available();
                share.encoder = encoder;
                share.fps = fps;
                self.send_info_all();
                if first_probe {
                    // A viewer can arrive while capture is still probing its hardware MFTs.
                    let early: Vec<_>=self.peers.iter().filter(|p| !p.offered_hevc).map(|p|p.viewer_id.clone()).collect();
                    for id in early { self.offer_to(&id); }
                }
            }
            SourceState::Paused { reason } => {
                share.paused = Some(reason);
                self.send_share_state();
            }
            SourceState::Resumed => {
                share.paused = None;
                self.send_share_state();
            }
            SourceState::Resized { .. } => {}
            SourceState::Stopped { error: Some(error) } => {
                // The source ended on its own (window closed, capture error): back to idle.
                // (`error: None` = user-initiated stop, already handled by `StopShare`.)
                self.share = None;
                self.peers.clear();
                self.control.reset();
                self.sync_injector();
                self.idle_detail = Some(error);
                self.send_share_state();
                self.report_peers();
            }
            SourceState::Stopped { error: None } => {}
        }
    }

    fn send_share_state(&self) {
        let share = match &self.share {
            None => ShareState { detail: self.idle_detail.clone(), ..ShareState::idle() },
            Some(s) => ShareState {
                state: if s.paused.is_some() { ShareStateKind::Paused } else { ShareStateKind::Live },
                title: Some(s.title.clone()),
                has_audio: s.has_audio,
                detail: s.paused.clone(),
            },
        };
        let _ = self.signal_tx.send(PublisherToServer::ShareState { share });
    }

    fn handle_signal(&mut self, m: ServerToPublisher) {
        match m {
            ServerToPublisher::Welcome { .. } => {
                // (Re)connected to the signaling server: re-announce our state.
                self.send_share_state();
            }
            ServerToPublisher::ViewerWantsOffer { viewer_id } => {
                self.viewers.insert(viewer_id.clone());
                if self.share.is_some() {
                    self.offer_to(&viewer_id);
                }
            }
            ServerToPublisher::ViewerLeft { viewer_id } => {
                self.viewers.remove(&viewer_id);
                self.peers.retain(|p| p.viewer_id != viewer_id);
                self.names.remove(&viewer_id);
                let was_controller = self.control.controller() == Some(&viewer_id);
                self.control.remove_viewer(&viewer_id);
                if was_controller {
                    let _ = self.events.send(EngineEvent::Log(format!("{} left; remote control ended", self.display_name(&viewer_id))));
                    self.broadcast_control(vec![]);
                }
                self.report_peers();
            }
            ServerToPublisher::Answer { viewer_id, sdp } => {
                let Some(p) = self.peers.iter_mut().find(|p| p.viewer_id == viewer_id) else { return };
                let Some(pending) = p.pending.take() else { return };
                let res = SdpAnswer::from_sdp_string(&sdp)
                    .map_err(anyhow::Error::from)
                    .and_then(|a| p.rtc.sdp_api().accept_answer(pending, a).map_err(anyhow::Error::from));
                match res {
                    Ok(()) => {
                        p.video_pt = p.rtc.writer(p.video_mid).and_then(|w| {
                            w.payload_params().find(|pp| pp.spec().codec == Codec::H264).map(|pp| pp.pt())
                        });
                        p.hevc_pt = p.rtc.writer(p.video_mid).and_then(|w| {
                            w.payload_params().find(|pp| pp.spec().codec == Codec::H265).map(|pp| pp.pt())
                        });
                        p.audio_pt = p.audio_mid.and_then(|m| p.rtc.writer(m)).and_then(|w| {
                            w.payload_params().find(|pp| pp.spec().codec == Codec::Opus).map(|pp| pp.pt())
                        });
                        if p.video_pt.is_none() {
                            let _ = self.signal_tx.send(PublisherToServer::ViewerError {
                                viewer_id: viewer_id.clone(),
                                code: ErrorCode::Negotiation,
                                message: "The browser did not accept H.264 (Constrained Baseline, packetization-mode=1). \
                                          Use a current Chrome or Edge."
                                    .into(),
                            });
                        }
                        info!(viewer = %viewer_id, video_pt = ?p.video_pt, audio_pt = ?p.audio_pt, "answer accepted");
                    }
                    Err(e) => {
                        warn!(viewer = %viewer_id, "bad answer: {e:#}");
                        let _ = self.signal_tx.send(PublisherToServer::ViewerError {
                            viewer_id,
                            code: ErrorCode::Negotiation,
                            message: format!("answer rejected: {e}"),
                        });
                    }
                }
            }
            ServerToPublisher::Candidate { viewer_id, candidate } => {
                // Chrome hides host addresses behind mDNS names (xxxx.local) for receive-only pages.
                // We never need them: the browser's checks reach our host candidates and we learn its
                // address as a peer-reflexive candidate.
                let c = candidate.candidate.trim();
                if c.is_empty() || c.contains(".local") {
                    return;
                }
                let Some(p) = self.peers.iter_mut().find(|p| p.viewer_id == viewer_id) else { return };
                match Candidate::from_sdp_string(c) {
                    Ok(cand) => p.rtc.add_remote_candidate(cand),
                    Err(e) => debug!("unparsable candidate {c:?}: {e}"),
                }
            }
            ServerToPublisher::Error { code, message } => {
                warn!(?code, "signaling error: {message}");
                let _ = self.events.send(EngineEvent::Log(format!("signaling error: {message}")));
            }
            ServerToPublisher::Pong => {}
        }
    }

    fn offer_to(&mut self, viewer_id: &ViewerId) {
        // An ICE/session rebuild is a new input authority even if signaling kept the same viewer ID.
        self.control.remove_viewer(viewer_id);
        self.sync_injector();
        self.peers.retain(|p| &p.viewer_id != viewer_id);
        let has_audio = self.share.as_ref().is_some_and(|s| s.has_audio);
        let hevc=self.share.as_ref().is_some_and(|s| s.video.hevc_available());
        let Some(Offer { rtc, sdp, pending, video_mid, audio_mid }) =
            build_offer(&self.local_candidates, self.cfg.playout_delay_ms.is_some(), has_audio, hevc)
        else {
            warn!("could not build SDP offer");
            return;
        };
        self.peers.push(Peer {
            viewer_id: viewer_id.clone(),
            rtc,
            pending: Some(pending),
            video_mid,
            audio_mid,
            video_pt: None,
            hevc_pt: None,
            offered_hevc: hevc,
            last_hevc: None,
            audio_pt: None,
            meta: None,
            exchange_channel: None,
            exchange_state: exchange::Exchange::default(),
            connected: false,
            wait_keyframe: true,
            created: Instant::now(),
            info: PeerInfo {
                viewer_id: viewer_id.clone(),
                name: None,
                control: ControlRole::None,
                control_paused: false,
                exchange_lease: unix_us(), exchange: None,
                state: "negotiating".into(),
                remote: None,
                rtt_ms: None,
                loss: None,
                tx_kbps: 0.0,
                nacks: 0,
                plis: 0,
                firs: 0,
            },
            last_bytes_tx: None,
        });
        info!(viewer = %viewer_id, "sending offer");
        let _ = self.signal_tx.send(PublisherToServer::Offer { viewer_id: viewer_id.clone(), sdp });
        self.report_peers();
    }

    fn rtp90(&self, t: Instant) -> u64 {
        (t.saturating_duration_since(self.epoch).as_micros() as u64) * 9 / 100
    }

    fn write_video(&mut self, v: &EncodedVideo) {
        let rtp = self.rtp90(v.time.instant);
        let playout = self.cfg.playout_delay_ms;
        let meta = serde_json::to_vec(&MetaMessage::Frame {
            rtp: rtp as u32,
            capture_us: v.time.unix_us,
            encoded_us: v.encoded_us,
            keyframe: v.keyframe,
            width: v.width,
            height: v.height,
        })
        .unwrap();
        for p in &mut self.peers {
            if !p.connected {
                continue;
            }
            let Some(pt) = (if v.hevc { p.hevc_pt } else { p.video_pt }) else { continue };
            if p.last_hevc != Some(v.hevc) { p.wait_keyframe=true; p.last_hevc=Some(v.hevc); }
            if p.wait_keyframe && !v.keyframe {
                continue;
            }
            let Some(mut w) = p.rtc.writer(p.video_mid) else { continue };
            if let Some((min, max)) = playout {
                w = w.playout_delay(MediaTime::from_millis(min as u64), MediaTime::from_millis(max as u64));
            }
            if let Err(e) = w.write(pt, v.time.instant, MediaTime::from_90khz(rtp), v.data.clone()) {
                warn!(viewer = %p.viewer_id, "video write failed: {e}");
                continue;
            }
            if v.keyframe && p.wait_keyframe {
                p.wait_keyframe = false;
                info!(viewer = %p.viewer_id, "first keyframe sent ({} ms after offer)", p.created.elapsed().as_millis());
            }
            if let Some(cid) = p.meta
                && let Some(mut ch) = p.rtc.channel(cid) {
                    let _ = ch.write(false, &meta);
                }
        }
    }

    fn write_audio(&mut self, a: &EncodedAudio) {
        for p in &mut self.peers {
            if !p.connected {
                continue;
            }
            let (Some(mid), Some(pt)) = (p.audio_mid, p.audio_pt) else { continue };
            let Some(w) = p.rtc.writer(mid) else { continue };
            let t = MediaTime::new(a.sample_pos, str0m::media::Frequency::FORTY_EIGHT_KHZ);
            if let Err(e) = w.write(pt, a.time.instant, t, a.data.clone()) {
                debug!(viewer = %p.viewer_id, "audio write failed: {e}");
            }
        }
    }

    fn send_info_all(&mut self) {
        let Some(share) = &self.share else { return };
        let msg = serde_json::to_vec(&MetaMessage::Info {
            encoder: share.encoder.clone(),
            fps: share.fps,
            bitrate_kbps: 0,
        })
        .unwrap();
        for p in &mut self.peers {
            if let Some(cid) = p.meta
                && let Some(mut ch) = p.rtc.channel(cid) {
                    let _ = ch.write(false, &msg);
                }
        }
    }

    /// Polls every peer until it only has a timeout left; returns the earliest timeout.
    fn drive(&mut self) -> Instant {
        if let Some(share)=&self.share {
            share.video.prefer_hevc(shared_hevc_policy(share.video.hevc_available(),self.peers.iter().map(|p|(p.video_pt.is_some(),p.hevc_pt.is_some()))));
        }
        let mut next = Instant::now() + Duration::from_millis(100);
        let mut want_keyframe = false;
        let mut changed = false;
        let mut info_needed = false;
        // Data-channel requests other than pings need `&mut self`; handled after the poll loop.
        let mut requests: Vec<(ViewerId, MetaRequest)> = vec![];
        let mut opened: Vec<ViewerId> = vec![];
        for p in &mut self.peers {
            if let Some(ch_id)=p.exchange_channel && let Some(mut ch)=p.rtc.channel(ch_id) {
                p.exchange_state.pump(|binary,bytes|ch.buffered_amount()<256*1024 && ch.write(binary,bytes).unwrap_or(false));
                p.info.exchange=Some(p.exchange_state.summary.clone());
            }
            loop {
                if !p.rtc.is_alive() {
                    break;
                }
                let out = match p.rtc.poll_output() {
                    Ok(o) => o,
                    Err(e) => {
                        warn!(viewer = %p.viewer_id, "poll_output: {e}");
                        p.rtc.disconnect();
                        break;
                    }
                };
                match out {
                    Output::Timeout(t) => {
                        next = next.min(t);
                        break;
                    }
                    Output::Transmit(t) => self.sockets.send(t.source, t.destination, &t.contents),
                    Output::Event(e) => match e {
                        Event::Connected => {
                            info!(viewer = %p.viewer_id, "connected ({} ms after offer)", p.created.elapsed().as_millis());
                            p.connected = true;
                            p.wait_keyframe = true;
                            p.info.state = "connected".into();
                            want_keyframe = true;
                            changed = true;
                        }
                        Event::IceConnectionStateChange(s) => {
                            debug!(viewer = %p.viewer_id, "ice: {s:?}");
                            if s == IceConnectionState::Disconnected {
                                p.info.state = "disconnected".into();
                                p.rtc.disconnect();
                                changed = true;
                            }
                        }
                        Event::KeyframeRequest(r) => {
                            debug!(viewer = %p.viewer_id, kind = ?r.kind, "keyframe request");
                            want_keyframe = true;
                        }
                        Event::ChannelOpen(cid, label)
                            if label == META_CHANNEL_LABEL => {
                                p.meta = Some(cid);
                                info_needed = true;
                                opened.push(p.viewer_id.clone());
                            }
                        Event::ChannelClose(id) if p.exchange_channel==Some(id) => {
                            p.exchange_channel=None;p.exchange_state=Default::default();p.info.exchange=None;changed=true;
                        }
                        Event::ChannelData(d) if Some(d.id)==p.exchange_channel => {
                            if let Some(data)=p.exchange_state.receive(d.binary,&d.data) {
                                let _=self.events.send(EngineEvent::ReceivedExchange{viewer_id:p.viewer_id.clone(),lease:p.info.exchange_lease,data});
                            }
                            p.info.exchange=Some(p.exchange_state.summary.clone());
                        }
                        Event::ChannelData(d) if Some(d.id) == p.meta => {
                            match serde_json::from_slice::<MetaRequest>(&d.data) {
                                Ok(MetaRequest::Ping { id, c }) => {
                                    // Answered right here: clock-sync accuracy depends on it.
                                    let pong = serde_json::to_vec(&MetaMessage::Pong { id, c, server_us: unix_us() }).unwrap();
                                    if let Some(mut ch) = p.rtc.channel(d.id) {
                                        let _ = ch.write(false, &pong);
                                    }
                                }
                                Ok(r) => requests.push((p.viewer_id.clone(), r)),
                                Err(e) => debug!(viewer = %p.viewer_id, "bad meta request: {e}"),
                            }
                        }
                        Event::PeerStats(s) => {
                            p.info.rtt_ms = s.rtt.map(|d| d.as_secs_f64() * 1000.0);
                            p.info.remote =
                                s.selected_candidate_pair.as_ref().map(|c| c.remote.addr.to_string());
                            if let Some((b, t)) = p.last_bytes_tx {
                                let dt = s.timestamp.saturating_duration_since(t).as_secs_f64();
                                if dt > 0.0 {
                                    p.info.tx_kbps = (s.bytes_tx.saturating_sub(b)) as f64 * 8.0 / dt / 1000.0;
                                }
                            }
                            p.last_bytes_tx = Some((s.bytes_tx, s.timestamp));
                            changed = true;
                        }
                        Event::MediaEgressStats(s)
                            if s.mid == p.video_mid => {
                                p.info.nacks = s.nacks;
                                p.info.plis = s.plis;
                                p.info.firs = s.firs;
                                p.info.loss = s.loss;
                            }
                        _ => {}
                    },
                }
            }
        }
        let before = self.peers.len();
        let controller = self.control.controller().cloned();
        self.peers.retain(|p| {
            let alive = p.rtc.is_alive();
            // Peers that never connected within 20 s are abandoned (viewer will re-request).
            alive && (p.connected || p.created.elapsed() < Duration::from_secs(20))
        });
        if before != self.peers.len() {
            changed = true;
            // The controller's connection died: let go of anything it held. It keeps the role
            // while its page reconnects (same viewer id); leaving the page ends it.
            if let (Some(c), Some(inj)) = (&controller, &self.injector)
                && !self.peers.iter().any(|p| &p.viewer_id == c)
            {
                inj.release_all();
            }
        }
        if want_keyframe
            && let Some(s) = &self.share {
                s.video.request_keyframe();
            }
        if info_needed {
            self.send_info_all();
        }
        for v in opened {
            self.send_control_to(&v, None);
        }
        for (v, r) in requests {
            self.handle_meta_request(&v, r);
        }
        if self.last_control_tick.elapsed() >= Duration::from_millis(50) {
            self.control_tick();
        }
        if changed || self.last_peer_report.elapsed() > Duration::from_secs(1) {
            self.report_peers();
        }
        next
    }

    fn report_peers(&mut self) {
        self.last_peer_report = Instant::now();
        let mut list: Vec<PeerInfo> = self.peers.iter().map(|p| p.info.clone()).collect();
        for v in &self.viewers {
            if !self.peers.iter().any(|p| &p.viewer_id == v) {
                list.push(PeerInfo {
                    viewer_id: v.clone(),
                    name: None,
                    control: ControlRole::None,
                    control_paused: false,
                    exchange_lease: 0, exchange: None,
                    state: "waiting".into(),
                    remote: None,
                    rtt_ms: None,
                    loss: None,
                    tx_kbps: 0.0,
                    nacks: 0,
                    plis: 0,
                    firs: 0,
                });
            }
        }
        for info in &mut list {
            info.name = self.names.get(&info.viewer_id).cloned();
            info.control = self.control.role(&info.viewer_id);
            info.control_paused = info.control == ControlRole::Controller && self.control_paused;
        }
        let _ = self.events.send(EngineEvent::Peers(list));
    }

    // ------------------------------------------------------------------------- remote control

    fn display_name(&self, viewer: &ViewerId) -> String {
        self.names.get(viewer).cloned().unwrap_or_else(|| format!("Viewer {viewer}"))
    }

    fn control_monitor(&self) -> Option<isize> {
        self.share.as_ref().and_then(|s| s.control_monitor)
    }

    fn unavailable_reason(&self) -> String {
        if self.share.is_none() {
            "Nothing is being shared.".into()
        } else {
            "Remote control works only when a whole screen is shared, not a single window.".into()
        }
    }

    fn status_for(&self, viewer: &ViewerId, notice: Option<ControlNotice>) -> ControlStatus {
        let you = self.control.role(viewer);
        ControlStatus {
            available: self.control_monitor().is_some(),
            you,
            controller: self.control.controller().map(|c| self.display_name(c)),
            grant: self.control.grant(),
            paused: you == ControlRole::Controller && self.control_paused,
            key_enabled: self.control_key.is_some(),
            notice,
        }
    }

    fn send_meta_to(&mut self, viewer: &ViewerId, msg: &MetaMessage) {
        let data = serde_json::to_vec(msg).unwrap();
        for p in self.peers.iter_mut().filter(|p| &p.viewer_id == viewer) {
            if let Some(cid) = p.meta
                && let Some(mut ch) = p.rtc.channel(cid)
            {
                let _ = ch.write(false, &data);
            }
        }
    }

    fn send_control_to(&mut self, viewer: &ViewerId, notice: Option<ControlNotice>) {
        let msg = MetaMessage::Control(self.status_for(viewer, notice));
        self.send_meta_to(viewer, &msg);
    }

    /// Sends the current control state to every viewer (with a notice for those in `notices`),
    /// brings the injector in line and refreshes the GUI.
    fn broadcast_control(&mut self, notices: Vec<Notify>) {
        self.sync_injector();
        let mut notices: HashMap<ViewerId, ControlNotice> = notices
            .into_iter()
            .map(|n| {
                let notice = match n.notice {
                    // The state machine names the new controller by id; viewers see names.
                    ControlNotice::Transferred { to } => ControlNotice::Transferred { to: self.display_name(&to) },
                    other => other,
                };
                (n.viewer, notice)
            })
            .collect();
        let viewers: Vec<ViewerId> = self.peers.iter().map(|p| p.viewer_id.clone()).collect();
        for v in viewers {
            let notice = notices.remove(&v);
            self.send_control_to(&v, notice);
        }
        self.report_peers();
    }

    /// Starts/stops the injector to match the controller, and releases held input on handover.
    fn sync_injector(&mut self) {
        let monitor = self.control_monitor();
        match (self.control.controller().is_some(), monitor) {
            (true, Some(m)) => {
                let grant = self.control.grant();
                match &self.injector {
                    Some(inj) => {
                        inj.set_monitor(m);
                        if self.injector_grant != grant {
                            inj.release_all();
                        }
                    }
                    None => self.injector = Some(Injector::start(m, self.cfg.control_dry_run)),
                }
                self.injector_grant = grant;
            }
            _ => {
                // Dropping the injector releases everything and removes the hooks.
                self.injector = None;
                self.control_paused = false;
                self.last_cursor = None;
            }
        }
    }

    /// The shared source changed: control continues on another display, or ends for a window.
    fn on_control_target_changed(&mut self) {
        if self.control_monitor().is_none() {
            let reason = self.unavailable_reason();
            let lost = self.control.reset();
            let notices = lost
                .into_iter()
                .map(|viewer| Notify { viewer, notice: ControlNotice::Unavailable { reason: reason.clone() } })
                .collect();
            self.broadcast_control(notices);
        } else {
            self.broadcast_control(vec![]);
        }
    }

    fn handle_meta_request(&mut self, viewer: &ViewerId, r: MetaRequest) {
        match r {
            MetaRequest::Ping { .. } => {}
            MetaRequest::Hello { name } => {
                let name = sanitize_name(&name);
                if name.is_empty() {
                    self.names.remove(viewer);
                } else {
                    self.names.insert(viewer.clone(), name);
                }
                // The controller's name appears in everybody's status.
                self.broadcast_control(vec![]);
            }
            MetaRequest::ControlRequest { key } => {
                if self.control_monitor().is_none() {
                    let reason = self.unavailable_reason();
                    self.send_control_to(viewer, Some(ControlNotice::Unavailable { reason }));
                    return;
                }
                if let Some(key) = key {
                    match self.control.check_key(viewer, self.control_key.as_deref(), &key) {
                        KeyDecision::Reject => {
                            info!(viewer = %viewer, "control request with an invalid key");
                            self.send_control_to(viewer, Some(ControlNotice::BadKey));
                            return;
                        }
                        // A valid invitation identifies the request; only a local approval grants control.
                        KeyDecision::AskSharer => {}
                    }
                }
                let was_pending = self.control.role(viewer) != ControlRole::None;
                match self.control.request(viewer, Instant::now()) {
                    Ok(()) if was_pending => self.send_control_to(viewer, None),
                    Ok(()) if self.cfg.control_auto_approve && self.cfg.control_dry_run => {
                        let notices = self.control.approve(viewer).unwrap_or_default();
                        self.broadcast_control(notices);
                    }
                    Ok(()) => {
                        let name = self.names.get(viewer).cloned();
                        info!(viewer = %viewer, ?name, "remote control requested");
                        let _ = self.events.send(EngineEvent::ControlRequest { viewer_id: viewer.clone(), name });
                        self.broadcast_control(vec![]);
                    }
                    Err(notice) => self.send_control_to(viewer, Some(notice)),
                }
            }
            MetaRequest::ControlCancel => {
                if self.control.cancel(viewer) {
                    self.broadcast_control(vec![]);
                }
            }
            MetaRequest::ControlRelease => {
                if self.control.release(viewer) {
                    let _ = self.events.send(EngineEvent::Log(format!("{} released remote control", self.display_name(viewer))));
                    self.broadcast_control(vec![]);
                }
            }
            MetaRequest::Input { g, e } => {
                if self.control.accepts(viewer, g)
                    && let Some(inj) = &self.injector
                {
                    inj.input(e);
                }
            }
        }
    }

    fn handle_control_cmd(&mut self, c: ControlCmd) {
        let notices = match c {
            ControlCmd::Exchange(viewer,lease,action)=>{
                let Some(p)=self.peers.iter_mut().find(|p|p.viewer_id==viewer && p.info.exchange_lease==lease && p.connected) else{return};
                match action {
                    exchange::Action::Enable if p.exchange_channel.is_none() && p.meta.is_some()=>{
                        let cid=p.rtc.direct_api().create_data_channel(str0m::channel::ChannelConfig{label:exchange::LABEL.into(),ordered:true,..Default::default()});
                        p.exchange_channel=Some(cid);p.exchange_state=Default::default();p.info.exchange=Some(Default::default());
                    }
                    exchange::Action::Disable=>{
                        if let Some(id)=p.exchange_channel.take(){p.rtc.direct_api().close_data_channel(id);}
                        p.exchange_state=Default::default();p.info.exchange=None;
                    }
                    a if p.exchange_channel.is_some()=>p.exchange_state.action(a),
                    _=>{}
                }
                self.report_peers();return;
            }
            ControlCmd::Approve(v) => {
                if self.control_monitor().is_none() {
                    return;
                }
                let Some(n) = self.control.approve(&v) else { return };
                let _ = self.events.send(EngineEvent::Log(format!("remote control given to {}", self.display_name(&v))));
                n
            }
            ControlCmd::Give(v) => {
                if self.control_monitor().is_none() || !self.peers.iter().any(|p| p.viewer_id == v && p.connected) {
                    return;
                }
                let n = self.control.give(&v);
                let _ = self.events.send(EngineEvent::Log(format!("remote control given to {}", self.display_name(&v))));
                n
            }
            ControlCmd::Deny(v) => match self.control.deny(&v, Instant::now()) {
                Some(n) => vec![n],
                None => return,
            },
            ControlCmd::Revoke => match self.control.revoke() {
                Some(n) => {
                    let _ = self.events.send(EngineEvent::Log(format!("remote control taken back from {}", self.display_name(&n.viewer))));
                    vec![n]
                }
                None => return,
            },
            // A new key does not end the current control; "Revoke" does that.
            ControlCmd::SetKey(k) => {
                self.control_key = k;
                vec![]
            }
        };
        self.broadcast_control(notices);
    }

    /// Periodic work: request expiry, revoke hotkey, local-override state, pointer position.
    fn control_tick(&mut self) {
        let now = Instant::now();
        self.last_control_tick = now;
        let expired = self.control.expire(now);
        if !expired.is_empty() {
            self.broadcast_control(expired);
        }
        let Some(inj) = &self.injector else { return };
        if inj.take_hotkey() {
            self.handle_control_cmd(ControlCmd::Revoke);
            return;
        }
        let paused = local_input_active();
        if paused != self.control_paused {
            self.control_paused = paused;
            self.broadcast_control(vec![]);
        }
        // Pointer position for the controller's touchpad cursor (it may also move locally).
        if let (Some(m), Some(c)) = (self.control_monitor(), self.control.controller().cloned())
            && let Some(pos) = cursor_on_monitor(m)
            && self.last_cursor.is_none_or(|(x, y)| (x - pos.0).abs() > 1e-4 || (y - pos.1).abs() > 1e-4)
        {
            self.last_cursor = Some(pos);
            self.send_meta_to(&c, &MetaMessage::Cursor { x: pos.0, y: pos.1 });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(has_audio: bool) -> String {
        crate::init_crypto_once();
        let local = ["192.168.1.10:7800".parse().unwrap()];
        build_offer(&local, true, has_audio, false).expect("offer").sdp
    }

    #[test]
    fn offer_pins_h264_constrained_baseline_mode1() {
        let sdp = offer(false);
        let fmtp: Vec<&str> = sdp.lines().filter(|l| l.starts_with("a=fmtp:")).collect();
        let rtpmap: Vec<&str> = sdp.lines().filter(|l| l.starts_with("a=rtpmap:")).collect();
        // Exactly one H.264 payload type (+ its RTX), no other video codecs.
        assert_eq!(rtpmap.iter().filter(|l| l.contains("H264/90000")).count(), 1, "{sdp}");
        assert!(rtpmap.iter().all(|l| l.contains("H264") || l.contains("rtx")), "{sdp}");
        let h264 = fmtp.iter().find(|l| l.contains("profile-level-id")).expect("h264 fmtp");
        assert!(h264.contains("profile-level-id=42e01f"), "{h264}");
        assert!(h264.contains("packetization-mode=1"), "{h264}");
        assert!(h264.contains("level-asymmetry-allowed=1"), "{h264}");
        // Keyframe recovery and retransmission must be negotiable.
        assert!(sdp.contains("nack pli"), "{sdp}");
        assert!(sdp.contains("ccm fir"), "{sdp}");
        assert!(sdp.contains("apt="), "RTX missing: {sdp}");
        // Low-latency playout hint and sendonly direction.
        assert!(sdp.contains("rtp-hdrext/playout-delay"), "{sdp}");
        assert!(sdp.contains("a=sendonly"), "{sdp}");
        // Our real host candidate is in the offer (no trickle needed from our side).
        assert!(sdp.contains("192.168.1.10 7800 typ host"), "{sdp}");
        // Data channel for latency metadata.
        assert!(sdp.contains("m=application"), "{sdp}");
        assert!(!sdp.contains("m=audio"), "{sdp}");
    }

    #[test]
    fn mixed_or_pending_viewers_use_one_baseline_stream() {
        assert!(!shared_hevc_policy(true,[]));assert!(!shared_hevc_policy(false,[(true,true)]));
        assert!(shared_hevc_policy(true,[(true,true);2]));assert!(!shared_hevc_policy(true,[(true,true),(true,false)]));
        assert!(!shared_hevc_policy(true,[(true,true),(false,false)]));
    }
    #[test]
    fn hevc_offer_keeps_baseline_pt_and_feedback() {
        crate::init_crypto_once();
        let sdp=build_offer(&["127.0.0.1:7800".parse().unwrap()],true,false,true).unwrap().sdp.to_uppercase();
        assert!(sdp.contains("H265/90000"));assert!(sdp.contains("H264/90000"));assert!(sdp.contains("APT=114"));
    }

    #[test]
    fn offer_with_audio_uses_separate_stream() {
        let sdp = offer(true);
        assert!(sdp.contains("m=audio"), "{sdp}");
        assert!(sdp.contains("opus/48000/2"), "{sdp}");
        assert!(sdp.contains("msid:ss-video") && sdp.contains("msid:ss-audio"), "{sdp}");
    }
}
