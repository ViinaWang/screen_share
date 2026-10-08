import { wallNow } from './latency';

/**
 * Offset (ms) between the sharer's clock (served at /api/time) and this page's clock:
 * `sharerTime ≈ wallNow() + offset`. Uses the sample with the smallest round-trip.
 */
export async function measureServerOffset(samples = 12): Promise<{ offset: number; rtt: number }> {
  let best: { offset: number; rtt: number } | undefined;
  for (let i = 0; i < samples; i++) {
    const t0 = wallNow();
    const res = await fetch('/api/time', { cache: 'no-store' });
    const { serverTime } = (await res.json()) as { serverTime: number };
    const t1 = wallNow();
    const rtt = t1 - t0;
    const offset = serverTime - (t0 + rtt / 2);
    if (!best || rtt < best.rtt) best = { offset, rtt };
  }
  return best!;
}
