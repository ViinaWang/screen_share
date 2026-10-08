import { describe, expect, it } from 'vitest';
import { deviceName, normalize, noticeText, pictureRect, wheelUnits } from './control';

describe('pictureRect', () => {
  it('letterboxes a 16:9 picture in a portrait box (fit)', () => {
    const r = pictureRect({ x: 0, y: 0, w: 375, h: 812 }, 1920, 1080, true);
    expect(r.w).toBeCloseTo(375);
    expect(r.h).toBeCloseTo(210.9375);
    expect(r.x).toBe(0);
    expect(r.y).toBeCloseTo((812 - 210.9375) / 2);
  });

  it('pillarboxes a 4:3 picture in a wide box', () => {
    const r = pictureRect({ x: 10, y: 20, w: 1600, h: 900 }, 1024, 768, true);
    expect(r.h).toBeCloseTo(900);
    expect(r.w).toBeCloseTo(1200);
    expect(r.x).toBeCloseTo(10 + 200);
    expect(r.y).toBe(20);
  });

  it('uses the element box in 1:1 mode or before the first frame', () => {
    const box = { x: -300, y: -100, w: 1920, h: 1080 };
    expect(pictureRect(box, 1920, 1080, false)).toEqual(box);
    expect(pictureRect(box, 0, 0, true)).toEqual(box);
  });
});

describe('normalize', () => {
  const r = { x: 100, y: 50, w: 200, h: 100 };
  it('maps the picture to 0..1', () => {
    expect(normalize(100, 50, r)).toEqual({ x: 0, y: 0 });
    expect(normalize(300, 150, r)).toEqual({ x: 1, y: 1 });
    expect(normalize(200, 100, r)).toEqual({ x: 0.5, y: 0.5 });
  });
  it('clamps points in the letterbox bars', () => {
    expect(normalize(0, 0, r)).toEqual({ x: 0, y: 0 });
    expect(normalize(999, 999, r)).toEqual({ x: 1, y: 1 });
  });
});

describe('wheelUnits', () => {
  it('converts browser deltas to Windows wheel units', () => {
    expect(wheelUnits(100, 0)).toBeCloseTo(120); // Chrome: 100 px per notch
    expect(wheelUnits(3, 1)).toBe(120); // Firefox: 3 lines per notch
    expect(wheelUnits(-1, 2)).toBe(-360);
  });
});

describe('noticeText', () => {
  it('rounds the retry delay up to whole seconds', () => {
    expect(noticeText({ kind: 'denied', retryAfterMs: 3000 })).toContain('3 s');
    expect(noticeText({ kind: 'tooSoon', retryAfterMs: 1200 })).toContain('2 s');
  });
  it('names the new controller', () => {
    expect(noticeText({ kind: 'transferred', to: 'Alice' })).toBe('Control was given to Alice.');
  });
});

describe('deviceName', () => {
  it('recognises common devices', () => {
    expect(deviceName('Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) Mobile/15E148')).toBe('iPhone');
    expect(deviceName('Mozilla/5.0 (Linux; Android 15; Pixel 9) Chrome/140 Mobile Safari/537.36')).toBe('Android phone');
    expect(deviceName('Mozilla/5.0 (Linux; Android 15; SM-X910) Chrome/140 Safari/537.36')).toBe('Android tablet');
    expect(deviceName('Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/140')).toBe('Windows PC');
    expect(deviceName('Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) Version/18.0 Mobile/15E148 Safari/604.1')).toBe('iPad');
  });
});
