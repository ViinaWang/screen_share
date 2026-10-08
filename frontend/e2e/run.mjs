// End-to-end test: spawns the headless sharer, drives several Edge viewers with Playwright and
// checks multi-viewer, room-full, join/leave, renegotiation, packet-loss recovery and sharer restart.
//
//   pnpm -C frontend build && cargo build --release -p ss-core --example share
//   pnpm -C frontend e2e                       # all scenarios
//   E2E_SHARER=path\to\share.exe pnpm -C frontend e2e
//
// Uses the installed Microsoft Edge (`channel: 'msedge'`): open-source Chromium builds
// lack H.264, which is the codec this project negotiates.

import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright-core';

const root = fileURLToPath(new URL('../../', import.meta.url));
const exe = process.env.E2E_SHARER ?? `${root}target/release/examples/share.exe`;
const port = Number(process.env.E2E_PORT ?? 7811);
const host = process.env.E2E_HOST; // optional LAN IP for the page URL; default 127.0.0.1
const results = [];
let failures = 0;

function check(name, ok, detail = '') {
  results.push({ name, ok, detail });
  if (!ok) failures++;
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? `  — ${detail}` : ''}`);
}

function startSharer(extra = []) {
  if (!existsSync(exe)) throw new Error(`sharer binary not found: ${exe}`);
  const p = spawn(exe, ['--monitor', '0', '--port', String(port), '--max-width', '1280', '--max-height', '720', ...extra], {
    stdio: ['ignore', 'pipe', 'pipe'],
    env: { ...process.env, RUST_LOG: 'warn' },
  });
  let out = '';
  p.stdout.on('data', (d) => (out += d));
  p.stderr.on('data', (d) => (out += d));
  p.output = () => out;
  return p;
}

async function waitForUrl(p, timeoutMs = 15000) {
  const t0 = Date.now();
  while (Date.now() - t0 < timeoutMs) {
    const m = p.output().match(/viewer: (http\S+)/);
    if (m) return host ? `http://${host}:${port}/` : `http://127.0.0.1:${port}/`;
    if (p.exitCode !== null) throw new Error(`sharer exited:\n${p.output()}`);
    await sleep(100);
  }
  throw new Error(`sharer did not start:\n${p.output()}`);
}

const state = (page) =>
  page.evaluate(async () => {
    const v = window.__viewer;
    const pc = v.peerConnection;
    let framesDecoded = 0;
    let nacks = 0;
    let plis = 0;
    let fps = 0;
    if (pc) {
      const r = await pc.getStats();
      r.forEach((s) => {
        if (s.type === 'inbound-rtp' && s.kind === 'video') {
          framesDecoded = s.framesDecoded ?? 0;
          nacks = s.nackCount ?? 0;
          plis = s.pliCount ?? 0;
          fps = s.framesPerSecond ?? 0;
        }
      });
    }
    return { phase: v.currentPhase, framesDecoded, nacks, plis, fps, latency: v.latency.summary() };
  });

async function waitLive(page, timeoutMs = 10000, minFrames = 10) {
  const t0 = Date.now();
  let s;
  while (Date.now() - t0 < timeoutMs) {
    s = await state(page);
    if (s.phase === 'live' && s.framesDecoded >= minFrames) return { ms: Date.now() - t0, ...s };
    await sleep(50);
  }
  return { ms: -1, ...s };
}

async function openViewer(ctx, url) {
  const page = await ctx.newPage();
  page.on('pageerror', (e) => console.log('page error:', e.message));
  await page.goto(url);
  return page;
}

async function main() {
  const browser = await chromium.launch({
    channel: 'msedge',
    headless: process.env.E2E_HEADED ? false : true,
    args: ['--autoplay-policy=no-user-gesture-required'],
  });
  const ctx = await browser.newContext({ viewport: { width: 960, height: 600 } });

  // ------------------------------------------------------------------ 1. five viewers
  let sharer = startSharer();
  const url = await waitForUrl(sharer);
  console.log(`sharer at ${url}`);
  const pages = [];
  for (let i = 0; i < 5; i++) pages.push(await openViewer(ctx, url));
  const lives = await Promise.all(pages.map((p) => waitLive(p, 15000)));
  lives.forEach((l, i) => check(`viewer ${i + 1} live`, l.ms >= 0, `${l.ms} ms to 10 frames, phase=${l.phase}`));

  // ------------------------------------------------------------------ 2. sixth viewer rejected
  const sixth = await openViewer(ctx, url);
  await sleep(1500);
  const s6 = await sixth.evaluate(() => ({ phase: window.__viewer.currentPhase, text: document.getElementById('overlay-title').textContent }));
  check('6th viewer gets "room full"', s6.phase === 'error' && /full/i.test(s6.text), JSON.stringify(s6));
  await sixth.close();

  // ------------------------------------------------------------------ 3. leave + join mid-stream
  await pages[0].close();
  pages.shift();
  await sleep(300);
  const t0 = Date.now();
  const joiner = await openViewer(ctx, url);
  const jl = await waitLive(joiner, 10000, 1);
  check('viewer joining mid-stream shows video quickly', jl.ms >= 0 && Date.now() - t0 < 3000, `first frame after ${Date.now() - t0} ms (incl. page load)`);
  pages.push(joiner);

  // ------------------------------------------------------------------ 4. renegotiate (ICE restart path)
  await pages[1].evaluate(() => {
    window.__oldPc = window.__viewer.peerConnection;
    window.__viewer.retry();
  });
  const tr = Date.now();
  let renegotiated = false;
  while (Date.now() - tr < 10000) {
    const r = await pages[1].evaluate(async () => {
      const pc = window.__viewer.peerConnection;
      if (!pc || pc === window.__oldPc) return false;
      let frames = 0;
      (await pc.getStats()).forEach((s) => {
        if (s.type === 'inbound-rtp' && s.kind === 'video') frames = s.framesDecoded ?? 0;
      });
      return frames > 0;
    });
    if (r) {
      renegotiated = true;
      break;
    }
    await sleep(20);
  }
  check('viewer renegotiation (new PeerConnection) recovers', renegotiated, `${Date.now() - tr} ms to first frame on the new connection`);

  // ------------------------------------------------------------------ 5. latency report
  await sleep(3000);
  for (const [i, p] of pages.entries()) {
    const s = await state(p);
    const l = s.latency;
    console.log(`  viewer ${i + 1}: fps=${s.fps?.toFixed?.(1)} latency p50=${l?.p50?.toFixed(1)} p95=${l?.p95?.toFixed(1)} ms`);
  }
  const l0 = (await state(pages[0])).latency;
  check('capture→display p95 < 200 ms', l0 && l0.p95 < 200, l0 ? `p50 ${l0.p50.toFixed(1)} ms, p95 ${l0.p95.toFixed(1)} ms` : 'no samples');

  // ------------------------------------------------------------------ 6. sharer restart → auto reconnect
  sharer.kill();
  await sleep(1500);
  const down = await state(pages[0]);
  check('viewers notice sharer going away', down.phase === 'reconnecting' || down.phase === 'offline', down.phase);
  sharer = startSharer();
  await waitForUrl(sharer);
  const back = await Promise.all(pages.map((p) => waitLive(p, 15000, 5)));
  check('all viewers reconnect after sharer restart', back.every((b) => b.ms >= 0), back.map((b) => `${b.ms}ms`).join(', '));

  // ------------------------------------------------------------------ 7. packet loss recovery
  sharer.kill();
  await sleep(500);
  sharer = startSharer(['--sim-loss', '0.05']);
  await waitForUrl(sharer);
  const lossPage = pages[0];
  await waitLive(lossPage, 15000, 5);
  const a = await state(lossPage);
  await sleep(6000);
  const b = await state(lossPage);
  const decoded = b.framesDecoded - a.framesDecoded;
  check(
    '5 % packet loss: NACK/PLI recovery keeps video flowing',
    b.nacks + b.plis > 0 && decoded > 6 * 15,
    `nacks=${b.nacks} plis=${b.plis} frames in 6 s=${decoded}`,
  );

  sharer.kill();
  await browser.close();
  console.log(`\n${results.length - failures}/${results.length} checks passed`);
  process.exit(failures ? 1 : 0);
}

main().catch((e) => {
  console.error(e);
  process.exit(2);
});
