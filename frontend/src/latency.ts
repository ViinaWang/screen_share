import type { MetaMessage } from './protocol';

/** High-resolution wall clock in unix milliseconds. */
export const wallNow = (): number => performance.timeOrigin + performance.now();

/**
 * NTP-style clock offset estimation over the data channel.
 * `offset` = sharer_clock − local_clock, taken from the sample with the smallest RTT
 * (its error is bounded by RTT/2).
 */
export class ClockSync {
  private samples: { rtt: number; offset: number }[] = [];

  add(sentLocalMs: number, serverUs: number, recvLocalMs: number): void {
    const rtt = recvLocalMs - sentLocalMs;
    if (rtt < 0) return;
    const offset = serverUs / 1000 - (sentLocalMs + rtt / 2);
    this.samples.push({ rtt, offset });
    if (this.samples.length > 16) this.samples.shift();
  }

  private best(): { rtt: number; offset: number } | undefined {
    let best: { rtt: number; offset: number } | undefined;
    for (const s of this.samples) if (!best || s.rtt < best.rtt) best = s;
    return best;
  }

  get offsetMs(): number | undefined {
    return this.best()?.offset;
  }

  get rttMs(): number | undefined {
    return this.best()?.rtt;
  }

  reset(): void {
    this.samples = [];
  }
}

export interface FrameMeta {
  captureUs: number;
  encodedUs: number;
  keyframe: boolean;
  width: number;
  height: number;
}

export interface LatencySample {
  /** sharer capture → frame presented (ms). */
  total: number;
  /** capture → encoded (sharer side, no clock sync involved). */
  encode: number;
  /** encoded → frame received (network + packetisation + clock-sync error). */
  network: number;
  /** received → presented (jitter buffer + decode + render queue). */
  receiver: number;
}

export interface LatencySummary {
  count: number;
  p50: number;
  p95: number;
  min: number;
  max: number;
  encode: number;
  network: number;
  receiver: number;
  syncRttMs?: number;
}

export function percentile(sorted: number[], p: number): number {
  if (sorted.length === 0) return NaN;
  const idx = Math.min(sorted.length - 1, Math.max(0, Math.round((p / 100) * (sorted.length - 1))));
  return sorted[idx];
}

/** Correlates RTP timestamps of presented frames with capture times sent by the sharer. */
export class LatencyTracker {
  readonly clock = new ClockSync();
  private frames = new Map<number, FrameMeta>();
  private samples: LatencySample[] = [];
  private pingId = 0;
  private pending = new Map<number, number>();

  onMeta(msg: MetaMessage, recvLocalMs = wallNow()): void {
    if (msg.t === 'frame') {
      this.frames.set(msg.rtp >>> 0, msg);
      if (this.frames.size > 600) {
        const first = this.frames.keys().next().value;
        if (first !== undefined) this.frames.delete(first);
      }
    } else if (msg.t === 'pong') {
      const sent = this.pending.get(msg.id);
      if (sent !== undefined) {
        this.pending.delete(msg.id);
        this.clock.add(sent, msg.serverUs, recvLocalMs);
      }
    }
  }

  makePing(): { t: 'ping'; id: number; c: number } {
    const id = ++this.pingId;
    const c = wallNow();
    this.pending.set(id, c);
    if (this.pending.size > 32) {
      const first = this.pending.keys().next().value;
      if (first !== undefined) this.pending.delete(first);
    }
    return { t: 'ping', id, c };
  }

  /**
   * Called from requestVideoFrameCallback. Times are unix ms on the local clock.
   * Returns the sample if the frame could be matched and clocks are synced.
   */
  onPresented(rtp: number, presentedLocalMs: number, receivedLocalMs?: number): LatencySample | undefined {
    const meta = this.frames.get(rtp >>> 0);
    const offset = this.clock.offsetMs;
    if (!meta || offset === undefined) return undefined;
    const captureLocal = meta.captureUs / 1000 - offset;
    const encodedLocal = meta.encodedUs / 1000 - offset;
    const recv = receivedLocalMs ?? presentedLocalMs;
    const s: LatencySample = {
      total: presentedLocalMs - captureLocal,
      encode: (meta.encodedUs - meta.captureUs) / 1000,
      network: recv - encodedLocal,
      receiver: presentedLocalMs - recv,
    };
    this.samples.push(s);
    if (this.samples.length > 300) this.samples.shift();
    return s;
  }

  summary(lastN = 120): LatencySummary | undefined {
    const s = this.samples.slice(-lastN);
    if (s.length === 0) return undefined;
    const totals = s.map((x) => x.total).sort((a, b) => a - b);
    const avg = (f: (x: LatencySample) => number) => s.reduce((a, x) => a + f(x), 0) / s.length;
    return {
      count: s.length,
      p50: percentile(totals, 50),
      p95: percentile(totals, 95),
      min: totals[0],
      max: totals[totals.length - 1],
      encode: avg((x) => x.encode),
      network: avg((x) => x.network),
      receiver: avg((x) => x.receiver),
      syncRttMs: this.clock.rttMs,
    };
  }

  reset(): void {
    this.frames.clear();
    this.samples = [];
    this.pending.clear();
    this.clock.reset();
  }
}
