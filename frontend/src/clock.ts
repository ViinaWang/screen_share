import { CELLS, encode } from './barcode';
import { wallNow } from './latency';
import { measureServerOffset } from './servertime';

const canvas = document.getElementById('code') as HTMLCanvasElement;
const msEl = document.getElementById('ms') as HTMLDivElement;
const info = document.getElementById('info') as HTMLParagraphElement;

const HEIGHT = 60;
const ctx = canvas.getContext('2d', { alpha: false })!;

// Cells as wide as possible (max 20 CSS px) while the whole code stays visible.
function layout(): void {
  const cell = Math.max(4, Math.min(20, Math.floor((window.innerWidth - 24) / CELLS)));
  const dpr = window.devicePixelRatio || 1;
  canvas.style.width = `${CELLS * cell}px`;
  canvas.style.height = `${HEIGHT}px`;
  canvas.width = Math.round(CELLS * cell * dpr);
  canvas.height = Math.round(HEIGHT * dpr);
}
layout();
window.addEventListener('resize', layout);

let offset = 0;

async function sync(): Promise<void> {
  try {
    const r = await measureServerOffset();
    offset = r.offset;
    info.textContent = `Clock synced to sharer: offset ${offset.toFixed(1)} ms (±${(r.rtt / 2).toFixed(1)} ms).`;
  } catch {
    info.textContent = 'Could not reach /api/time — using this machine’s clock (fine if it is the sharer).';
  }
}

const pad = (n: number, w = 2) => String(n).padStart(w, '0');

function draw(): void {
  // Timestamp for this paint, in sharer-clock milliseconds.
  const t = wallNow() + offset;
  const bits = encode(Math.floor(t) % 2 ** 32);
  const cw = canvas.width / CELLS;
  ctx.fillStyle = '#fff';
  ctx.fillRect(0, 0, canvas.width, canvas.height);
  ctx.fillStyle = '#000';
  for (let i = 0; i < bits.length; i++) {
    if (bits[i]) ctx.fillRect(Math.round(i * cw), 0, Math.round((i + 1) * cw) - Math.round(i * cw), canvas.height);
  }
  const d = new Date(t);
  msEl.textContent = `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}.${pad(d.getMilliseconds(), 3)}`;
  requestAnimationFrame(draw);
}

void sync();
setInterval(() => void sync(), 30_000);
requestAnimationFrame(draw);
