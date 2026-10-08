// Viewer-side zoom and pan of the picture on touch screens (fit mode).
//
// The page's own pinch-zoom is unusable here: it magnifies the toolbar out of reach and breaks the
// touchpad cursor's coordinates. Instead the video element is transformed:
//   pinch = zoom around the fingers · one finger = pan (when zoomed) · double tap = fill / reset
// The picture can never be panned away from the screen edges.

import { type Rect, pictureRect } from './control';

export const MAX_ZOOM = 8;
const TAP_MAX_MS = 300;
const TAP_SLOP_PX = 8;
const DOUBLE_TAP_MS = 320;

export interface Zoom {
  scale: number;
  tx: number;
  ty: number;
}

/** Keeps the zoomed picture inside the container: centred when smaller, edge-to-edge when larger. */
export function clampZoom(z: Zoom, base: Rect, cw: number, ch: number): Zoom {
  const scale = Math.min(MAX_ZOOM, Math.max(1, z.scale));
  const axis = (t: number, pos: number, size: number, c: number) => {
    const w = size * scale;
    if (w <= c) return (c - w) / 2 - pos * scale;
    return Math.min(-pos * scale, Math.max(c - w - pos * scale, t));
  };
  return { scale, tx: axis(z.tx, base.x, base.w, cw), ty: axis(z.ty, base.y, base.h, ch) };
}

/** Zoom to `scale` keeping the picture point under (px, py) where it is. */
export function zoomAround(z: Zoom, scale: number, px: number, py: number): Zoom {
  const cx = (px - z.tx) / z.scale;
  const cy = (py - z.ty) / z.scale;
  return { scale, tx: px - cx * scale, ty: py - cy * scale };
}

/** Scale at which the picture covers the whole container ("fill"). */
export function fillScale(base: Rect, cw: number, ch: number): number {
  if (base.w <= 0 || base.h <= 0) return 1;
  return Math.max(cw / base.w, ch / base.h);
}

export function mapRect(z: Zoom, r: Rect): Rect {
  return { x: z.tx + r.x * z.scale, y: z.ty + r.y * z.scale, w: r.w * z.scale, h: r.h * z.scale };
}

interface Finger {
  x: number;
  y: number;
  startX: number;
  startY: number;
  t0: number;
}

export interface ViewEvents {
  /** A single tap that was not part of a gesture (show/hide the toolbar). */
  tap(): void;
  /** Whether touch gestures are for the view right now (not forwarded to the sharer). */
  active(): boolean;
}

export class ViewZoom {
  private z: Zoom = { scale: 1, tx: 0, ty: 0 };
  private fingers = new Map<number, Finger>();
  private pinch?: { d0: number; s0: number; cx: number; cy: number; z0: Zoom };
  private gestured = false;
  // -Infinity, not 0: the page can go live within the double-tap window of loading.
  private lastTap = -Infinity;
  private tapTimer?: number;
  /** Last touch on the stage (the browser's synthetic dblclick after a double tap is ignored). */
  lastTouchAt = 0;

  private readonly stage = document.getElementById('stage') as HTMLElement;
  private readonly screen = document.getElementById('screen') as HTMLElement;
  private readonly video = document.getElementById('video') as HTMLVideoElement;

  constructor(private readonly ev: ViewEvents) {
    this.stage.addEventListener('pointerdown', (e) => this.down(e));
    this.stage.addEventListener('pointermove', (e) => this.move(e));
    this.stage.addEventListener('pointerup', (e) => this.up(e, false));
    this.stage.addEventListener('pointercancel', (e) => this.up(e, true));
    new ResizeObserver(() => this.set(this.z)).observe(this.screen);
    this.video.addEventListener('resize', () => this.set(this.z));
  }

  get zoomed(): boolean {
    return this.z.scale > 1.001;
  }

  private get usable(): boolean {
    return this.stage.classList.contains('fit');
  }

  /** Picture rectangle at scale 1, relative to #screen. */
  private base(): Rect {
    const box = { x: this.video.offsetLeft, y: this.video.offsetTop, w: this.video.offsetWidth, h: this.video.offsetHeight };
    return pictureRect(box, this.video.videoWidth, this.video.videoHeight, true);
  }

  /**
   * Where the picture is drawn now, in stage-local coordinates (#screen sits at the stage origin).
   * Covers fit mode (with zoom) and 1:1 mode (scrolled).
   */
  picture(): Rect {
    if (!this.usable) {
      return {
        x: this.video.offsetLeft - this.screen.scrollLeft,
        y: this.video.offsetTop - this.screen.scrollTop,
        w: this.video.offsetWidth,
        h: this.video.offsetHeight,
      };
    }
    return mapRect(this.z, this.base());
  }

  private set(z: Zoom, animate = false): void {
    if (!this.usable) z = { scale: 1, tx: 0, ty: 0 };
    else z = clampZoom(z, this.base(), this.screen.clientWidth, this.screen.clientHeight);
    this.z = z;
    this.video.style.transition = animate ? 'transform 0.2s ease-out' : '';
    this.video.style.transform = z.scale === 1 && z.tx === 0 && z.ty === 0 ? '' : `translate(${z.tx}px, ${z.ty}px) scale(${z.scale})`;
    this.stage.classList.toggle('zoomed', this.zoomed);
    this.stage.dispatchEvent(new Event('viewchange'));
  }

  reset(animate = true): void {
    this.set({ scale: 1, tx: 0, ty: 0 }, animate);
  }

  /** Double tap: fill the screen around the tapped point, or go back to the whole picture. */
  toggleFill(px: number, py: number): void {
    if (this.zoomed) return this.reset();
    let s = fillScale(this.base(), this.screen.clientWidth, this.screen.clientHeight);
    if (s < 1.02) s = 2; // the picture already fills the screen: zoom in instead
    this.set(zoomAround(this.z, s, px, py), true);
  }

  /** Pans just enough to keep a stage-local point (the remote cursor) on screen. */
  ensureVisible(px: number, py: number, margin = 40): void {
    if (!this.zoomed) return;
    const w = this.screen.clientWidth;
    const h = this.screen.clientHeight;
    const m = Math.min(margin, w / 4, h / 4);
    const dx = px < m ? m - px : px > w - m ? w - m - px : 0;
    const dy = py < m ? m - py : py > h - m ? h - m - py : 0;
    if (dx || dy) this.set({ ...this.z, tx: this.z.tx + dx, ty: this.z.ty + dy });
  }

  // ---- gestures (touch only, stage-local coordinates) ----

  private toLocal(e: PointerEvent): { x: number; y: number } {
    if (this.stage.classList.contains('rotated')) return { x: e.clientY, y: window.innerWidth - e.clientX };
    return { x: e.clientX, y: e.clientY };
  }

  private isUi(target: EventTarget | null): boolean {
    return target instanceof Element && !!target.closest('.toolbar, .topbar, .stats, .toast, #name-form, .overlay:not(.hidden)');
  }

  private down(e: PointerEvent): void {
    if (e.pointerType !== 'touch') return;
    this.lastTouchAt = performance.now();
    if (!this.ev.active() || this.isUi(e.target)) return;
    const p = this.toLocal(e);
    this.fingers.set(e.pointerId, { x: p.x, y: p.y, startX: p.x, startY: p.y, t0: performance.now() });
    if (this.fingers.size === 1) this.gestured = false;
    if (this.fingers.size === 2 && this.usable) {
      const [a, b] = [...this.fingers.values()];
      this.pinch = { d0: Math.hypot(a.x - b.x, a.y - b.y), s0: this.z.scale, cx: (a.x + b.x) / 2, cy: (a.y + b.y) / 2, z0: { ...this.z } };
      this.gestured = true;
    }
  }

  private move(e: PointerEvent): void {
    const f = this.fingers.get(e.pointerId);
    if (!f) return;
    const p = this.toLocal(e);
    const dx = p.x - f.x;
    const dy = p.y - f.y;
    f.x = p.x;
    f.y = p.y;
    if (this.pinch && this.fingers.size >= 2) {
      const [a, b] = [...this.fingers.values()];
      const d = Math.hypot(a.x - b.x, a.y - b.y);
      const cx = (a.x + b.x) / 2;
      const cy = (a.y + b.y) / 2;
      const scale = Math.min(MAX_ZOOM, Math.max(1, (this.pinch.s0 * d) / Math.max(1, this.pinch.d0)));
      // Zoom around the starting midpoint, then follow the midpoint (two-finger pan).
      const z = zoomAround(this.pinch.z0, scale, this.pinch.cx, this.pinch.cy);
      this.set({ scale, tx: z.tx + cx - this.pinch.cx, ty: z.ty + cy - this.pinch.cy });
      return;
    }
    if (this.fingers.size === 1) {
      if (!this.gestured && Math.hypot(p.x - f.startX, p.y - f.startY) < TAP_SLOP_PX) return;
      this.gestured = true;
      if (this.zoomed) this.set({ ...this.z, tx: this.z.tx + dx, ty: this.z.ty + dy });
    }
  }

  private up(e: PointerEvent, cancelled: boolean): void {
    const f = this.fingers.get(e.pointerId);
    if (!f) return;
    this.fingers.delete(e.pointerId);
    if (this.fingers.size < 2) this.pinch = undefined;
    if (this.fingers.size > 0) return;
    const now = performance.now();
    if (cancelled || this.gestured || now - f.t0 > TAP_MAX_MS) return;
    if (now - this.lastTap < DOUBLE_TAP_MS) {
      // Double tap: the single tap waiting for this is dropped.
      clearTimeout(this.tapTimer);
      this.lastTap = -Infinity;
      if (this.usable) this.toggleFill(f.x, f.y);
      return;
    }
    this.lastTap = now;
    clearTimeout(this.tapTimer);
    this.tapTimer = window.setTimeout(() => this.ev.tap(), DOUBLE_TAP_MS);
  }
}
