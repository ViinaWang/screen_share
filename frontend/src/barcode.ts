/**
 * Timestamp barcode used for glass-to-glass latency measurement.
 *
 * Layout (one horizontal row of equal-width cells, 1 = black, 0 = white):
 *   [1 0 1 0]  start marker
 *   32 bits    value (ms timestamp modulo 2^32, MSB first)
 *   8 bits     checksum (sum of the 4 value bytes, mod 256)
 *   [0 1]      end marker
 */

export const START = [1, 0, 1, 0];
export const END = [0, 1];
export const CELLS = START.length + 32 + 8 + END.length;

export function checksum(v: number): number {
  return ((v >>> 24) + ((v >>> 16) & 0xff) + ((v >>> 8) & 0xff) + (v & 0xff)) & 0xff;
}

export function encode(value: number): number[] {
  const v = value >>> 0;
  const bits: number[] = [...START];
  for (let i = 31; i >= 0; i--) bits.push((v >>> i) & 1);
  const c = checksum(v);
  for (let i = 7; i >= 0; i--) bits.push((c >>> i) & 1);
  bits.push(...END);
  return bits;
}

/** 3-tap median filter: removes isolated flipped pixels (compression / scaling noise). */
export function median3(row: Uint8Array): Uint8Array {
  const out = new Uint8Array(row.length);
  for (let x = 0; x < row.length; x++) {
    const a = row[Math.max(0, x - 1)];
    const b = row[x];
    const c = row[Math.min(row.length - 1, x + 1)];
    out[x] = a + b + c >= 2 ? 1 : 0;
  }
  return out;
}

/** Run-length encodes a binarised row: returns [value, start, length][]. */
function runs(row: Uint8Array): [number, number, number][] {
  const out: [number, number, number][] = [];
  let start = 0;
  for (let x = 1; x <= row.length; x++) {
    if (x === row.length || row[x] !== row[start]) {
      out.push([row[start], start, x - start]);
      start = x;
    }
  }
  return out;
}

/**
 * Tries to decode a barcode from one binarised row (1 = dark).
 * Returns the 32-bit value or undefined.
 */
export function decodeRow(raw: Uint8Array): number | undefined {
  const row = median3(raw);
  const r = runs(row);
  for (let i = 0; i + 3 < r.length; i++) {
    // Start marker: dark, light, dark, light runs of ~equal width (the 4th may merge with a 0 bit).
    if (r[i][0] !== 1) continue;
    const w = r[i][2];
    if (w < 3) continue;
    // Generous tolerance: edges shift by ±2 px after scaling/compression; the checksum rejects false hits.
    const near = (len: number) => Math.abs(len - w) <= Math.max(2, w * 0.5);
    if (!near(r[i + 1][2]) || !near(r[i + 2][2]) || r[i + 3][2] < w * 0.5) continue;
    // A per-cell estimate from the marker alone drifts over 42 cells (fractional widths after
    // scaling), so locate the end marker's final dark run and divide the whole span instead.
    const approx = (r[i][2] + r[i + 1][2] + r[i + 2][2]) / 3;
    const x0 = r[i][1];
    const target = x0 + CELLS * approx;
    // Candidate ends: every dark run ending within ±25 % of the estimated code length. The
    // estimate can be off by more than one cell, so each candidate is verified by the checksum.
    const ends: number[] = [];
    for (let j = i + 2; j < r.length; j++) {
      if (r[j][1] > target + CELLS * approx * 0.25) break;
      if (r[j][0] === 1) {
        const e = r[j][1] + r[j][2];
        if (Math.abs(e - target) <= CELLS * approx * 0.25) ends.push(e);
      }
    }
    ends.sort((a, b) => Math.abs(a - target) - Math.abs(b - target));
    for (const end of ends) {
      const v = decodeSpan(row, x0, (end - x0) / CELLS);
      if (v !== undefined) return v;
    }
  }
  return undefined;
}

function decodeSpan(row: Uint8Array, x0: number, cell: number): number | undefined {
  // Majority vote over the middle half of each cell (robust against soft/aliased edges).
  const bit = (k: number) => {
    const a = Math.floor(x0 + (k + 0.25) * cell);
    const b = Math.max(a + 1, Math.ceil(x0 + (k + 0.75) * cell));
    let dark = 0;
    for (let x = a; x < b && x < row.length; x++) dark += row[x];
    return dark * 2 >= b - a ? 1 : 0;
  };
  for (let k = 0; k < START.length; k++) if (bit(k) !== START[k]) return undefined;
  for (let k = 0; k < END.length; k++) if (bit(CELLS - END.length + k) !== END[k]) return undefined;
  let v = 0;
  for (let k = 0; k < 32; k++) v = ((v << 1) | bit(START.length + k)) >>> 0;
  let c = 0;
  for (let k = 0; k < 8; k++) c = (c << 1) | bit(START.length + 32 + k);
  return c === checksum(v) ? v : undefined;
}

/** Binarises one row of RGBA pixels (luma threshold 128). */
export function binarize(rgba: Uint8ClampedArray, width: number, y: number, out: Uint8Array): Uint8Array {
  const base = y * width * 4;
  for (let x = 0; x < width; x++) {
    const i = base + x * 4;
    const luma = rgba[i] * 0.299 + rgba[i + 1] * 0.587 + rgba[i + 2] * 0.114;
    out[x] = luma < 128 ? 1 : 0;
  }
  return out;
}
