import { describe, expect, it } from 'vitest';
import { CELLS, checksum, decodeRow, encode } from './barcode';

/** Renders a code into a binarised row with fractional cell width and soft (aliased) edges. */
function render(value: number, cell: number, offset: number, width: number, jitter = 0): Uint8Array {
  const bits = encode(value);
  const row = new Uint8Array(width);
  for (let x = 0; x < width; x++) {
    const pos = (x + 0.5 - offset) / cell;
    const i = Math.floor(pos);
    if (i < 0 || i >= bits.length) continue;
    // Pixels close to a cell boundary may flip (scaling/compression artefacts).
    const frac = pos - i;
    const nearEdge = frac < jitter || frac > 1 - jitter;
    const neighbour = frac < 0.5 ? bits[i - 1] ?? 0 : bits[i + 1] ?? 0;
    row[x] = nearEdge && (x % 2 === 0) ? neighbour : bits[i];
  }
  return row;
}

describe('barcode', () => {
  it('round-trips with integer cells', () => {
    for (const v of [0, 1, 0xdeadbeef, 123456789, 2 ** 32 - 1]) {
      expect(decodeRow(render(v, 10, 30, CELLS * 10 + 60))).toBe(v >>> 0);
    }
  });

  it('tolerates fractional cell widths (scaled video)', () => {
    for (const cell of [5.3, 7.77, 12.37, 13.5, 22.6]) {
      const v = 0x9abcdef1;
      expect(decodeRow(render(v, cell, 17.4, Math.ceil(CELLS * cell + 40)))).toBe(v);
    }
  });

  it('tolerates soft edges', () => {
    const v = 0x13572468;
    expect(decodeRow(render(v, 12.37, 9.1, Math.ceil(CELLS * 12.37 + 30), 0.12))).toBe(v);
  });

  it('rejects rows without a code', () => {
    expect(decodeRow(new Uint8Array(500))).toBeUndefined();
    const noise = new Uint8Array(500).map((_, i) => ((i * 7919) % 13 < 6 ? 1 : 0));
    expect(decodeRow(noise)).toBeUndefined();
  });

  it('checksum covers all bytes', () => {
    expect(checksum(0x01020304)).toBe(10);
  });
});
