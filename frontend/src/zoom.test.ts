import { describe, expect, it } from 'vitest';
import { clampZoom, fillScale, mapRect, zoomAround } from './zoom';

// 16:10 picture fitted into a 713×390 area (phone in landscape, rail reserved): 624×390 at x=44.5.
const base = { x: 44.5, y: 0, w: 624, h: 390 };
const [cw, ch] = [713, 390];

describe('zoom', () => {
  it('fill scale covers the area', () => {
    expect(fillScale(base, cw, ch)).toBeCloseTo(713 / 624);
  });

  it('keeps the point under the fingers fixed', () => {
    const z = zoomAround({ scale: 1, tx: 0, ty: 0 }, 2, 300, 200);
    const r = mapRect(z, base);
    // The picture point that was at (300, 200) is still there.
    const u = (300 - base.x) / base.w;
    const v = (200 - base.y) / base.h;
    expect(r.x + u * r.w).toBeCloseTo(300);
    expect(r.y + v * r.h).toBeCloseTo(200);
  });

  it('never pans the picture away from the edges', () => {
    const z = clampZoom({ scale: 2, tx: 500, ty: 500 }, base, cw, ch);
    const r = mapRect(z, base);
    expect(r.x).toBeCloseTo(0); // left edge pinned to the area
    expect(r.y).toBeCloseTo(0);
    const z2 = clampZoom({ scale: 2, tx: -5000, ty: -5000 }, base, cw, ch);
    const r2 = mapRect(z2, base);
    expect(r2.x + r2.w).toBeCloseTo(cw);
    expect(r2.y + r2.h).toBeCloseTo(ch);
  });

  it('centres an axis that is smaller than the area and limits the scale', () => {
    const z = clampZoom({ scale: 1, tx: 99, ty: 99 }, base, cw, ch);
    const r = mapRect(z, base);
    expect(r.x + r.w / 2).toBeCloseTo(cw / 2);
    expect(clampZoom({ scale: 50, tx: 0, ty: 0 }, base, cw, ch).scale).toBe(8);
    expect(clampZoom({ scale: 0.2, tx: 0, ty: 0 }, base, cw, ch).scale).toBe(1);
  });
});
