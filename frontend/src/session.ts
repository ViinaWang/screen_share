import { LatencyTracker, wallNow } from './latency';
import type { ErrorCode, IceServer, MetaMessage, MetaRequest, ServerToViewer, ShareState } from './protocol';
import { META_CHANNEL_LABEL, PROTOCOL_VERSION } from './protocol';
import { Signaling } from './signaling';
import { StatsSampler } from './stats';

export type Phase =
  | 'connecting' // connecting to the signaling server
  | 'offline' // no sharer connected to the server
  | 'idle' // sharer connected, nothing shared
  | 'admission' // connected to the native host's no-media lobby
  | 'negotiating' // offer/answer + ICE/DTLS in progress
  | 'live' // frames are being rendered
  | 'paused' // sharer paused (e.g. window minimized)
  | 'reconnecting' // lost signaling or media, retrying
  | 'error'; // needs attention (retry still possible)

export interface UiError {
  title: string;
  detail?: string;
  hint?: string;
}

export interface SessionEvents {
  phase(phase: Phase, info: { share?: ShareState; error?: UiError; retryInMs?: number }): void;
  videoStream(stream: MediaStream): void;
  audioStream(stream: MediaStream): void;
  meta(msg: MetaMessage): void;
  exchange?(channel:RTCDataChannel|null):void;
  /** The `meta` data channel opened (true) or went away with its peer connection (false). */
  metaChannel(open: boolean): void;
}

/** ICE must connect within this time after the offer. */
const CONNECT_TIMEOUT_MS = 10_000;
/** No frame while the share is live → stall → renegotiate. Sharer refreshes ≥ 1 fps. */
const STALL_TIMEOUT_MS = 6_000;
const ICE_FAILURE_HINT =
  'Check that UDP port 7800 on the sharer is allowed through Windows Firewall, that this device ' +
  'can reach the sharer IP directly (same LAN, no client isolation), and that no VPN/proxy TUN ' +
  'adapter intercepts the traffic.';

export function errorFor(code: ErrorCode, message: string): UiError {
  switch (code) {
    case 'room-full':
      return { title: 'Room is full', detail: message, hint: 'Ask a viewer to leave, then retry.' };
    case 'negotiation':
      return {
        title: 'Video format negotiation failed',
        detail: message,
        hint: 'Use a current Chrome or Edge; the stream is H.264 Constrained Baseline.',
      };
    default:
      return { title: 'Sharer error', detail: message };
  }
}

export class ViewerSession {
  readonly latency = new LatencyTracker();
  readonly stats = new StatsSampler();
  private sig: Signaling;
  private pc?: RTCPeerConnection;
  private meta?: RTCDataChannel;
  private exchangeChannel?:RTCDataChannel;
  private iceServers: IceServer[] = [];
  private share?: ShareState;
  private phase: Phase = 'connecting';
  private lastFrameAt = 0;
  private framesSinceOffer = 0;
  private lastDecoded = 0;
  private connectTimer?: number;
  private disconnectTimer?: number;
  private pingTimer?: number;
  private iceFailures = 0;
  private baselineOnly=false;
  private waitingForAdmission=false;
  viewerId?: string;

  constructor(
    private readonly ev: SessionEvents,
    url = Signaling.defaultUrl(),
  ) {
    this.sig = new Signaling(url, {
      open: () => this.setPhase('connecting'),
      message: (m) => this.onSignal(m),
      close: (reason, retryInMs) => {
        this.closePc();
        this.setPhase('reconnecting', {
          error: { title: 'Signaling connection lost', detail: reason, hint: 'Is the sharer application running?' },
          retryInMs,
        });
      },
    });
  }

  start(): void {
    this.sig.connect();
    window.setInterval(() => void this.checkStall(), 1000);
  }

  /** Manual retry button. */
  retry(): void {
    this.iceFailures = 0;
    this.baselineOnly=false;
    if (!this.sig.send({ type: 'requestOffer' })) this.sig.reconnectNow();
  }

  get peerConnection(): RTCPeerConnection | undefined {
    return this.pc;
  }

  get currentPhase(): Phase {
    return this.phase;
  }

  /** Must be called for each presented video frame (requestVideoFrameCallback). */
  onFramePresented(meta: VideoFrameCallbackMetadata): void {
    this.onFrameProgress();
    if (meta.rtpTimestamp !== undefined) {
      const presented = performance.timeOrigin + meta.expectedDisplayTime;
      const received = meta.receiveTime !== undefined ? performance.timeOrigin + meta.receiveTime : undefined;
      this.latency.onPresented(meta.rtpTimestamp, presented, received);
    }
  }

  private setPhase(phase: Phase, info: { error?: UiError; retryInMs?: number } = {}): void {
    this.phase = phase;
    this.ev.phase(phase, { share: this.share, ...info });
  }

  private phaseForShare(): Phase {
    switch (this.share?.state) {
      case 'offline':
        return 'offline';
      case 'idle':
        return 'idle';
      case 'paused':
        return 'paused';
      default:
        return this.waitingForAdmission ? 'admission' : this.framesSinceOffer > 0 && this.pc ? 'live' : 'negotiating';
    }
  }

  private onSignal(m: ServerToViewer): void {
    switch (m.type) {
      case 'welcome':
        this.viewerId = m.viewerId;
        this.iceServers = m.iceServers;
        this.share = m.share;
        if (m.protocol !== PROTOCOL_VERSION) {
          console.warn(`protocol mismatch: page ${PROTOCOL_VERSION}, server ${m.protocol}`);
        }
        // Always register for an offer; the sharer offers as soon as it is sharing.
        this.sig.send({ type: 'requestOffer' });
        this.setPhase(this.phaseForShare());
        break;
      case 'shareState': {
        const prev = this.share?.state;
        this.share = m.share;
        if (m.share.state === 'offline' || m.share.state === 'idle') {
          this.closePc();
          this.setPhase(m.share.state);
        } else if (prev === 'offline') {
          // A (re)connected sharer announces viewers itself; nothing to do.
          this.setPhase(this.phaseForShare());
        } else {
          this.setPhase(this.phaseForShare());
        }
        break;
      }
      case 'offer':
        void this.onOffer(m.sdp);
        break;
      case 'error':
        if (m.code === 'room-full') this.sig.close();
        this.setPhase('error', { error: errorFor(m.code, m.message) });
        break;
      case 'pong':
        break;
    }
  }

  private async onOffer(sdp: string): Promise<void> {
    this.closePc();
    this.framesSinceOffer = 0;
    this.lastFrameAt=performance.now();
    this.lastDecoded = 0;
    this.latency.reset();
    this.stats.reset();
    const pc = new RTCPeerConnection({ iceServers: this.iceServers, bundlePolicy: 'max-bundle' });
    this.pc = pc;
    this.setPhase(this.share?.state === 'paused' ? 'paused' : 'negotiating');

    pc.ontrack = (e) => {
      // Ask the receiver for the smallest possible jitter buffer (Chrome/Edge).
      const r = e.receiver as RTCRtpReceiver & { jitterBufferTarget?: number | null; playoutDelayHint?: number };
      try {
        r.jitterBufferTarget = 0;
      } catch {
        /* unsupported */
      }
      try {
        r.playoutDelayHint = 0;
      } catch {
        /* unsupported */
      }
      const stream = new MediaStream([e.track]);
      if (e.track.kind === 'video') this.ev.videoStream(stream);
      else this.ev.audioStream(stream);
    };
    pc.ondatachannel = (e) => {
      if (pc !== this.pc) { e.channel.close(); return; }
      if (e.channel.label === 'exchange-v1') {
        const ch=e.channel;this.exchangeChannel=ch;
        let mounted=false;
        const activate=()=>{if(!mounted && this.pc===pc && this.exchangeChannel===ch){mounted=true;this.ev.exchange?.(ch);}};
        ch.addEventListener('open',activate,{once:true});
        ch.addEventListener('close',()=>{if(this.exchangeChannel===ch){this.exchangeChannel=undefined;this.ev.exchange?.(null);}},{once:true});
        if(ch.readyState==='open')activate();return;
      }
      if (e.channel.label !== META_CHANNEL_LABEL) return;
      this.meta = e.channel;
      e.channel.onmessage = (m) => {
        if (this.pc !== pc || this.meta !== e.channel) return;
        const recv = wallNow();
        try {
          const msg = JSON.parse(typeof m.data === 'string' ? m.data : new TextDecoder().decode(m.data)) as MetaMessage;
          if ((msg.t === 'trustHello' || msg.t === 'trustState') && typeof msg.waiting === 'boolean') {
            const before = this.waitingForAdmission;
            this.waitingForAdmission = msg.waiting;
            if (before && !msg.waiting) this.lastFrameAt = performance.now();
            if (before !== msg.waiting) this.setPhase(this.phaseForShare());
          }
          this.latency.onMeta(msg, recv);
          this.ev.meta(msg);
        } catch {
          /* ignore */
        }
      };
      let opened = false;
      const open = () => {
        if (opened || this.pc !== pc) return;
        opened = true; this.startClockSync(); this.ev.metaChannel(true);
      };
      e.channel.onopen = open;
      e.channel.onclose = () => {
        if (this.pc !== pc || this.meta !== e.channel) return;
        this.meta = undefined;
        clearInterval(this.pingTimer);
        this.ev.metaChannel(false);
      };
      if (e.channel.readyState === 'open') open();
    };
    pc.onicecandidate = (e) => {
      if (e.candidate && e.candidate.candidate) {
        this.sig.send({
          type: 'candidate',
          candidate: {
            candidate: e.candidate.candidate,
            sdpMid: e.candidate.sdpMid ?? undefined,
            sdpMLineIndex: e.candidate.sdpMLineIndex ?? undefined,
          },
        });
      }
    };
    pc.onconnectionstatechange = () => this.onPcState(pc);

    try {
      await pc.setRemoteDescription({ type: 'offer', sdp });
      if(this.pc!==pc)return;
      if(this.baselineOnly){
        const caps=RTCRtpReceiver.getCapabilities?.('video')?.codecs.filter(c=>c.mimeType.toLowerCase()!=='video/h265');
        if(caps?.length) for(const tr of pc.getTransceivers()) if(tr.receiver.track.kind==='video') {
          try { tr.setCodecPreferences?.(caps); } catch { /* older browsers already lack HEVC */ }
        }
      }
      const answer = await pc.createAnswer();
      await pc.setLocalDescription(answer);
      if(this.pc!==pc)return;
      this.sig.send({ type: 'answer', sdp: pc.localDescription!.sdp });
    } catch (err) {
      if(this.pc!==pc)return;
      this.setPhase('error', {
        error: {
          title: 'Could not accept the stream',
          detail: String(err),
          hint: 'This browser may lack an H.264 decoder. Use a current Chrome or Edge.',
        },
      });
      return;
    }

    clearTimeout(this.connectTimer);
    this.connectTimer = window.setTimeout(() => {
      if (this.pc === pc && pc.connectionState !== 'connected') this.mediaFailed('Connection timed out');
    }, CONNECT_TIMEOUT_MS);
  }

  private onPcState(pc: RTCPeerConnection): void {
    if (pc !== this.pc) return;
    switch (pc.connectionState) {
      case 'connected':
        clearTimeout(this.connectTimer);
        clearTimeout(this.disconnectTimer);
        break;
      case 'disconnected':
        // Often transient (Wi-Fi roaming); give ICE a moment to recover.
        clearTimeout(this.disconnectTimer);
        this.disconnectTimer = window.setTimeout(() => {
          if (this.pc === pc && pc.connectionState !== 'connected') this.mediaFailed('Connection interrupted');
        }, 3000);
        break;
      case 'failed':
        this.mediaFailed('ICE connection failed');
        break;
      default:
        break;
    }
  }

  private mediaFailed(reason: string): void {
    this.baselineOnly=true;
    this.closePc();
    this.iceFailures++;
    const retryInMs = Math.min(8000, 500 * 2 ** Math.min(this.iceFailures - 1, 4));
    const error: UiError = { title: reason, hint: this.iceFailures >= 2 ? ICE_FAILURE_HINT : undefined };
    this.setPhase(this.iceFailures >= 3 ? 'error' : 'reconnecting', { error, retryInMs });
    window.setTimeout(() => {
      if (!this.pc) this.sig.send({ type: 'requestOffer' });
    }, retryInMs);
  }

  /** A frame was decoded or presented: the stream is alive. */
  private onFrameProgress(): void {
    this.lastFrameAt = performance.now();
    this.framesSinceOffer++;
    if (this.phase === 'negotiating' || (this.phase === 'reconnecting' && this.pc)) {
      this.iceFailures = 0;
      this.setPhase(this.share?.state === 'paused' ? 'paused' : 'live');
    }
  }

  /**
   * Liveness watchdog based on `framesDecoded` (keeps counting in background tabs, where
   * requestVideoFrameCallback is throttled and would otherwise look like a stall).
   */
  private async checkStall(): Promise<void> {
    const pc = this.pc;
    if (!pc) return;
    let decoded = 0;
    try {
      (await pc.getStats()).forEach((s) => {
        if (s.type === 'inbound-rtp' && s.kind === 'video') decoded = s.framesDecoded ?? 0;
      });
    } catch {
      return;
    }
    if (pc !== this.pc) return;
    if (decoded > this.lastDecoded) {
      this.lastDecoded = decoded;
      this.onFrameProgress();
      return;
    }
    if(this.phase==='negotiating' && pc.connectionState==='connected' && this.share?.state==='live' && performance.now()-this.lastFrameAt>STALL_TIMEOUT_MS*2){this.mediaFailed('No decodable first frame');return;}
    if (this.phase !== 'live' || this.share?.state !== 'live') return;
    if (performance.now() - this.lastFrameAt > STALL_TIMEOUT_MS) {
      this.mediaFailed('Video stalled');
    }
  }

  private startClockSync(): void {
    clearInterval(this.pingTimer);
    let n = 0;
    const ping = () => {
      if (this.meta?.readyState !== 'open') return;
      this.meta.send(JSON.stringify(this.latency.makePing()));
      // Burst of quick probes first, then one every 2 s to follow drift.
      if (++n === 8) {
        clearInterval(this.pingTimer);
        this.pingTimer = window.setInterval(ping, 2000);
      }
    };
    this.pingTimer = window.setInterval(ping, 100);
  }

  private closePc(): void {
    this.waitingForAdmission = false;
    clearTimeout(this.connectTimer);
    clearTimeout(this.disconnectTimer);
    clearInterval(this.pingTimer);
    if (this.pc) {
      this.exchangeChannel=undefined;this.ev.exchange?.(null);
      this.pc.ondatachannel=null;
      this.pc.onicecandidate=null;
      this.pc.ontrack = null;
      this.pc.onconnectionstatechange = null;
      this.pc.close();
      this.pc = undefined;
    }
    if (this.meta) {
      this.meta = undefined;
      this.ev.metaChannel(false);
    }
  }

  /** Sends a request on the `meta` data channel; false when it is not open. */
  sendMeta(req: MetaRequest): boolean {
    if (this.meta?.readyState !== 'open') return false;
    this.meta.send(JSON.stringify(req));
    return true;
  }
}
