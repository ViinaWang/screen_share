// End-to-end test of the control key: a viewer presenting the sharer's key (QR image picked from the
// "album", or a scanned link) gets control without approval while nobody controls; while someone
// does, the sharer is asked; a replaced key is rejected and forgotten.
//
// The sharer runs with --control-dry-run (input is logged, never injected). The fixture
// e2e/fixtures/control-key.png was made by the desktop app's own encoder (`qr::png`) and holds
// `http://127.0.0.1:7813/#ck=e2e0e2e0…` (64 hex chars).
//
//   pnpm -C frontend build && cargo build -p ss-core --example share
//   E2E_SHARER=target\debug\examples\share.exe node frontend/e2e/controlkey.mjs

import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright-core';

const root = fileURLToPath(new URL('../../', import.meta.url));
const exe = process.env.E2E_SHARER ?? `${root}target/release/examples/share.exe`;
const port = Number(process.env.E2E_PORT ?? 7813);
const url = `http://127.0.0.1:${port}/`;
const fixture = fileURLToPath(new URL('fixtures/control-key.png', import.meta.url));
const KEY = 'e2e0'.repeat(16);
const OTHER_KEY = 'f00d'.repeat(16);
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
const requests = () => out.split('\n').filter((l) => l.includes('remote control requested')).length;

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
const storedKey = (page) => page.evaluate(() => localStorage.getItem('ss.controlKey'));
const toast = (page) => page.evaluate(() => {
  const t = document.getElementById('toast');
  return t.hidden ? '' : t.textContent;
});
const visible = (page, id) => page.evaluate((id) => !document.getElementById(id).hidden, id);

async function open(browser, path = '') {
  const ctx = await browser.newContext({ viewport: { width: 960, height: 600 } });
  // A name is set already, so a request goes out without the name form.
  await ctx.addInitScript(() => localStorage.setItem('ss.viewerName', `e2e ${Math.random().toString(36).slice(2, 6)}`));
  const page = await ctx.newPage();
  page.on('pageerror', (e) => console.log('page error:', e.message));
  await page.goto(url + path);
  await until(() => page.evaluate(() => window.__viewer.currentPhase === 'live' && !!window.__control.state), 15000);
  return { ctx, page };
}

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

  // No key on the sharer: nothing is offered.
  const A = await open(browser);
  check('no key: keyEnabled false', (await ctl(A.page))?.keyEnabled === false);
  check('no key: key button hidden', !(await visible(A.page, 'btn-key')));

  command(`key ${KEY}`);
  check('key set: keyEnabled true', !!(await until(async () => (await ctl(A.page))?.keyEnabled)));
  await A.page.mouse.move(480, 300);
  check('key set: key button offered', await visible(A.page, 'btn-key'));

  // Album image → control at once, no request reaches the sharer.
  const r0 = requests();
  await A.page.mouse.move(480, 300);
  await A.page.locator('#key-file').setInputFiles(fixture);
  check('key image grants control', (await until(async () => (await ctl(A.page))?.you === 'controller')) === true);
  check('…without asking the sharer', requests() === r0);
  check('key remembered', (await storedKey(A.page)) === KEY);
  check('key button hidden once a key is held', !(await visible(A.page, 'btn-key')));
  check('sharer log says control key', /remote control given to .* \(control key\)/.test(out));

  // Release and ask again: still no prompt (key remembered across requests).
  await clickControl(A.page);
  await until(async () => (await ctl(A.page))?.you === 'none');
  await clickControl(A.page);
  check('again with the remembered key', (await until(async () => (await ctl(A.page))?.you === 'controller')) === true);
  check('…still without asking', requests() === r0);

  // Someone else controls: the key does not take over, the sharer is asked.
  await clickControl(A.page);
  await until(async () => (await ctl(A.page))?.you === 'none');
  const B = await open(browser);
  command(`give ${await viewerId(B.page)}`);
  await until(async () => (await ctl(B.page))?.you === 'controller');
  await clickControl(A.page);
  check('valid key while B controls → pending', (await until(async () => (await ctl(A.page))?.you === 'pending')) === true);
  check('…and the sharer is asked', (await until(() => requests() === r0 + 1)) === true);
  check('B keeps control meanwhile', (await ctl(B.page))?.you === 'controller');
  await clickControl(A.page); // withdraw
  await until(async () => (await ctl(A.page))?.you === 'none');
  command('revoke');
  await until(async () => (await ctl(B.page))?.you === 'none');

  // A new key: the old one is rejected and forgotten.
  command(`key ${OTHER_KEY}`);
  await sleep(300);
  await clickControl(A.page);
  check('old key → badKey notice', !!(await until(async () => (await toast(A.page)).includes('no longer valid'))));
  check('old key forgotten', (await until(async () => (await storedKey(A.page)) === null)) === true);
  check('no control from the old key', (await ctl(A.page))?.you === 'none');
  check('…and no request queued', requests() === r0 + 1);

  // Scanned link (camera): key imported, fragment removed.
  command(`key ${KEY}`);
  const C = await open(browser, `#ck=${KEY}`);
  check('scanned link: key stored', (await storedKey(C.page)) === KEY);
  check('scanned link: key removed from the address', !C.page.url().includes('ck='), C.page.url());
  await clickControl(C.page);
  check('scanned link: control at once', (await until(async () => (await ctl(C.page))?.you === 'controller')) === true);

  // Picture without a QR code.
  await A.page.mouse.move(480, 300);
  const blank = await A.page.screenshot({ clip: { x: 0, y: 0, width: 40, height: 40 } });
  await A.page.locator('#key-file').setInputFiles({ name: 'blank.png', mimeType: 'image/png', buffer: blank });
  check('image without a key → message', !!(await until(async () => (await toast(A.page)).includes('No control key'))));

  // Key disabled: nothing offered any more.
  command('key');
  check('key cleared: keyEnabled false', (await until(async () => (await ctl(A.page))?.keyEnabled === false)) === true);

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
