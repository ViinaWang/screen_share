// End-to-end test of remote control: request / approve / deny / cooldown / handover / release /
// give / revoke / controller leaving, desktop mouse+keyboard and touch (tap, soft keyboard).
//
// The sharer runs with --control-dry-run: input is logged, never injected, so the test does not
// move the real mouse. Media sockets are bound to 127.0.0.1 only.
//
//   pnpm -C frontend build && cargo build -p ss-core --example share
//   E2E_SHARER=target\debug\examples\share.exe node frontend/e2e/control.mjs

import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright-core';

const root = fileURLToPath(new URL('../../', import.meta.url));
const exe = process.env.E2E_SHARER ?? `${root}target/release/examples/share.exe`;
const port = Number(process.env.E2E_PORT ?? 7812);
const url = `http://127.0.0.1:${port}/`;
let failures = 0;

function check(name, ok, detail = '') {
  if (!ok) failures++;
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? `  — ${detail}` : ''}`);
}

if (!existsSync(exe)) throw new Error(`sharer binary not found: ${exe}`);
const sharer = spawn(
  exe,
  ['--monitor', '0', '--port', String(port), '--ip', '127.0.0.1', '--max-width', '1280', '--max-height', '720', '--audio', 'off', '--control-dry-run'],
  { stdio: ['pipe', 'pipe', 'pipe'], env: { ...process.env, RUST_LOG: 'info,str0m=warn,dimpl=warn' } },
);
let out = '';
sharer.stdout.on('data', (d) => (out += d));
sharer.stderr.on('data', (d) => (out += d));
const command = (line) => sharer.stdin.write(`${line}\n`);
const inputLog = () => out.split('\n').filter((l) => l.includes('remote input (dry run'));

async function until(fn, timeoutMs = 5000) {
  const t0 = Date.now();
  let v;
  while (Date.now() - t0 < timeoutMs) {
    v = await fn();
    if (v) return v;
    await sleep(50);
  }
  return v;
}

const ctl = (page) => page.evaluate(() => window.__control.state ?? null);
const viewerId = (page) => page.evaluate(() => window.__viewer.viewerId);
const badge = (page) => page.evaluate(() => {
  const b = document.getElementById('control-badge');
  return b.hidden ? '' : b.textContent;
});

async function open(browser, opts = {}) {
  const ctx = await browser.newContext({ viewport: { width: 960, height: 600 }, ...opts });
  const page = await ctx.newPage();
  page.on('pageerror', (e) => console.log('page error:', e.message));
  await page.goto(url);
  const live = await until(() => page.evaluate(() => window.__viewer.currentPhase === 'live' && !!window.__control.state), 15000);
  return { ctx, page, live };
}

/** Clicks the toolbar control button the way a mouse user would (hover reveals the toolbar). */
async function clickControl(page) {
  await page.mouse.move(480, 300);
  await page.locator('#btn-control').click();
}

async function main() {
  const t0 = Date.now();
  while (!/viewer: http/.test(out)) {
    if (sharer.exitCode !== null || Date.now() - t0 > 15000) throw new Error(`sharer did not start:\n${out}`);
    await sleep(100);
  }
  const browser = await chromium.launch({ channel: 'msedge', headless: !process.env.E2E_HEADED });

  const A = await open(browser);
  const B = await open(browser);
  check('two viewers live with control state', A.live && B.live);
  const s0 = await ctl(A.page);
  check('control available for a screen share', s0?.available === true && s0.you === 'none', JSON.stringify(s0));
  const [idA, idB] = [await viewerId(A.page), await viewerId(B.page)];

  // ---- A asks: the name form appears first ----
  await clickControl(A.page);
  check('name form shown on first request', await A.page.isVisible('#name-form'));
  await A.page.fill('#name-input', 'Alice');
  await A.page.click('#name-card button[type=submit]');
  check('A pending', (await until(async () => (await ctl(A.page))?.you === 'pending')) === true);
  check('sharer notified of the request', await until(() => /ControlRequest \{ viewer_id: "[^"]+", name: Some\("Alice"\)/.test(out)), 'expected ControlRequest event with the name');
  check('A badge says waiting', /Waiting for approval/.test(await badge(A.page)));

  // ---- sharer approves A ----
  command(`approve ${idA}`);
  const sA = await until(async () => {
    const s = await ctl(A.page);
    return s?.you === 'controller' ? s : null;
  });
  check('A controller after approval', !!sA, JSON.stringify(sA));
  check('B sees "Controlled by Alice"', (await until(async () => /Controlled by Alice/.test(await badge(B.page)))) === true);
  check('A button says release', (await A.page.textContent('#btn-control')) === 'Release');

  // ---- A's mouse and keyboard reach the sharer ----
  const before = inputLog().length;
  const box = await A.page.locator('#video').boundingBox();
  await A.page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await A.page.mouse.down();
  await A.page.mouse.up();
  await A.page.keyboard.press('KeyS'); // would toggle stats when not controlling
  await A.page.mouse.wheel(0, 100);
  await until(() => inputLog().slice(before).some((l) => l.includes('Wheel')));
  const log = inputLog().slice(before).join('\n');
  const m = log.match(/Move \{ x: ([\d.]+), y: ([\d.]+) \}/);
  const centre = !!m && Math.abs(Number(m[1]) - 0.5) < 0.01 && Math.abs(Number(m[2]) - 0.5) < 0.01;
  check('pointer at the picture centre maps to ~(0.5, 0.5)', centre, m?.[0]);
  check('left click forwarded', /Button \{ b: Left, down: true \}/.test(log) && /Button \{ b: Left, down: false \}/.test(log));
  check('key forwarded by code', /Key \{ code: "KeyS", down: true \}/.test(log) && /Key \{ code: "KeyS", down: false \}/.test(log));
  check('wheel forwarded (120 per notch)', /Wheel \{ dx: 0, dy: 120 \}/.test(log), log.split('\n').find((l) => l.includes('Wheel')));
  check('viewer shortcuts off while controlling', await A.page.evaluate(() => document.getElementById('stats').hidden));

  // ---- B asks, gets denied, cooldown ----
  await clickControl(B.page);
  await B.page.fill('#name-input', 'Bob');
  await B.page.click('#name-card button[type=submit]');
  await until(async () => (await ctl(B.page))?.you === 'pending');
  command(`deny ${idB}`);
  const sB = await until(async () => {
    const s = await ctl(B.page);
    return s?.notice?.kind === 'denied' ? s : null;
  });
  check('B denied with 3 s cooldown', sB?.you === 'none' && sB.notice.retryAfterMs === 3000, JSON.stringify(sB));
  check('B request button disabled during cooldown', await B.page.evaluate(() => document.getElementById('btn-control').disabled));
  await B.page.evaluate(() => window.__viewer.sendMeta({ t: 'controlRequest' }));
  const tooSoon = await until(async () => (await ctl(B.page))?.notice?.kind === 'tooSoon');
  check('asking again too soon is refused', tooSoon === true);
  await sleep(3100);
  check('B request button enabled again', !(await B.page.evaluate(() => document.getElementById('btn-control').disabled)));
  await clickControl(B.page); // name is remembered now: no form
  check('B pending again after cooldown', (await until(async () => (await ctl(B.page))?.you === 'pending')) === true);
  check('A still controls while B waits', (await ctl(A.page))?.you === 'controller');

  // ---- approve B: A is revoked first, then B granted ----
  const oldGrant = (await ctl(A.page)).grant;
  command(`approve ${idB}`);
  const sA2 = await until(async () => {
    const s = await ctl(A.page);
    return s?.notice?.kind === 'transferred' ? s : null;
  });
  check('A told control went to Bob', sA2?.you === 'none' && sA2.notice.to === 'Bob', JSON.stringify(sA2));
  const sB2 = await ctl(B.page);
  check('B controller', sB2?.you === 'controller' && sB2.notice?.kind === 'granted', JSON.stringify(sB2));
  // Stale input from A (old grant) is dropped; B's input goes through.
  await A.page.evaluate((g) => window.__viewer.sendMeta({ t: 'input', g, e: { k: 'text', text: 'stale' } }), oldGrant);
  await B.page.evaluate((g) => window.__viewer.sendMeta({ t: 'input', g, e: { k: 'text', text: 'fresh' } }), sB2.grant);
  await until(() => inputLog().some((l) => l.includes('fresh')));
  check('input with an outdated grant is dropped', !inputLog().some((l) => l.includes('stale')));
  check('controller input accepted', inputLog().some((l) => l.includes('fresh')));

  // ---- B releases; sharer gives A control directly, then revokes ----
  await clickControl(B.page);
  check('B released', (await until(async () => (await ctl(B.page))?.you === 'none' && !(await ctl(A.page))?.controller)) === true);
  command(`give ${idA}`);
  check('give: A controller without a request', (await until(async () => (await ctl(A.page))?.you === 'controller')) === true);
  command('revoke');
  const sA3 = await until(async () => {
    const s = await ctl(A.page);
    return s?.notice?.kind === 'revoked' ? s : null;
  });
  check('revoke: A told the sharer took control back', sA3?.you === 'none', JSON.stringify(sA3));

  // ---- controller leaving ends control for everybody ----
  command(`give ${idB}`);
  await until(async () => (await ctl(A.page))?.controller === 'Bob');
  await B.ctx.close();
  check('controller leaving clears "Controlled by"', (await until(async () => (await badge(A.page)) === '')) === true);

  // ---- touch viewer: touchpad tap, soft keyboard text ----
  const T = await open(browser, { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });
  await T.page.evaluate(() => localStorage.setItem('ss.viewerName', 'Phone'));
  await T.page.evaluate(() => window.__viewer.sendMeta({ t: 'hello', name: 'Phone' }));
  const idT = await viewerId(T.page);
  command(`give ${idT}`);
  await until(async () => (await ctl(T.page))?.you === 'controller');
  await sleep(400); // toolbar fade-in
  const ui = await T.page.evaluate(() => ({
    cursor: !document.getElementById('remote-cursor').hidden,
    keyboard: !document.getElementById('btn-keyboard').hidden,
    pinned: getComputedStyle(document.querySelector('.toolbar')).opacity === '1',
    touchAction: getComputedStyle(document.getElementById('screen')).touchAction,
  }));
  check('touch controller UI (cursor, keyboard button, pinned toolbar, no browser gestures)',
    ui.cursor && ui.keyboard && ui.pinned && ui.touchAction === 'none', JSON.stringify(ui));
  const n0 = inputLog().length;
  await T.page.touchscreen.tap(195, 300);
  await until(() => inputLog().slice(n0).some((l) => l.includes('down: false')));
  const tapLog = inputLog().slice(n0).join('\n');
  check('tap = left click at the touchpad cursor', /Button \{ b: Left, down: true \}/.test(tapLog) && /Button \{ b: Left, down: false \}/.test(tapLog), tapLog);
  await T.page.locator('#btn-keyboard').tap();
  check('keyboard opens the key strip', await T.page.isVisible('#keys'));
  await T.page.keyboard.insertText('你好');
  check('soft-keyboard text sent as Unicode', !!(await until(() => inputLog().some((l) => l.includes('Text { text: "你好" }')))));
  const n1 = inputLog().length;
  await T.page.locator('#keys [data-code="ControlLeft"]').tap();
  await T.page.keyboard.insertText('c');
  await until(() => inputLog().slice(n1).some((l) => l.includes('ControlLeft", down: false')));
  const ctrlC = inputLog().slice(n1).map((l) => l.replace(/.*e=/, '')).join(' | ');
  check('sticky Ctrl + typed "c" = Ctrl+C', /ControlLeft", down: true.*KeyC", down: true.*KeyC", down: false.*ControlLeft", down: false/.test(ctrlC), ctrlC);

  await T.ctx.close();

  // ---- phone in landscape: reserved rail, zoom, gesture mode, two-finger gestures ----
  const L = await open(browser, { viewport: { width: 844, height: 390 }, isMobile: true, hasTouch: true });
  const geo = () =>
    L.page.evaluate(() => {
      const v = document.getElementById('video');
      const s = document.getElementById('screen').getBoundingClientRect();
      const tb = document.querySelector('.toolbar').getBoundingClientRect();
      const m = new DOMMatrix(getComputedStyle(v).transform === 'none' ? undefined : getComputedStyle(v).transform);
      const scale = m.a;
      const fit = Math.min(s.width / v.videoWidth, s.height / v.videoHeight);
      const pw = v.videoWidth * fit * scale;
      const ph = v.videoHeight * fit * scale;
      return { screenRight: s.right, screenH: s.height, toolbarLeft: tb.left, pw, ph, scale };
    });
  const g0 = await geo();
  check('landscape: toolbar rail does not cover the picture', g0.toolbarLeft >= g0.screenRight, JSON.stringify(g0));
  check('landscape: picture uses the full height', Math.abs(g0.ph - g0.screenH) < 1, JSON.stringify(g0));
  const cdp = await L.ctx.newCDPSession(L.page);
  const touch = (type, points) => cdp.send('Input.dispatchTouchEvent', { type, touchPoints: points.map(([x, y], id) => ({ x, y, id })) });
  const twoFinger = async (from, to, steps, msPerStep) => {
    await touch('touchStart', from);
    for (let i = 1; i <= steps; i++) {
      await touch('touchMove', from.map(([x, y], k) => [x + ((to[k][0] - x) * i) / steps, y + ((to[k][1] - y) * i) / steps]));
      await sleep(msPerStep);
    }
    await touch('touchEnd', []);
  };
  // Raw touch events: page.touchscreen.tap() round trips can exceed the double-tap window.
  const doubleTap = async (x, y) => {
    for (let i = 0; i < 2; i++) {
      await touch('touchStart', [[x, y]]);
      await touch('touchEnd', []);
      if (i === 0) await sleep(60);
    }
    await sleep(400);
  };
  // Watching (not controlling): double-tap fills, double-tap again resets, pinch zooms.
  await doubleTap(350, 200);
  const g1 = await geo();
  check('double-tap fills the screen (picture as wide as the area)', g1.scale > 1.05 && g1.pw >= 713 - 1, JSON.stringify(g1));
  await doubleTap(350, 200);
  check('second double-tap returns to the whole picture', (await geo()).scale === 1);
  await twoFinger([[300, 200], [400, 200]], [[200, 200], [500, 200]], 8, 16);
  await sleep(100);
  const g2 = await geo();
  check('pinch zooms the picture', g2.scale > 2.5 && g2.scale < 3.5, `scale ${g2.scale.toFixed(2)} (fingers 100 → 300 px)`);

  // Controlling: zoom stays; gestures go to the sharer, or to the view in zoom mode.
  const idL = await viewerId(L.page);
  command(`give ${idL}`);
  await until(async () => (await ctl(L.page))?.you === 'controller');
  await sleep(300);
  const n2 = inputLog().length;
  await twoFinger([[300, 150], [380, 150]], [[300, 260], [380, 260]], 10, 30); // two-finger scroll
  await sleep(700);
  const scrollLog = inputLog().slice(n2).join('\n');
  check('two-finger scroll sends wheel', /Wheel \{ dx: 0, dy: -\d+ \}/.test(scrollLog), scrollLog.split('\n').find((l) => l.includes('Wheel')));
  check('two-finger scroll does not right-click', !/Right/.test(scrollLog));
  const n3 = inputLog().length;
  await twoFinger([[300, 200], [380, 200]], [[301, 200], [381, 201]], 1, 0); // quick two-finger tap
  await sleep(300);
  check('quick two-finger tap = right click', /Button \{ b: Right, down: true \}/.test(inputLog().slice(n3).join('\n')));
  const n4 = inputLog().length;
  await twoFinger([[300, 200], [380, 200]], [[260, 200], [420, 200]], 4, 20); // fingers spread, centroid still
  await sleep(300);
  check('pinch-like spread while controlling is not a right click', !/Right/.test(inputLog().slice(n4).join('\n')));

  await L.page.locator('#btn-gesture').tap();
  check('zoom mode toggle shown and pressed', (await L.page.getAttribute('#btn-gesture', 'aria-pressed')) === 'true');
  const n5 = inputLog().length;
  const before5 = (await geo()).scale;
  await twoFinger([[300, 200], [400, 200]], [[250, 200], [450, 200]], 8, 16);
  await L.page.touchscreen.tap(350, 200);
  await sleep(500);
  check('zoom mode: pinch zooms the view', (await geo()).scale > before5 * 1.3);
  check('zoom mode: gestures are not sent to the sharer', inputLog().length === n5, inputLog().slice(n5).join('\n'));
  await L.page.locator('#btn-gesture').tap();
  const n6 = inputLog().length;
  await L.page.touchscreen.tap(350, 200);
  await sleep(300);
  check('pointer mode again: tap clicks', /Button \{ b: Left, down: true \}/.test(inputLog().slice(n6).join('\n')));

  await browser.close();
  sharer.kill();
  console.log(failures ? `\n${failures} check(s) failed` : '\nall checks passed');
  process.exit(failures ? 1 : 0);
}

main().catch((e) => {
  console.error(e);
  console.error(out.split('\n').slice(-30).join('\n'));
  sharer.kill();
  process.exit(1);
});
