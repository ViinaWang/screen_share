// Remote control on the viewer side: asking for control, and forwarding mouse/keyboard/touch input
// while this viewer is the controller. The sharer decides who controls; see ControlStatus.
//
// Desktop: the pointer over the picture is the remote pointer (absolute positioning).
// Touch screens work like a laptop touchpad with a local cursor:
//   one finger drag = move · tap = click · double-tap and drag = drag · long press = right click
//   two-finger drag = scroll · two-finger tap = right click
// The keyboard button opens the soft keyboard (IME text is sent as Unicode) and a strip of keys
// phones lack (Esc, Tab, sticky Ctrl/Alt/Shift/Win, arrows…).

import type { ControlNotice, ControlStatus, InputEvent, MetaMessage, MetaRequest, MouseButton } from './protocol';
import { KEY_STORAGE, decodeImage, takeKeyFromHash } from './controlkey';
import { chordEvents, parseChord, readShortcuts } from './shortcuts';
import { MAX_NAME_CHARS } from './protocol';
import type { ViewZoom } from './zoom';

// ---------------------------------------------------------------------------- pure helpers

export interface Rect {
  x: number;
  y: number;
  w: number;
  h: number;
}

/** Where the picture is drawn inside the video element box (object-fit: contain in fit mode). */
export function pictureRect(box: Rect, videoW: number, videoH: number, fit: boolean): Rect {
  if (!fit || videoW <= 0 || videoH <= 0 || box.w <= 0 || box.h <= 0) return box;
  const scale = Math.min(box.w / videoW, box.h / videoH);
  const w = videoW * scale;
  const h = videoH * scale;
  return { x: box.x + (box.w - w) / 2, y: box.y + (box.h - h) / 2, w, h };
}

const clamp01 = (v: number) => Math.min(1, Math.max(0, v));

/** Point inside `r` → normalised 0..1 coordinates (clamped to the picture). */
export function normalize(px: number, py: number, r: Rect): { x: number; y: number } {
  return { x: clamp01((px - r.x) / Math.max(1, r.w)), y: clamp01((py - r.y) / Math.max(1, r.h)) };
}

/** `WheelEvent` delta → Windows wheel units (120 per notch). */
export function wheelUnits(delta: number, deltaMode: number): number {
  switch (deltaMode) {
    case 1: // lines (Firefox): 3 lines per notch
      return delta * 40;
    case 2: // pages
      return delta * 120 * 3;
    default: // pixels: Chrome/Edge report 100 px per notch on Windows
      return delta * 1.2;
  }
}

export function noticeText(n: ControlNotice): string {
  switch (n.kind) {
    case 'granted':
      return 'You now control the shared screen.';
    case 'denied':
      return `The sharer declined. You can ask again in ${Math.ceil(n.retryAfterMs / 1000)} s.`;
    case 'tooSoon':
      return `Please wait ${Math.ceil(n.retryAfterMs / 1000)} s before asking again.`;
    case 'expired':
      return 'The sharer did not answer. Ask again when they are at the screen.';
    case 'revoked':
      return 'The sharer took back control.';
    case 'transferred':
      return `Control was given to ${n.to}.`;
    case 'unavailable':
      return n.reason;
    case 'badKey':
      return 'This control key is no longer valid. Ask the sharer for the new QR image.';
  }
}

/** A reasonable default display name for this device. */
export function deviceName(ua: string): string {
  if (/iPhone/.test(ua)) return 'iPhone';
  if (/iPad/.test(ua) || (/Macintosh/.test(ua) && /Mobile/.test(ua))) return 'iPad';
  if (/Android/.test(ua)) return /Mobile/.test(ua) ? 'Android phone' : 'Android tablet';
  if (/Windows/.test(ua)) return 'Windows PC';
  if (/CrOS/.test(ua)) return 'Chromebook';
  if (/Mac OS X/.test(ua)) return 'Mac';
  if (/Linux/.test(ua)) return 'Linux PC';
  return 'Viewer';
}

const BUTTONS: MouseButton[] = ['left', 'middle', 'right', 'back', 'forward'];

// ---------------------------------------------------------------------------- controller

const NAME_KEY = 'ss.viewerName';
const TAP_MAX_MS = 300;
/** Two-finger tap (right click) must be quick, nearly still and not right after a scroll. */
const TWO_TAP_MAX_MS = 220;
const TWO_TAP_SLOP_PX = 6;
const TWO_TAP_LANDING_MS = 120;
const TWO_TAP_AFTER_SCROLL_MS = 600;
const TAP_SLOP_PX = 8;
const LONG_PRESS_MS = 550;
const DOUBLE_TAP_MS = 320;

/** Wheel units per pixel of two-finger movement. */
const TOUCH_SCROLL = 2.5;
/** Ignore the sharer's pointer reports this long after a local move (they echo our own moves). */
const CURSOR_ECHO_MS = 500;
/** Kept in the soft-keyboard sink so Backspace always has something to delete (Android). */
const SENTINEL = String.fromCharCode(0x200b); // zero-width space
const MODIFIERS = new Set(['ControlLeft', 'AltLeft', 'ShiftLeft', 'MetaLeft']);

interface Touch {
  x: number;
  y: number;
  startX: number;
  startY: number;
  t0: number;
}

const $ = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;

export class RemoteControl {
  private status?: ControlStatus;
  private channelOpen = false;
  private retryUntil = 0;
  private cursor = { x: 0.5, y: 0.5 };
  private lastLocalMove = 0;
  private moveFrame?: number;
  private speed = 1.3;
  private shortcuts: string[] = [];
  private readonly layout = $<HTMLDialogElement>('layout-dialog');
  private wheel = { x: 0, y: 0 };
  private heldKeys = new Set<string>();
  private stickyMods = new Set<string>();
  private keyboardOpen = false;
  private toastTimer?: number;

  // touchpad state
  private touches = new Map<number, Touch>();
  private longPressTimer?: number;
  private longPressFired = false;
  private moved = false;
  private dragDown = false;
  private tapDragCandidate = false;
  private lastTapEnd = -Infinity;
  private twoFinger?: { cx: number; cy: number; moved: boolean; t0: number; landingGap: number };
  /** After a two-finger gesture, the remaining finger must not move the cursor. */
  private gestureTail = false;
  private lastScrollAt = -Infinity;
  /** Touch gestures go to the sharer ("pointer") or zoom/pan the local view ("view"). */
  private gestureMode: 'pointer' | 'view' = 'pointer';
  private pausedShown = false;
  /** The sharer's control key, once this browser was given one (QR image or scanned link). */
  private key?: string;

  private readonly stage = $<HTMLElement>('stage');
  private readonly screen = $<HTMLElement>('screen');
  private readonly btn = $<HTMLButtonElement>('btn-control');
  private readonly btnKey = $<HTMLButtonElement>('btn-key');
  private readonly keyFile = $<HTMLInputElement>('key-file');
  private readonly btnKeyboard = $<HTMLButtonElement>('btn-keyboard');
  private readonly btnGesture = $<HTMLButtonElement>('btn-gesture');
  private readonly badge = $<HTMLSpanElement>('control-badge');
  private readonly cursorEl = $<HTMLDivElement>('remote-cursor');
  private readonly keys = $<HTMLDivElement>('keys');
  private readonly sink = $<HTMLTextAreaElement>('kbd-sink');
  private readonly toastEl = $<HTMLDivElement>('toast');
  private readonly nameForm = $<HTMLDivElement>('name-form');
  private readonly nameInput = $<HTMLInputElement>('name-input');

  constructor(
    private readonly send: (req: MetaRequest) => boolean,
    private readonly view: ViewZoom,
  ) {
    // Invitations are secrets, not permanent preferences. Remove versions stored by older viewers.
    try { localStorage.removeItem(KEY_STORAGE); this.key = sessionStorage.getItem(KEY_STORAGE) ?? undefined; } catch { /* private mode */ }
    this.bindLayout();
    this.btn.onclick = () => this.onButton();
    this.btnKey.onclick = () => this.keyFile.click();
    this.keyFile.onchange = () => void this.onKeyImage();
    this.btnKeyboard.onclick = () => this.setKeyboard(!this.keyboardOpen);
    this.btnGesture.onclick = () => this.toggleGestureMode();
    this.stage.addEventListener('viewchange', () => this.placeCursor());
    this.nameInput.maxLength = MAX_NAME_CHARS;
    $<HTMLFormElement>('name-card').onsubmit = (e) => {
      e.preventDefault();
      this.submitName();
    };
    $<HTMLButtonElement>('name-cancel').onclick = () => (this.nameForm.hidden = true);
    this.bindPointer();
    this.bindKeyboard();
    this.bindSoftKeyboard();
    this.screen.addEventListener('scroll', () => this.placeCursor());
    window.addEventListener('resize', () => this.placeCursor());
    window.visualViewport?.addEventListener('resize', () => this.syncKeyboardInset());
    const scanned = takeKeyFromHash();
    if (scanned) {
      this.setKey(scanned);
      this.toast('Invitation loaded for this tab. The sharer still approves control.');
    }
    this.render();
  }

  /**
   * iOS overlays the soft keyboard on the page instead of resizing it (Android resizes thanks to
   * `interactive-widget=resizes-content`): lift the toolbar above it.
   */
  private syncKeyboardInset(): void {
    const vv = window.visualViewport;
    const inset =
      this.keyboardOpen && vv && !this.stage.classList.contains('rotated')
        ? Math.max(0, window.innerHeight - vv.height - vv.offsetTop)
        : 0;
    this.stage.style.setProperty('--kb-inset', `${Math.round(inset)}px`);
  }

  /** Latest control state from the sharer (undefined until the data channel is up). */
  get state(): ControlStatus | undefined {
    return this.status;
  }

  /** True while this viewer controls the sharer (input is forwarded). */
  get active(): boolean {
    return this.channelOpen && this.status?.you === 'controller';
  }

  /** Touch gestures on the picture are forwarded to the sharer (not used for zoom/pan). */
  get touchForwarding(): boolean {
    return this.active && this.touchMode && this.gestureMode === 'pointer';
  }

  private toggleGestureMode(): void {
    this.gestureMode = this.gestureMode === 'pointer' ? 'view' : 'pointer';
    this.touches.clear();
    clearTimeout(this.longPressTimer);
    this.toast(
      this.gestureMode === 'view'
        ? 'Zoom mode: pinch to zoom, drag to pan, double-tap to fill. Tap Zoom again to control.'
        : 'Gestures control the shared screen again.',
    );
    this.render();
  }

  private get touchMode(): boolean {
    return matchMedia('(pointer: coarse)').matches;
  }

  // ---- messages ----

  onChannel(open: boolean): void {
    const was = this.active;
    this.channelOpen = open;
    if (open) {
      const name = localStorage.getItem(NAME_KEY);
      if (name) this.send({ t: 'hello', name });
    } else {
      // A new connection starts without control state; the sharer re-sends it after connect.
      this.status = undefined;
      this.retryUntil = 0;
      if (was) this.stopControl();
    }
    this.render();
  }

  onMeta(msg: MetaMessage): void {
    if (msg.t === 'control') {
      const { t: _t, ...s } = msg;
      this.apply(s);
    } else if (msg.t === 'cursor') {
      if (this.touches.size === 0 && performance.now() - this.lastLocalMove > CURSOR_ECHO_MS) {
        this.cursor = { x: msg.x, y: msg.y };
        this.placeCursor();
      }
    }
  }

  private apply(s: ControlStatus): void {
    const was = this.status?.you;
    this.status = s;
    if (s.notice) {
      this.toast(noticeText(s.notice));
      if (s.notice.kind === 'badKey') this.setKey(undefined);
      if (s.notice.kind === 'denied' || s.notice.kind === 'tooSoon') {
        this.retryUntil = performance.now() + s.notice.retryAfterMs;
        window.setTimeout(() => this.render(), s.notice.retryAfterMs + 50);
      }
    }
    if (was === 'controller' && s.you !== 'controller') this.stopControl();
    // The top-bar badge is hidden in landscape on phones: say it once.
    const paused = s.you === 'controller' && s.paused;
    if (paused && !this.pausedShown) this.toast("Paused — someone is using the sharer's mouse or keyboard.");
    this.pausedShown = paused;
    this.render();
  }

  private input(e: InputEvent): void {
    if (this.active && (!this.status?.paused || e.k === 'releaseAll')) this.send({ t: 'input', g: this.status!.grant, e });
  }

  // ---- request / release ----

  private onButton(): void {
    switch (this.status?.you ?? 'none') {
      case 'none': {
        const wait = this.retryUntil - performance.now();
        if (wait > 0) {
          this.toast(noticeText({ kind: 'tooSoon', retryAfterMs: wait }));
          return;
        }
        if (!localStorage.getItem(NAME_KEY)) {
          this.nameInput.value = deviceName(navigator.userAgent);
          this.nameForm.hidden = false;
          if (!this.touchMode) this.nameInput.select();
          return;
        }
        this.requestControl();
        break;
      }
      case 'pending':
        this.send({ t: 'controlCancel' });
        break;
      case 'controller':
        this.input({ k: 'releaseAll' });
        this.send({ t: 'controlRelease' });
        break;
    }
  }

  private submitName(): void {
    const name = this.nameInput.value.trim().slice(0, MAX_NAME_CHARS);
    if (!name) return;
    localStorage.setItem(NAME_KEY, name);
    this.nameForm.hidden = true;
    this.nameInput.blur();
    this.send({ t: 'hello', name });
    this.requestControl();
  }

  /** Asks for control, presenting the control key when this browser has one. */
  private requestControl(): void {
    this.send(this.key ? { t: 'controlRequest', key: this.key } : { t: 'controlRequest' });
  }

  private setKey(key: string | undefined): void {
    this.key = key;
    try { if (key) sessionStorage.setItem(KEY_STORAGE, key); else sessionStorage.removeItem(KEY_STORAGE); } catch { /* keep in memory */ }
    this.render();
  }

  /** A picture was picked for "use control key image": find the key and ask with it. */
  private async onKeyImage(): Promise<void> {
    const file = this.keyFile.files?.[0];
    this.keyFile.value = ''; // picking the same file again must fire `change` again
    if (!file) return;
    let key: string | undefined;
    try {
      key = await decodeImage(file);
    } catch {
      key = undefined;
    }
    if (!key) {
      this.toast('No control key found in this image.');
      return;
    }
    this.setKey(key);
    this.toast('Invitation loaded for this tab. Choose Request control when ready.');
  }

  private stopControl(): void {
    if (this.layout.open) this.layout.close();
    if (this.moveFrame !== undefined) cancelAnimationFrame(this.moveFrame);
    this.moveFrame = undefined;
    this.wheel = { x: 0, y: 0 };
    this.lastTapEnd = -Infinity;
    this.setKeyboard(false);
    this.heldKeys.clear();
    this.stickyMods.clear();
    this.touches.clear();
    clearTimeout(this.longPressTimer);
    this.dragDown = false;
    this.twoFinger = undefined;
    this.gestureMode = 'pointer';
  }

  // ---- rendering ----

  private render(): void {
    const s = this.status;
    const you = s?.you ?? 'none';
    const active = this.active;
    const touch = this.touchMode;

    this.btn.hidden = !this.channelOpen || !s || (!s.available && you === 'none');
    // Short labels keep the toolbar on one row on phones; the badge in the top bar says the rest.
    const [label, title] =
      you === 'controller'
        ? ['Release', 'Give control back to the sharer']
        : you === 'pending'
          ? ['Cancel', 'Withdraw the control request']
          : ['Request control', 'Request control of the shared screen'];
    this.btn.textContent = label;
    this.btn.title = title;
    this.btn.setAttribute('aria-label', title);
    this.btn.classList.toggle('on', you === 'controller');
    this.btn.disabled = you === 'none' && this.retryUntil > performance.now();
    // Offered until this browser holds a key (a rejected key is forgotten, so it comes back).
    this.btnKey.hidden = this.btn.hidden || you !== 'none' || !s?.keyEnabled || !s.available || !!this.key;

    let badge = '';
    if (you === 'controller') badge = s?.paused ? '⏸ Paused — the sharer is using the mouse' : '🖱 You are in control';
    else if (you === 'pending') badge = '⏳ Waiting for approval…';
    else if (s?.controller) badge = `Controlled by ${s.controller}`;
    this.badge.hidden = !badge;
    this.badge.textContent = badge;
    this.badge.dataset.role = you;
    this.badge.classList.toggle('paused', you === 'controller' && !!s?.paused);

    this.stage.classList.toggle('controlling', active);
    this.stage.classList.toggle('touch-control', active && touch);
    // Touch control needs the whole picture on screen (drags move the pointer, they cannot pan).
    if (active && touch && this.stage.classList.contains('actual')) $<HTMLButtonElement>('btn-fit').click();
    $<HTMLButtonElement>('btn-layout').hidden = !active;
    this.btnKeyboard.hidden = !(active && touch);
    this.btnGesture.hidden = !(active && touch);
    this.btnGesture.classList.toggle('on', this.gestureMode === 'view');
    this.btnGesture.setAttribute('aria-pressed', String(this.gestureMode === 'view'));
    this.stage.classList.toggle('view-gestures', active && touch && this.gestureMode === 'view');
    this.btnKeyboard.classList.toggle('on', this.keyboardOpen);
    this.keys.hidden = !(active && this.keyboardOpen);
    this.cursorEl.hidden = !(active && touch);
    this.placeCursor();
    this.syncKeyboardInset();
    for (const b of this.keys.querySelectorAll<HTMLButtonElement>('[data-mod]')) {
      const selected = this.stickyMods.has(b.dataset.code!);
      b.classList.toggle('on', selected);
      b.setAttribute('aria-pressed', String(selected));
    }
  }

  private toast(text: string): void {
    this.toastEl.textContent = text;
    this.toastEl.hidden = false;
    clearTimeout(this.toastTimer);
    this.toastTimer = window.setTimeout(() => (this.toastEl.hidden = true), 4000);
  }

  // ---- geometry (stage-local coordinates; the stage may be rotated 90° by the CSS fallback) ----

  private toLocal(clientX: number, clientY: number): { x: number; y: number } {
    if (this.stage.classList.contains('rotated')) return { x: clientY, y: window.innerWidth - clientX };
    return { x: clientX, y: clientY };
  }

  private picture(): Rect {
    return this.view.picture();
  }

  private placeCursor(): void {
    if (this.cursorEl.hidden) return;
    const r = this.picture();
    this.cursorEl.style.transform = `translate(${r.x + this.cursor.x * r.w}px, ${r.y + this.cursor.y * r.h}px)`;
  }

  /** Sends the cursor position, coalesced to one move per animation frame. */
  private queueMove(): void {
    this.lastLocalMove = performance.now();
    this.placeCursor();
    if (this.moveFrame !== undefined) return;
    this.moveFrame = requestAnimationFrame(() => {
      this.moveFrame = undefined;
      this.input({ k: 'move', x: this.cursor.x, y: this.cursor.y });
    });
  }

  private flushMove(): void {
    if (this.moveFrame !== undefined) cancelAnimationFrame(this.moveFrame);
    this.moveFrame = undefined;
    this.input({ k: 'move', x: this.cursor.x, y: this.cursor.y });
  }

  private click(b: MouseButton): void {
    this.flushMove();
    this.input({ k: 'button', b, down: true });
    this.input({ k: 'button', b, down: false });
  }

  private sendWheel(dx: number, dy: number): void {
    this.wheel.x += dx;
    this.wheel.y += dy;
    const ix = Math.trunc(this.wheel.x);
    const iy = Math.trunc(this.wheel.y);
    if (ix === 0 && iy === 0) return;
    this.wheel.x -= ix;
    this.wheel.y -= iy;
    this.input({ k: 'wheel', dx: ix, dy: iy });
  }

  // ---- pointer input ----

  /** Pointer events on UI elements stay local. */
  private isUi(target: EventTarget | null): boolean {
    return target instanceof Element && !!target.closest('.toolbar, .topbar, .stats, .keys, .toast, dialog, #name-form, .overlay:not(.hidden)');
  }

  private bindPointer(): void {
    const stage = this.stage;
    stage.addEventListener('pointerdown', (e) => {
      if (!this.active || this.isUi(e.target)) return;
      // In zoom mode touches belong to the view (zoom.ts).
      if (e.pointerType === 'touch' && !this.touchForwarding) return;
      e.preventDefault();
      if (e.pointerType === 'touch') return this.touchDown(e);
      this.screen.focus({preventScroll:true});
      stage.setPointerCapture(e.pointerId);
      this.mouseMove(e);
      this.flushMove();
      this.input({ k: 'button', b: BUTTONS[e.button] ?? 'left', down: true });
    });
    stage.addEventListener('pointermove', (e) => {
      if (!this.active) return;
      if (e.pointerType === 'touch') return this.touchMove(e);
      if (this.isUi(e.target) && !stage.hasPointerCapture(e.pointerId)) return;
      this.mouseMove(e);
    });
    const up = (e: PointerEvent) => {
      if (!this.active) return;
      if (e.pointerType === 'touch') return this.touchUp(e);
      if (!stage.hasPointerCapture(e.pointerId)) return;
      stage.releasePointerCapture(e.pointerId);
      this.mouseMove(e);
      this.flushMove();
      this.input({ k: 'button', b: BUTTONS[e.button] ?? 'left', down: false });
    };
    stage.addEventListener('pointerup', up);
    stage.addEventListener('pointercancel', (e) => {
      if (e.pointerType === 'touch') this.touchUp(e, true);
      else up(e);
    });
    stage.addEventListener('contextmenu', (e) => {
      if (this.active && !this.isUi(e.target)) e.preventDefault();
    });
    stage.addEventListener(
      'wheel',
      (e) => {
        if (!this.active || this.isUi(e.target)) return;
        e.preventDefault();
        this.sendWheel(wheelUnits(e.deltaX, e.deltaMode), wheelUnits(e.deltaY, e.deltaMode));
      },
      { passive: false },
    );
  }

  private mouseMove(e: PointerEvent): void {
    const p = this.toLocal(e.clientX, e.clientY);
    this.cursor = normalize(p.x, p.y, this.picture());
    this.queueMove();
  }

  private touchDown(e: PointerEvent): void {
    const p = this.toLocal(e.clientX, e.clientY);
    const now = performance.now();
    this.touches.set(e.pointerId, { x: p.x, y: p.y, startX: p.x, startY: p.y, t0: now });
    if (this.touches.size === 1) {
      this.gestureTail = false;
      this.moved = false;
      this.longPressFired = false;
      // A second touch right after a tap starts a drag once it moves (double-tap-and-drag).
      this.tapDragCandidate = now - this.lastTapEnd < DOUBLE_TAP_MS;
      clearTimeout(this.longPressTimer);
      this.longPressTimer = window.setTimeout(() => {
        if (this.touches.size === 1 && !this.moved && !this.dragDown) {
          this.longPressFired = true;
          navigator.vibrate?.(15);
          this.click('right');
        }
      }, LONG_PRESS_MS);
    } else if (this.touches.size === 2) {
      clearTimeout(this.longPressTimer);
      if (this.dragDown) {
        this.input({ k: 'button', b: 'left', down: false });
        this.dragDown = false;
      }
      const c = this.centroid();
      const first = [...this.touches.values()][0];
      this.twoFinger = { cx: c.x, cy: c.y, moved: false, t0: now, landingGap: now - first.t0 };
      this.liftedTravel = 0;
      this.gestureTail = true;
    }
  }

  /**
   * Strict two-finger tap: both fingers landed together, stayed put and lifted quickly, and no
   * scroll just happened (repeated flicks used to read as taps → stray right clicks).
   */
  private isTwoFingerTap(last: Touch, now: number): boolean {
    const g = this.twoFinger!;
    const travel = Math.max(this.twoTapTravel, Math.hypot(last.x - last.startX, last.y - last.startY));
    return (
      !g.moved &&
      g.landingGap <= TWO_TAP_LANDING_MS &&
      now - g.t0 <= TWO_TAP_MAX_MS &&
      travel < TWO_TAP_SLOP_PX &&
      now - this.lastScrollAt > TWO_TAP_AFTER_SCROLL_MS
    );
  }

  /** Largest distance any finger of the current two-finger gesture moved from where it landed. */
  private get twoTapTravel(): number {
    let m = this.liftedTravel;
    for (const t of this.touches.values()) m = Math.max(m, Math.hypot(t.x - t.startX, t.y - t.startY));
    return m;
  }

  private liftedTravel = 0;

  private centroid(): { x: number; y: number } {
    let x = 0;
    let y = 0;
    for (const t of this.touches.values()) {
      x += t.x;
      y += t.y;
    }
    return { x: x / this.touches.size, y: y / this.touches.size };
  }

  private touchMove(e: PointerEvent): void {
    const t = this.touches.get(e.pointerId);
    if (!t) return;
    const p = this.toLocal(e.clientX, e.clientY);
    const dx = p.x - t.x;
    const dy = p.y - t.y;
    t.x = p.x;
    t.y = p.y;

    if (this.touches.size >= 2 && this.twoFinger) {
      const c = this.centroid();
      const sx = c.x - this.twoFinger.cx;
      const sy = c.y - this.twoFinger.cy;
      if (!this.twoFinger.moved && Math.hypot(sx, sy) < TAP_SLOP_PX) return;
      this.twoFinger.moved = true;
      this.twoFinger.cx = c.x;
      this.twoFinger.cy = c.y;
      // Natural scrolling: fingers up → content moves up → wheel "down".
      this.sendWheel(-sx * TOUCH_SCROLL, -sy * TOUCH_SCROLL);
      this.lastScrollAt = performance.now();
      return;
    }
    if (this.gestureTail) return; // one finger of a finished two-finger gesture is still down

    if (!this.moved && Math.hypot(p.x - t.startX, p.y - t.startY) < TAP_SLOP_PX) return;
    if (!this.moved) {
      this.moved = true;
      clearTimeout(this.longPressTimer);
      if (this.tapDragCandidate && !this.dragDown) {
        this.flushMove();
        this.input({ k: 'button', b: 'left', down: true });
        this.dragDown = true;
      }
    }
    const r = this.picture();
    this.cursor = {
      x: clamp01(this.cursor.x + (dx * this.speed) / Math.max(1, r.w)),
      y: clamp01(this.cursor.y + (dy * this.speed) / Math.max(1, r.h)),
    };
    // Zoomed in: the view follows the cursor so it never disappears off screen.
    this.view.ensureVisible(r.x + this.cursor.x * r.w, r.y + this.cursor.y * r.h);
    this.queueMove();
  }

  private touchUp(e: PointerEvent, cancelled = false): void {
    const t = this.touches.get(e.pointerId);
    if (!t) return;
    this.touches.delete(e.pointerId);
    const now = performance.now();

    if (this.twoFinger) {
      this.liftedTravel = Math.max(this.liftedTravel, Math.hypot(t.x - t.startX, t.y - t.startY));
      if (this.touches.size === 0) {
        if (!cancelled && this.isTwoFingerTap(t, now)) this.click('right');
        this.twoFinger = undefined;
      }
      return;
    }
    if (this.gestureTail) return;

    clearTimeout(this.longPressTimer);
    if (this.dragDown) {
      this.flushMove();
      this.input({ k: 'button', b: 'left', down: false });
      this.dragDown = false;
      return;
    }
    if (!cancelled && !this.moved && !this.longPressFired && now - t.t0 < TAP_MAX_MS) {
      this.click('left');
      this.lastTapEnd = now;
    }
  }

  private bindLayout(): void {
    const list = $<HTMLElement>('shortcut-list');
    const input = $<HTMLInputElement>('shortcut-input');
    const slider = $<HTMLInputElement>('touch-speed');
    const error = $<HTMLElement>('shortcut-error');
    let raw: string | null = null;
    try {
      raw = localStorage.getItem('ss.shortcuts');
      const saved = Number(localStorage.getItem('ss.touchSpeed'));
      if (Number.isFinite(saved) && saved >= 0.5 && saved <= 2.5) this.speed = saved;
    } catch { /* preferences are optional */ }
    this.shortcuts = readShortcuts(raw);
    slider.value = String(Math.round(this.speed*100));
    slider.oninput = () => { this.speed = Number(slider.value)/100; try { localStorage.setItem('ss.touchSpeed',String(this.speed)); } catch { /* optional */ } };
    const save = () => { try { localStorage.setItem('ss.shortcuts',JSON.stringify(this.shortcuts)); } catch { /* optional */ } };
    const draw = () => {
      list.replaceChildren();
      for (const name of this.shortcuts) {
        const row = document.createElement('div'), run = document.createElement('button'), remove = document.createElement('button');
        run.type = remove.type = 'button'; run.textContent = name; remove.textContent='Remove'; remove.setAttribute('aria-label', 'Remove '+name);
        run.onclick = () => {
          if (!this.active || this.status?.paused) return;
          const codes=parseChord(name); if (!codes) return;
          for (const event of chordEvents(codes,new Set([...this.stickyMods,...this.heldKeys]))) this.input(event);
          this.toast('Sent '+name);
        };
        remove.onclick = () => { this.shortcuts=this.shortcuts.filter(x=>x!==name); save(); draw(); };
        row.append(run,remove); list.append(row);
      }
    };
    $<HTMLButtonElement>('btn-layout').onclick = () => {
      if (!this.active) return;
      this.heldKeys.clear(); this.stickyMods.clear(); this.input({k:'releaseAll'}); this.render();
      error.textContent=''; draw(); this.layout.showModal();
    };
    $<HTMLButtonElement>('close-layout').onclick=()=>this.layout.close();
    $<HTMLFormElement>('shortcut-form').onsubmit=e=>{
      e.preventDefault(); const name=input.value.trim(); const codes=parseChord(name);
      if (!codes) {error.textContent='Use a chord such as Ctrl+Shift+S or Alt+F4.'; return;}
      if (this.shortcuts.some(x=>parseChord(x)?.join()===codes.join()) || this.shortcuts.length>=8) {error.textContent='Already present or all eight slots are filled.';return;}
      this.shortcuts.push(name); input.value='';error.textContent='';save();draw();
    };
  }

  // ---- hardware keyboard (desktop) ----

  private bindKeyboard(): void {
    const forward = (e: KeyboardEvent, down: boolean) => {
      if (!this.active || !e.code || !this.nameForm.hidden || e.target === this.sink || !!document.querySelector('dialog[open]') || this.layout.open || e.isComposing || e.keyCode === 229) return;
      if (e.target instanceof Element && e.target.closest('input, textarea, select, button, [contenteditable=true], dialog')) return;
      e.preventDefault();
      e.stopPropagation();
      if (down) this.heldKeys.add(e.code);
      else if (!this.heldKeys.delete(e.code)) return;
      this.input({ k: 'key', code: e.code, down });
    };
    window.addEventListener('keydown', (e) => forward(e, true), { capture: true });
    window.addEventListener('keyup', (e) => forward(e, false), { capture: true });
    // Keys held while the page loses focus would otherwise stay down on the sharer.
    const releaseAll = () => {
      if (!this.active) return;
      this.heldKeys.clear();
      this.stickyMods.clear();
      this.input({ k: 'releaseAll' });
      this.render();
    };
    window.addEventListener('blur', releaseAll);
    document.addEventListener('visibilitychange', () => {
      if (document.hidden) releaseAll();
    });
  }

  // ---- soft keyboard (touch) ----

  private setKeyboard(open: boolean): void {
    this.keyboardOpen = open;
    if (open) {
      this.sink.value = SENTINEL;
      this.sink.focus({ preventScroll: true });
    } else {
      this.sink.blur();
      this.releaseSticky();
    }
    this.render();
  }

  private pressKey(code: string): void {
    if (MODIFIERS.has(code)) {
      // Sticky modifier: first tap holds it, second tap (or the next key) releases it.
      if (this.stickyMods.has(code)) {
        this.stickyMods.delete(code);
        this.input({ k: 'key', code, down: false });
      } else {
        this.stickyMods.add(code);
        this.input({ k: 'key', code, down: true });
      }
      this.render();
      return;
    }
    this.input({ k: 'key', code, down: true });
    this.input({ k: 'key', code, down: false });
    this.releaseSticky();
  }

  private releaseSticky(): void {
    if (this.stickyMods.size === 0) return;
    for (const code of this.stickyMods) this.input({ k: 'key', code, down: false });
    this.stickyMods.clear();
    this.render();
  }

  private typeText(text: string): void {
    if (!text) return;
    // With a sticky modifier, a single letter/digit is a shortcut (Ctrl+C), not text.
    if (this.stickyMods.size > 0 && /^[a-z0-9]$/i.test(text)) {
      this.pressKey(/\d/.test(text) ? `Digit${text}` : `Key${text.toUpperCase()}`);
      return;
    }
    this.input({ k: 'text', text });
    this.releaseSticky();
  }

  private resetSink(): void {
    this.sink.value = SENTINEL;
    this.sink.setSelectionRange(SENTINEL.length, SENTINEL.length);
  }

  private bindSoftKeyboard(): void {
    const sink = this.sink;
    sink.addEventListener('beforeinput', (e) => {
      if (!this.active) return;
      // IME composition (Chinese, Japanese, swipe typing…) is sent once it is committed.
      if (e.isComposing || e.inputType === 'insertCompositionText') return;
      switch (e.inputType) {
        case 'insertText':
        case 'insertReplacementText':
          e.preventDefault();
          this.typeText(e.data ?? e.dataTransfer?.getData('text/plain') ?? '');
          break;
        case 'insertLineBreak':
        case 'insertParagraph':
          e.preventDefault();
          this.pressKey('Enter');
          break;
        case 'deleteContentBackward':
        case 'deleteWordBackward':
          e.preventDefault();
          this.pressKey('Backspace');
          break;
        case 'deleteContentForward':
          e.preventDefault();
          this.pressKey('Delete');
          break;
        default:
          break;
      }
    });
    sink.addEventListener('compositionend', (e) => {
      if (this.active) this.typeText(e.data);
      window.setTimeout(() => this.resetSink(), 0);
    });
    sink.addEventListener('input', () => {
      // Anything that slipped through (e.g. paste): keep the sink at its sentinel.
      if (sink.value !== SENTINEL) window.setTimeout(() => this.resetSink(), 0);
    });
    // A hardware keyboard attached to a tablet: real key codes arrive here.
    const hw = (e: KeyboardEvent, down: boolean) => {
      if (!this.active || e.isComposing || e.keyCode === 229 || !e.code || e.key === 'Unidentified') return;
      e.preventDefault();
      if (down) this.heldKeys.add(e.code);
      else if (!this.heldKeys.delete(e.code)) return;
      this.input({ k: 'key', code: e.code, down });
    };
    sink.addEventListener('keydown', (e) => hw(e, true));
    sink.addEventListener('keyup', (e) => hw(e, false));
    sink.addEventListener('blur', () => {
      // The soft keyboard was closed by the system (back gesture, tap elsewhere).
      if (this.keyboardOpen && !this.keys.matches(':hover')) window.setTimeout(() => {
        if (document.activeElement !== sink) {
          this.keyboardOpen = false;
          this.releaseSticky();
          this.render();
        }
      }, 300);
    });

    for (const b of this.keys.querySelectorAll<HTMLButtonElement>('button[data-code]')) {
      // Keep the focus (and the soft keyboard) in the sink while tapping special keys.
      b.addEventListener('pointerdown', (e) => e.preventDefault());
      b.addEventListener('mousedown', (e) => e.preventDefault());
      b.addEventListener('click', () => {
        this.pressKey(b.dataset.code!);
        if (this.keyboardOpen && document.activeElement !== sink) sink.focus({ preventScroll: true });
      });
    }
  }
}
