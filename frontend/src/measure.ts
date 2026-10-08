import { binarize, decodeRow } from './barcode';
import { percentile } from './latency';
import { measureServerOffset } from './servertime';

/**
 * Glass-to-glass measurement ("?measure"): decodes the timestamp barcode rendered by clock.html
 * from each presented video frame and compares it with the moment the frame is displayed here.
 * Both pages align to the sharer clock via /api/time, so they may run on different machines.
 */
export class GlassToGlass {
  private canvas = document.createElement('canvas');
  private ctx = this.canvas.getContext('2d', { willReadFrequently: true })!;
  private offset?: number;
  private syncRtt?: number;
  private lastRow?: number;
  private samples: number[] = [];
  private lastValue?: number;
  decoded = 0;
  misses = 0;

  constructor() {
    void this.sync();
    setInterval(() => void this.sync(), 30_000);
  }

  private async sync(): Promise<void> {
    try {
      const r = await measureServerOffset();
      this.offset = r.offset;
      this.syncRtt = r.rtt;
    } catch {
      /* keep previous */
    }
  }

  /** `displayedLocalMs`: unix ms (local clock) when the frame is shown. */
  onFrame(video: HTMLVideoElement, displayedLocalMs: number): void {
    if (this.offset === undefined || !video.videoWidth) return;
    // Analyse at most 1600 px wide to bound the cost of getImageData.
    const scale = Math.min(1, 1600 / video.videoWidth);
    const w = Math.round(video.videoWidth * scale);
    const h = Math.round(video.videoHeight * scale);
    if (this.canvas.width !== w || this.canvas.height !== h) {
      this.canvas.width = w;
      this.canvas.height = h;
      this.lastRow = undefined;
    }
    this.ctx.drawImage(video, 0, 0, w, h);
    const img = this.ctx.getImageData(0, 0, w, h).data;
    const row = new Uint8Array(w);
    const tryRow = (y: number) => decodeRow(binarize(img, w, y, row));

    let value: number | undefined;
    if (this.lastRow !== undefined) value = tryRow(this.lastRow);
    if (value === undefined) {
      for (let y = 2; y < h; y += 3) {
        value = tryRow(y);
        if (value !== undefined) {
          this.lastRow = y;
          break;
        }
      }
    }
    if (value === undefined) {
      this.misses++;
      return;
    }
    if (value === this.lastValue) return; // same source frame presented again
    this.lastValue = value;
    this.decoded++;
    const nowSharer = Math.floor(displayedLocalMs + this.offset) % 2 ** 32;
    let latency = nowSharer - value;
    if (latency < -(2 ** 31)) latency += 2 ** 32;
    if (latency < 0 || latency > 10_000) return; // implausible: mis-decode or clock jump
    this.samples.push(latency);
    if (this.samples.length > 600) this.samples.shift();
  }

  summary(): { p50: number; p95: number; min: number; n: number; syncRtt?: number } | undefined {
    const s = this.samples.slice(-240).sort((a, b) => a - b);
    if (s.length === 0) return undefined;
    return { p50: percentile(s, 50), p95: percentile(s, 95), min: s[0], n: s.length, syncRtt: this.syncRtt };
  }
}
