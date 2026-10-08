// Automated glass-to-glass latency measurement (one machine):
//   1. screen-share-signal serves clock.html (+ /api/time) on :7900
//   2. an Edge window renders clock.html (occlusion throttling disabled so it keeps painting)
//   3. the CLI sharer captures that window and streams it on :7811
//   4. a headless Edge viewer opens ?measure, decodes the barcode from the received video
//      and compares it with the moment the frame is presented.
//
//   cargo build --release -p ss-signal -p ss-core --example share   (after pnpm -C frontend build)
//   node frontend/e2e/glass.mjs [seconds] [-- extra sharer args, e.g. --encoder sw]
import { spawn } from 'node:child_process';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright-core';

const root = fileURLToPath(new URL('../../', import.meta.url));
const seconds = Number(process.argv[2] ?? 20);
const extra = process.argv.includes('--') ? process.argv.slice(process.argv.indexOf('--') + 1) : [];
const procs = [];
const run = (exe, args) => {
  const p = spawn(exe, args, { stdio: 'ignore', env: { ...process.env, RUST_LOG: 'warn' } });
  procs.push(p);
  return p;
};

try {
  run(`${root}target/release/screen-share-signal.exe`, ['--listen', '127.0.0.1:7900']);
  await sleep(800);

  const clockBrowser = await chromium.launch({
    channel: 'msedge',
    headless: false,
    args: [
      '--disable-backgrounding-occluded-windows',
      '--disable-renderer-backgrounding',
      '--disable-background-timer-throttling',
      '--window-size=1100,500',
      '--window-position=40,40',
    ],
  });
  const clock = await clockBrowser.newPage({ viewport: null });
  await clock.goto('http://127.0.0.1:7900/clock.html');
  await sleep(1500);

  run(`${root}target/release/examples/share.exe`, ['--window', 'Latency test pattern', '--port', '7811', '--audio', 'off', ...extra]);
  await sleep(2000);

  const viewerBrowser = await chromium.launch({ channel: 'msedge', headless: true });
  const viewer = await viewerBrowser.newPage({ viewport: { width: 1280, height: 720 } });
  await viewer.goto('http://127.0.0.1:7811/?measure');

  let last;
  for (let i = 0; i < seconds; i++) {
    await sleep(1000);
    last = await viewer.evaluate(() => ({
      phase: window.__viewer.currentPhase,
      g: window.__g2g?.summary(),
      decoded: window.__g2g?.decoded,
      misses: window.__g2g?.misses,
      c: window.__viewer.latency.summary(),
    }));
    const g = last.g;
    console.log(
      `[${String(i + 1).padStart(2)}s] ${last.phase.padEnd(11)} glass-to-glass p50=${g?.p50 ?? '–'} p95=${g?.p95 ?? '–'} min=${g?.min ?? '–'} n=${g?.n ?? 0}` +
        `  | capture→display p50=${last.c?.p50?.toFixed(1) ?? '–'} p95=${last.c?.p95?.toFixed(1) ?? '–'}  (decoded ${last.decoded}, misses ${last.misses})`,
    );
  }
  console.log('\nRESULT', JSON.stringify({ glassToGlass: last?.g, captureToDisplay: last?.c }));
  await viewerBrowser.close();
  await clockBrowser.close();
} finally {
  for (const p of procs) p.kill();
}
