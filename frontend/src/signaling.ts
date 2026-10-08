import { Backoff } from './backoff';
import type { ServerToViewer, ViewerToServer } from './protocol';

export interface SignalingEvents {
  open(): void;
  message(msg: ServerToViewer): void;
  /** Connection lost; `retryInMs` until the next attempt. */
  close(reason: string, retryInMs: number): void;
}

/** Viewer WebSocket to `/ws` on the page's own origin, with automatic reconnect. */
export class Signaling {
  private ws?: WebSocket;
  private readonly backoff = new Backoff();
  private timer?: number;
  private pingTimer?: number;
  private stopped = false;

  constructor(
    private readonly url: string,
    private readonly ev: SignalingEvents,
  ) {}

  static defaultUrl(loc: Location = location): string {
    const scheme = loc.protocol === 'https:' ? 'wss:' : 'ws:';
    return `${scheme}//${loc.host}/ws`;
  }

  connect(): void {
    this.stopped = false;
    clearTimeout(this.timer);
    let opened = false;
    const ws = new WebSocket(this.url);
    this.ws = ws;
    ws.onopen = () => {
      opened = true;
      this.backoff.reset();
      this.ev.open();
      this.pingTimer = window.setInterval(() => this.send({ type: 'ping', t: Date.now() }), 10_000);
    };
    ws.onmessage = (e) => {
      try {
        this.ev.message(JSON.parse(String(e.data)) as ServerToViewer);
      } catch (err) {
        console.warn('bad signaling message', err);
      }
    };
    ws.onclose = (e) => {
      clearInterval(this.pingTimer);
      if (this.ws !== ws) return;
      this.ws = undefined;
      if (this.stopped) return;
      const delay = this.backoff.next();
      const reason = opened
        ? `connection closed${e.reason ? `: ${e.reason}` : ''}`
        : 'cannot reach the sharer';
      this.ev.close(reason, delay);
      this.timer = window.setTimeout(() => this.connect(), delay);
    };
  }

  /** Reconnect immediately (manual retry). */
  reconnectNow(): void {
    this.backoff.reset();
    const ws = this.ws;
    this.ws = undefined;
    ws?.close();
    this.connect();
  }

  send(msg: ViewerToServer): boolean {
    if (this.ws?.readyState !== WebSocket.OPEN) return false;
    this.ws.send(JSON.stringify(msg));
    return true;
  }

  close(): void {
    this.stopped = true;
    clearTimeout(this.timer);
    clearInterval(this.pingTimer);
    this.ws?.close();
  }
}
