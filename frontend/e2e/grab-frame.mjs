// Debug helper: node frontend/e2e/grab-frame.mjs <viewer-url> <out.png> [delay-ms]
// Saves one decoded frame of the stream at argv[2] to the PNG path argv[3].
import { chromium } from 'playwright-core';
import { writeFileSync } from 'node:fs';
const b = await chromium.launch({ channel: 'msedge', headless: true });
const p = await b.newPage();
await p.goto(process.argv[2]);
await p.waitForFunction(() => window.__viewer.currentPhase === 'live', null, { timeout: 15000 });
await new Promise(r => setTimeout(r, Number(process.argv[4] ?? 1200)));
const data = await p.evaluate(() => { const v = document.getElementById('video'); const c = document.createElement('canvas'); c.width = v.videoWidth; c.height = v.videoHeight; c.getContext('2d').drawImage(v, 0, 0); return c.toDataURL('image/png'); });
writeFileSync(process.argv[3], Buffer.from(data.split(',')[1], 'base64'));
await b.close();
