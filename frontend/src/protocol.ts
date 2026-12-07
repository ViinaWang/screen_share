// Mirror of crates/ss-protocol/src/lib.rs — keep in sync (wire format pinned by Rust tests).

export const PROTOCOL_VERSION = 1;
export const META_CHANNEL_LABEL = 'meta';

export interface IceServer {
  urls: string[];
  username?: string;
  credential?: string;
}

export type ShareStateKind = 'offline' | 'idle' | 'live' | 'paused';

export interface ShareState {
  state: ShareStateKind;
  title?: string;
  hasAudio: boolean;
  detail?: string;
}

export type ErrorCode =
  | 'room-full'
  | 'publisher-exists'
  | 'unauthorized'
  | 'bad-request'
  | 'negotiation'
  | 'internal';

export interface IceCandidateMsg {
  candidate: string;
  sdpMid?: string;
  sdpMLineIndex?: number;
}

export type ViewerToServer =
  | { type: 'answer'; sdp: string }
  | { type: 'candidate'; candidate: IceCandidateMsg }
  | { type: 'requestOffer' }
  | { type: 'ping'; t: number };

export type ServerToViewer =
  | { type: 'welcome'; viewerId: string; protocol: number; iceServers: IceServer[]; share: ShareState }
  | { type: 'offer'; sdp: string }
  | { type: 'shareState'; share: ShareState }
  | { type: 'error'; code: ErrorCode; message: string }
  | { type: 'pong'; t: number; serverTime: number };

// Native host extension on the encrypted meta channel. Other hosts ignore these messages.
export type TrustScope = 'view' | 'control';
export type TrustHello = { t:'trustHello'; origin:string; host:string; waiting:boolean; pairing:boolean };
export type TrustChallenge = { t:'trustChallenge'; origin:string; host:string; peer:string; scope:TrustScope; nonce:string; dtls:string };
export type TrustState = { t:'trustState'; state:string; waiting:boolean };

/** Sharer → viewer messages on the `meta` data channel (times: sharer unix µs). */
export type MetaMessage =
  | TrustHello | TrustChallenge | TrustState
  | { t: 'frame'; rtp: number; captureUs: number; encodedUs: number; keyframe: boolean; width: number; height: number }
  | { t: 'pong'; id: number; c: number; serverUs: number }
  | { t: 'info'; encoder: string; fps: number; bitrateKbps: number }
  | ({ t: 'control' } & ControlStatus)
  | { t: 'cursor'; x: number; y: number };

export type MetaRequest =
  | { t:'trustStart' }
  | { t:'trustProof'; scope:TrustScope; public:string; sig:string; nonce:string }
  | { t: 'ping'; id: number; c: number }
  | { t: 'hello'; name: string }
  | { t: 'controlRequest'; key?: string }
  | { t: 'controlCancel' }
  | { t: 'controlRelease' }
  | { t: 'input'; g: number; e: InputEvent };

// ---- remote control ----

export const MAX_NAME_CHARS = 32;

/** Length of the sharer's control key (32 random bytes, lowercase hex). */
export const CONTROL_KEY_HEX_LEN = 64;

export type ControlRole = 'none' | 'pending' | 'controller';

export type ControlNotice =
  | { kind: 'granted' }
  | { kind: 'denied'; retryAfterMs: number }
  | { kind: 'tooSoon'; retryAfterMs: number }
  | { kind: 'expired' }
  | { kind: 'revoked' }
  | { kind: 'transferred'; to: string }
  | { kind: 'unavailable'; reason: string }
  | { kind: 'badKey' };

export type NativeHostMode = 'hyprland-view' | 'view-exchange' | 'portal-control' | 'view-only';

export interface ControlStatus {
  /** Native Linux extension: describes the host mode, not an individual grant. */
  nativeMode?: NativeHostMode;
  /** The current share can be controlled at all (whole-screen shares only). */
  available: boolean;
  you: ControlRole;
  /** Display name of the current controller. */
  controller?: string;
  /** Grant number to stamp on input while `you === 'controller'`. */
  grant: number;
  /** Remote input is paused because someone uses the sharer's own mouse/keyboard. */
  paused: boolean;
  /** The sharer has a control key; presenting it does not skip local approval. */
  keyEnabled: boolean;
  notice?: ControlNotice;
}

export type MouseButton = 'left' | 'middle' | 'right' | 'back' | 'forward';

/** Pointer coordinates are normalised to the shared display (0..1). */
export type InputEvent =
  | { k: 'move'; x: number; y: number }
  | { k: 'button'; b: MouseButton; down: boolean }
  /** Windows wheel units (120 = one notch); positive dy scrolls down, positive dx right. */
  | { k: 'wheel'; dx: number; dy: number }
  /** Physical key by `KeyboardEvent.code`. */
  | { k: 'key'; code: string; down: boolean }
  | { k: 'text'; text: string }
  | { k: 'releaseAll' };
