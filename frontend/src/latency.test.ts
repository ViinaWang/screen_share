import { describe, expect, it } from 'vitest';
import { Backoff } from './backoff';
import { ClockSync, LatencyTracker, percentile } from './latency';

describe('Backoff', () => {
  it('grows exponentially, is capped and resets', () => {
    const b = new Backoff(500, 8000, () => 0.5); // no jitter at 0.5
    expect([b.next(), b.next(), b.next(), b.next(), b.next(), b.next()]).toEqual([500, 1000, 2000, 4000, 8000, 8000]);
    b.reset();
    expect(b.next()).toBe(500);
  });

  it('applies ±20 % jitter', () => {
    expect(new Backoff(1000, 8000, () => 0).next()).toBe(800);
    expect(new Backoff(1000, 8000, () => 1).next()).toBe(1200);
  });
});

describe('ClockSync', () => {
  it('uses the minimum-RTT sample', () => {
    const c = new ClockSync();
    // True offset +100 ms. Sample 1: symmetric 10 ms RTT. Sample 2: asymmetric 40 ms RTT.
    c.add(1000, (1000 + 5 + 100) * 1000, 1010);
    c.add(2000, (2000 + 35 + 100) * 1000, 2040);
    expect(c.rttMs).toBe(10);
    expect(c.offsetMs).toBeCloseTo(100, 6);
  });
});

describe('LatencyTracker', () => {
  it('matches presented frames to capture metadata via RTP timestamp', () => {
    const t = new LatencyTracker();
    // Sharer clock = local clock + 50 ms.
    t.clock.add(0, 50_000 + 1_000, 2); // rtt 2 → offset = 51 - 1 = 50
    t.onMeta({ t: 'frame', rtp: 4294967000, captureUs: 10_050_000, encodedUs: 10_058_000, keyframe: true, width: 1, height: 1 });
    // Capture at sharer 10050 ms = local 10000 ms; presented locally at 10030 ms, received at 10015.
    const s = t.onPresented(4294967000, 10_030, 10_015)!;
    expect(s.total).toBeCloseTo(30, 6);
    expect(s.encode).toBeCloseTo(8, 6);
    expect(s.network).toBeCloseTo(7, 6);
    expect(s.receiver).toBeCloseTo(15, 6);
    expect(t.onPresented(123, 0)).toBeUndefined();
    expect(t.summary()!.p50).toBeCloseTo(30, 6);
  });

  it('percentile picks nearest rank', () => {
    expect(percentile([1, 2, 3, 4, 5], 50)).toBe(3);
    expect(percentile([1, 2, 3, 4, 5], 95)).toBe(5);
    expect(Number.isNaN(percentile([], 50))).toBe(true);
  });
});
