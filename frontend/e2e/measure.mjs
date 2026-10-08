// Glass-to-glass measurement helper: opens the viewer with ?measure in Edge and prints the
// barcode-based latency for N seconds. clock.html must be visible on the shared screen/window.
//   node frontend/e2e/measure.mjs [url] [seconds]
import { setTimeout as sleep } from 'node:timers/promises';
import { chromium } from 'playwright-core';

const url = process.argv[2] ?? 'http://127.0.0.1:7800/';
const seconds = Number(process.argv[3] ?? 15);
const browser = await chromium.launch({ channel: 'msedge', headless: !process.env.E2E_HEADED });
const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
await page.goto(`${url}${url.includes('?') ? '&' : '?'}measure`);
for (let i = 0; i < seconds; i++) {
  await sleep(1000);
  const r = await page.evaluate(() => ({
    phase: window.__viewer.currentPhase,
    g2g: window.__g2g?.summary(),
    decoded: window.__g2g?.decoded,
    misses: window.__g2g?.misses,
    capture: window.__viewer.latency.summary(),
  }));
  const g = r.g2g;
  console.log(
    `[${i + 1}s] ${r.phase}  glass-to-glass p50=${g?.p50 ?? '–'} p95=${g?.p95 ?? '–'} min=${g?.min ?? '–'} n=${g?.n ?? 0} ` +
      `(decoded ${r.decoded}, misses ${r.misses})  capture→display p50=${r.capture?.p50?.toFixed(1) ?? '–'}`,
  );
}
await browser.close();
