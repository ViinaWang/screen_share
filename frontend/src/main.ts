import { DeviceTrust } from './device-trust';
import { mountExchange } from './exchange-ui';
import { RemoteControl } from './control';
import type { LatencySummary } from './latency';
import { GlassToGlass } from './measure';
import type { MetaMessage, NativeHostMode, ShareState } from './protocol';
import { type Phase, type UiError, ViewerSession } from './session';
import { ViewZoom } from './zoom';
import type { StatsDigest } from './stats';

const $ = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;

const stage = $<HTMLElement>('stage');
const video = $<HTMLVideoElement>('video');
const audio = $<HTMLAudioElement>('audio');
const overlay = $<HTMLDivElement>('overlay');
const spinner = $<HTMLDivElement>('spinner');
const oTitle = $<HTMLHeadingElement>('overlay-title');
const oDetail = $<HTMLParagraphElement>('overlay-detail');
const oHint = $<HTMLParagraphElement>('overlay-hint');
const retryBtn = $<HTMLButtonElement>('retry');
const statusPill = $<HTMLSpanElement>('status');
const statusText = $<HTMLSpanElement>('status-text');
const titleEl = $<HTMLSpanElement>('title');
const latencyBadge = $<HTMLSpanElement>('latency-badge');
const statsPanel = $<HTMLElement>('stats');
const statsBody = $<HTMLTableSectionElement>('stats-body');
const btnAudio = $<HTMLButtonElement>('btn-audio');
const btnFit = $<HTMLButtonElement>('btn-fit');
const btnStats = $<HTMLButtonElement>('btn-stats');
const btnFullscreen = $<HTMLButtonElement>('btn-fullscreen');
const btnRotate = $<HTMLButtonElement>('btn-rotate');

const params = new URLSearchParams(location.search);
let encoderInfo = '';
const g2g = params.has('measure') ? new GlassToGlass() : undefined;

const PHASE_TEXT: Record<Phase, string> = {
  connecting: 'Connecting',
  offline: 'Sharer offline',
  idle: 'Not sharing',
  admission: 'Waiting for approval',
  negotiating: 'Starting stream',
  live: 'Live',
  paused: 'Paused',
  reconnecting: 'Reconnecting',
  error: 'Error',
};

function describe(phase: Phase, share?: ShareState): { title: string; detail?: string; busy: boolean } {
  switch (phase) {
    case 'connecting':
      return { title: 'Connecting to the sharer…', busy: true };
    case 'offline':
      return { title: 'The sharer is not connected', detail: 'This page will update automatically.', busy: false };
    case 'idle':
      return {
        title: 'Waiting for the sharer to start sharing…',
        detail: share?.detail ? `Last share ended: ${share.detail}` : undefined,
        busy: true,
      };
    case 'admission':
      return { title: 'Waiting for viewing permission', detail: 'Compare the ID above with the host. No screen frames are being sent.', busy: false };
    case 'negotiating':
      return { title: 'Starting the stream…', detail: share?.title, busy: true };
    case 'paused':
      return { title: 'Sharing paused', detail: share?.detail ?? share?.title, busy: false };
    case 'reconnecting':
      return { title: 'Reconnecting…', busy: true };
    case 'error':
      return { title: 'Something went wrong', busy: false };
    case 'live':
      return { title: '', busy: false };
  }
}

let retryCountdown: number | undefined;

function renderPhase(phase: Phase, info: { share?: ShareState; error?: UiError; retryInMs?: number }): void {
  if (phase === 'offline' || phase === 'idle' || phase === 'reconnecting') {
    video.srcObject = audio.srcObject = null;
  }
  const viewerId=session.viewerId; $('viewer-id').textContent=viewerId?'ID: '+viewerId:'';
  statusPill.dataset.phase = phase;
  statusText.textContent = PHASE_TEXT[phase];
  titleEl.textContent = info.share?.title ?? '';
  document.title = info.share?.title ? `${info.share.title} – Screen Share` : 'Screen Share';

  // "paused" keeps the last frame visible underneath a translucent card.
  const showOverlay = phase !== 'live';
  overlay.classList.toggle('hidden', !showOverlay);
  const d = describe(phase, info.share);
  spinner.classList.toggle('off', !d.busy);
  oTitle.textContent = info.error?.title ?? d.title;
  oDetail.textContent = info.error?.detail ?? d.detail ?? '';
  oHint.textContent = info.error?.hint ?? '';
  retryBtn.hidden = !(phase === 'error' || phase === 'reconnecting');

  clearInterval(retryCountdown);
  if (info.retryInMs !== undefined && info.retryInMs > 0) {
    const until = performance.now() + info.retryInMs;
    const base = oDetail.textContent;
    const tick = () => {
      const s = Math.max(0, Math.ceil((until - performance.now()) / 1000));
      oDetail.textContent = `${base ? `${base} — ` : ''}retrying in ${s}s`;
      if (s === 0) clearInterval(retryCountdown);
    };
    tick();
    retryCountdown = window.setInterval(tick, 250);
  }
}

const nativeModeButton = $<HTMLButtonElement>('native-mode');
const nativeModeDialog = $<HTMLDialogElement>('native-mode-dialog');
nativeModeButton.onclick = () => nativeModeDialog.showModal();
$<HTMLButtonElement>('native-mode-close').onclick = () => nativeModeDialog.close();

function renderNativeMode(mode?: NativeHostMode): void {
  const entries: Record<NativeHostMode, [string, string]> = {
    'hyprland-view': ['View only', 'The Hyprland host is sharing through the screen picker. This build has no verified lock-safe keyboard or pointer backend for Hyprland. Files and text can still be exchanged if the host enables Exchange for you.'],
    'view-exchange': ['View only', 'Keyboard and pointer control are off in this share. Files and text can be exchanged if the host enables Exchange for you.'],
    'portal-control': ['Control available', 'The host enabled keyboard and pointer in the system picker. You still need separate control permission. Another controller cannot be displaced. File and text exchange is off in this mode.'],
    'view-only': ['View only', 'The host cannot grant keyboard or pointer control in this share.'],
  };
  const label = mode && Object.hasOwn(entries, mode) ? entries[mode] : undefined;
  nativeModeButton.hidden = !label;
  if (!label) {
    if (nativeModeDialog.open) nativeModeDialog.close();
    return;
  }
  const [title, detail] = label;
  nativeModeButton.textContent = title;
  $('native-mode-title').textContent = title;
  $('native-mode-detail').textContent = detail;
}

const exchangeDialog=$<HTMLDialogElement>('exchange-dialog'), exchangeButton=$<HTMLButtonElement>('btn-exchange');
let disposeExchange:(()=>void)|undefined;
exchangeButton.onclick=()=>exchangeDialog.showModal();
$<HTMLButtonElement>('close-exchange').onclick=()=>exchangeDialog.close();
const session = new ViewerSession({
  exchange(channel){
    disposeExchange?.();disposeExchange=undefined;exchangeButton.hidden=!channel;
    if(!channel){if(exchangeDialog.open)exchangeDialog.close();return;}
    disposeExchange=mountExchange($('exchange-mount'),channel,'host');
    showControls();
  },
  phase: renderPhase,
  videoStream(stream) {
    video.srcObject = stream;
    void video.play().catch(() => undefined);
  },
  audioStream(stream) {
    audio.srcObject = stream;
    audio
      .play()
      .then(() => (btnAudio.hidden = true))
      .catch(() => (btnAudio.hidden = false)); // autoplay with sound blocked until a click
  },
  meta(msg: MetaMessage) {
    if (msg.t === 'trustHello') void device.connected(msg);
    else if (msg.t === 'trustChallenge') void device.challenge(msg);
    else if (msg.t === 'trustState') {
      device.state(msg);
      if (msg.state === 'revoked' || msg.state === 'expired') {
        control.onChannel(false); device.cancelControl();
        video.srcObject = audio.srcObject = null;
      }
    }
    else if (msg.t === 'control') {
      device.controlStatus(msg.you);
      renderNativeMode(msg.nativeMode);
    }
    if (msg.t === 'info') encoderInfo = `${msg.encoder} @ ${msg.fps} fps`;
    control.onMeta(msg);
  },
  metaChannel(open) {
    if (!open) { device.reset(); renderNativeMode(); }
    control.onChannel(open);
  },
});
// Touch gestures on the picture: zoom/pan + tap for the toolbar, unless they control the sharer.
const view = new ViewZoom({
  active: () => !control.touchForwarding,
  tap: () => toggleControls(),
});
const device = new DeviceTrust(req => session.sendMeta(req), () => session.viewerId ?? '',
  () => session.peerConnection?.localDescription?.sdp ?? '', () => session.retry());
const control = new RemoteControl((req) => {
  if (req.t === 'controlRequest') device.controlRequest();
  if (req.t === 'controlCancel' || req.t === 'controlRelease') device.cancelControl();
  return session.sendMeta(req);
}, view);

// ---- per-frame callback: liveness + latency correlation ----
function onFrame(_now: number, meta: VideoFrameCallbackMetadata): void {
  session.onFramePresented(meta);
  g2g?.onFrame(video, performance.timeOrigin + meta.expectedDisplayTime);
  video.requestVideoFrameCallback(onFrame);
}
if ('requestVideoFrameCallback' in HTMLVideoElement.prototype) {
  video.requestVideoFrameCallback(onFrame);
} else {
  // Fallback: treat timeupdate as frame liveness (no latency measurement).
  video.addEventListener('timeupdate', () =>
    session.onFramePresented({ expectedDisplayTime: performance.now() } as VideoFrameCallbackMetadata),
  );
}

// ---- controls ----
retryBtn.onclick = () => session.retry();
btnAudio.onclick = () => {
  audio.muted = false;
  void audio.play().then(() => (btnAudio.hidden = true));
};
const toggleFit = () => {
  const fit = stage.classList.toggle('fit');
  stage.classList.toggle('actual', !fit);
  btnFit.textContent = fit ? 'Fit' : '1:1';
};
btnFit.onclick = toggleFit;
const toggleStats = () => {
  statsPanel.hidden = !statsPanel.hidden;
  btnStats.classList.toggle('on', !statsPanel.hidden);
};
btnStats.onclick = toggleStats;
// iPhone Safari has no element Fullscreen API (only a prefixed one on iPad, and the native video player).
type WebkitDocument = Document & { webkitFullscreenEnabled?: boolean; webkitFullscreenElement?: Element | null; webkitExitFullscreen?: () => void };
type WebkitElement = HTMLElement & { webkitRequestFullscreen?: () => void };
type WebkitVideo = HTMLVideoElement & { webkitEnterFullscreen?: () => void; webkitSupportsFullscreen?: boolean };
const wdoc = document as WebkitDocument;
const fullscreenElement = () => document.fullscreenElement ?? wdoc.webkitFullscreenElement ?? null;
const toggleFullscreen = () => {
  if (fullscreenElement()) {
    if (document.exitFullscreen) void document.exitFullscreen().catch(() => undefined);
    else wdoc.webkitExitFullscreen?.();
  } else if (document.fullscreenEnabled) {
    void stage
      .requestFullscreen()
      .then(() => {
        // Phones: rotate to match a landscape share (Android Chrome; no-op elsewhere).
        if (video.videoWidth > video.videoHeight) {
          const o = screen.orientation as ScreenOrientation & { lock?: (o: string) => Promise<void> };
          return o.lock?.('landscape');
        }
      })
      .catch(() => undefined);
  } else if (wdoc.webkitFullscreenEnabled) {
    (stage as WebkitElement).webkitRequestFullscreen?.();
  } else {
    (video as WebkitVideo).webkitEnterFullscreen?.();
  }
};
const fullscreenSupported =
  document.fullscreenEnabled || !!wdoc.webkitFullscreenEnabled || typeof (video as WebkitVideo).webkitEnterFullscreen === 'function';
btnFullscreen.hidden = !fullscreenSupported;
const syncFullscreenLabel = () => (btnFullscreen.textContent = fullscreenElement() ? 'Exit fullscreen' : 'Fullscreen');
document.addEventListener('fullscreenchange', syncFullscreenLabel);
document.addEventListener('webkitfullscreenchange', syncFullscreenLabel);
btnFullscreen.onclick = toggleFullscreen;
// While controlling, double-clicks belong to the shared screen.
// On touch screens double-tap zooms (zoom.ts); the browser's synthetic dblclick is ignored.
video.ondblclick = () => {
  if (!control.active && performance.now() - view.lastTouchAt > 1000) toggleFullscreen();
};

// ---- landscape / portrait switch (touch devices) ----
// Android Chrome can lock the real screen orientation, but only in fullscreen. Everywhere else
// (iPhone/iPad Safari, Firefox) the stage is rotated 90° with CSS (.rotated) instead.
const coarsePointer = matchMedia('(pointer: coarse)');
const syncRotateButton = () => (btnRotate.hidden = !coarsePointer.matches);
coarsePointer.addEventListener('change', syncRotateButton);
syncRotateButton();
const landscapeQuery = matchMedia('(orientation: landscape)');
const isLandscape = () => landscapeQuery.matches;
const toggleRotation = async () => {
  if (stage.classList.contains('rotated')) {
    stage.classList.remove('rotated');
    return;
  }
  const o = screen.orientation as (ScreenOrientation & { lock?: (o: string) => Promise<void> }) | undefined;
  try {
    const lock = o?.lock;
    if (!lock || !document.fullscreenEnabled) throw new Error('orientation lock unsupported');
    const native = (async () => {
      if (!document.fullscreenElement) await stage.requestFullscreen();
      await lock.call(o, isLandscape() ? 'portrait' : 'landscape');
    })();
    // Some embedded browsers / WebViews never settle these promises.
    const timeout = new Promise<never>((_, reject) => setTimeout(() => reject(new Error('timeout')), 1500));
    await Promise.race([native, timeout]);
  } catch {
    stage.classList.add('rotated');
  }
};
btnRotate.onclick = () => void toggleRotation();
// Turning the phone by hand while the CSS rotation is active would rotate the picture twice.
// (The CSS rotation itself does not change the viewport orientation, so this only fires on a real turn.)
landscapeQuery.addEventListener('change', () => stage.classList.remove('rotated'));

// ---- touch screens: tap to show / hide the toolbar (mouse users get :hover) ----
// Width of the toolbar, for the strip reserved next to the picture in landscape (style.css).
const toolbarEl = document.querySelector<HTMLElement>('.toolbar')!;
new ResizeObserver(() => stage.style.setProperty('--toolbar-w', `${toolbarEl.offsetWidth}px`)).observe(toolbarEl);

const CONTROLS_IDLE_MS = 3000;
let controlsHideTimer: number | undefined;
let controlsShownAt = 0;
const showControls = () => {
  if (!stage.classList.contains('controls')) controlsShownAt = performance.now();
  stage.classList.add('controls');
  clearTimeout(controlsHideTimer);
  controlsHideTimer = window.setTimeout(hideControls, CONTROLS_IDLE_MS);
};
const hideControls = () => {
  clearTimeout(controlsHideTimer);
  stage.classList.remove('controls');
};
function toggleControls(): void {
  if (stage.classList.contains('controls') && performance.now() - controlsShownAt > 400) hideControls();
  else showControls();
}
// Keep the toolbar up while it is being used.
stage.addEventListener('pointerup', (e) => {
  if (e.pointerType !== 'mouse' && (e.target as Element).closest('.toolbar, .stats, .card')) showControls();
});
window.addEventListener('keydown', (e) => {
  // While controlling, keys go to the shared screen (control.ts stops them before they get here).
  if (control.active || e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement) return;
  if (e.key === 's' || e.key === 'S') toggleStats();
  else if (e.key === 'f' || e.key === 'F') toggleFit();
});
if (params.has('stats')) toggleStats();

// ---- stats ----
const fmt = (v: number | undefined, digits = 0, unit = '') =>
  v === undefined || Number.isNaN(v) ? '–' : `${v.toFixed(digits)}${unit}`;

function renderStats(d: StatsDigest, l: LatencySummary | undefined): void {
  const rows: [string, string][] = [];
  const section = (name: string) => rows.push([`§${name}`, '']);
  section('Latency (capture → display)');
  rows.push(['p50 / p95', l ? `${fmt(l.p50, 0, ' ms')} / ${fmt(l.p95, 0, ' ms')}` : '– (waiting for clock sync)']);
  if (l) {
    rows.push(['min / max', `${fmt(l.min, 0)} / ${fmt(l.max, 0)} ms`]);
    rows.push(['encode', fmt(l.encode, 1, ' ms')]);
    rows.push(['network + sync', fmt(l.network, 1, ' ms')]);
    rows.push(['jitter buf + decode + render', fmt(l.receiver, 1, ' ms')]);
    rows.push(['clock sync RTT', fmt(l.syncRttMs, 1, ' ms')]);
  }
  section('Video');
  rows.push(['resolution', d.width ? `${d.width}×${d.height}` : '–']);
  rows.push(['fps', fmt(d.fps, 1)]);
  rows.push(['bitrate', fmt(d.kbps, 0, ' kbps')]);
  rows.push(['codec', d.codec ?? '–']);
  rows.push(['decoder', d.decoder ?? '–']);
  rows.push(['sharer encoder', encoderInfo || '–']);
  rows.push(['jitter buffer', fmt(d.jitterBufferMs, 1, ' ms')]);
  rows.push(['decode', fmt(d.decodeMs, 1, ' ms/frame')]);
  rows.push(['processing', fmt(d.processingMs, 1, ' ms/frame')]);
  section('Network');
  rows.push(['loss', `${fmt(d.lossPct, 2, ' %')} (total ${d.packetsLost ?? '–'})`]);
  rows.push(['NACK / PLI / FIR', `${d.nacks ?? '–'} / ${d.plis ?? '–'} / ${d.firs ?? '–'}`]);
  rows.push(['freezes / dropped', `${d.freezes ?? '–'} / ${d.framesDropped ?? '–'}`]);
  rows.push(['RTT', fmt(d.rttMs, 1, ' ms')]);
  rows.push(['local', d.localCandidate ?? '–']);
  rows.push(['remote', d.remoteCandidate ?? '–']);
  if (d.audioKbps !== undefined) {
    section('Audio');
    rows.push(['bitrate', fmt(d.audioKbps, 0, ' kbps')]);
    rows.push(['jitter buffer', fmt(d.audioJitterBufferMs, 1, ' ms')]);
  }
  statsBody.replaceChildren(
    ...rows.map(([k, v]) => {
      const tr = document.createElement('tr');
      const th = document.createElement('th');
      if (k.startsWith('§')) {
        tr.className = 'section';
        th.colSpan = 2;
        th.textContent = k.slice(1);
        tr.append(th);
      } else {
        th.textContent = k;
        const td = document.createElement('td');
        td.textContent = v;
        tr.append(th, td);
      }
      return tr;
    }),
  );
}

setInterval(async () => {
  const pc = session.peerConnection;
  const l = session.latency.summary();
  const g = g2g?.summary();
  if (g && session.currentPhase === 'live') {
    latencyBadge.hidden = false;
    latencyBadge.textContent = `glass-to-glass ${Math.round(g.p50)} ms (p95 ${Math.round(g.p95)}, n=${g.n})`;
  } else if (l && session.currentPhase === 'live') {
    latencyBadge.hidden = false;
    latencyBadge.textContent = `${Math.round(l.p50)} ms`;
  } else {
    latencyBadge.hidden = true;
  }
  if (!pc || statsPanel.hidden) return;
  try {
    renderStats(await session.stats.sample(pc), l);
  } catch {
    /* pc closed meanwhile */
  }
}, 1000);

// Exposed for automated tests (Playwright) and debugging from the console.
(window as unknown as { __viewer: ViewerSession; __g2g?: GlassToGlass }).__viewer = session;
(window as unknown as { __g2g?: GlassToGlass }).__g2g = g2g;
(window as unknown as { __control: RemoteControl }).__control = control;
(window as unknown as { __view: ViewZoom }).__view = view;

session.start();
