// Renders the app icon SVGs into the Windows .ico files embedded into screen-share.exe.
// The outputs are committed, so a normal build needs neither this script nor a browser.
//
//   node scripts/make-icons.mjs
//
// Sources (crates/ss-app/assets/icon/):
//   app.svg        32 px and up
//   app-small.svg  16–24 px (pixel-aligned at 16 px)
// Outputs:
//   app.ico   the application icon (Explorer, taskbar, title bar, idle tray icon)
//   live.ico  the same with a red "live" dot, used in the tray while sharing
//
// Uses Microsoft Edge through the frontend's playwright-core. Sizes below 256 px are stored as
// 32-bit BMP (understood by every Windows API), 256 px as PNG (the format Explorer expects there).

import { readFileSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const dir = `${root}crates/ss-app/assets/icon/`;
const { chromium } = createRequire(`${root}frontend/package.json`)('playwright-core');

const SIZES = [16, 20, 24, 32, 40, 48, 64, 256];
const SMALL_MAX = 24;

const large = readFileSync(`${dir}app.svg`, 'utf8');
const small = readFileSync(`${dir}app-small.svg`, 'utf8');

/** Adds the "live" dot (white ring, red centre) in the top-right corner of a square viewBox. */
function withLiveDot(svg) {
  const side = Number(/viewBox="0 0 (\d+) \d+"/.exec(svg)[1]);
  const k = side / 32;
  const dot = `<circle cx="${25.5 * k}" cy="${6.5 * k}" r="${6.5 * k}" fill="#fff"/>` +
    `<circle cx="${25.5 * k}" cy="${6.5 * k}" r="${4.5 * k}" fill="#F43F5E"/>`;
  return svg.replace(/<\/svg>\s*$/, `${dot}</svg>\n`);
}

const browser = await chromium.launch({ channel: 'msedge' });
const page = await browser.newPage();

/** Rasterises `svg` at `n`×`n`: straight (not premultiplied) RGBA and a PNG. */
async function render(svg, n) {
  const url = `data:image/svg+xml;base64,${Buffer.from(svg).toString('base64')}`;
  const { rgba, png } = await page.evaluate(
    async ({ url, n }) => {
      const img = new Image();
      img.src = url;
      await img.decode();
      const c = document.createElement('canvas');
      c.width = c.height = n;
      const ctx = c.getContext('2d');
      ctx.drawImage(img, 0, 0, n, n);
      return { rgba: Array.from(ctx.getImageData(0, 0, n, n).data), png: c.toDataURL('image/png').split(',')[1] };
    },
    { url, n },
  );
  return { rgba: Buffer.from(rgba), png: Buffer.from(png, 'base64') };
}

/** One icon image as BITMAPINFOHEADER + bottom-up BGRA rows + an all-zero AND mask. */
function bmp(rgba, n) {
  const header = Buffer.alloc(40);
  header.writeUInt32LE(40, 0);
  header.writeInt32LE(n, 4);
  header.writeInt32LE(n * 2, 8); // XOR + AND mask
  header.writeUInt16LE(1, 12);
  header.writeUInt16LE(32, 14);
  const pixels = Buffer.alloc(n * n * 4);
  for (let y = 0; y < n; y++) {
    for (let x = 0; x < n; x++) {
      const s = (y * n + x) * 4;
      const d = ((n - 1 - y) * n + x) * 4;
      pixels[d] = rgba[s + 2];
      pixels[d + 1] = rgba[s + 1];
      pixels[d + 2] = rgba[s];
      pixels[d + 3] = rgba[s + 3];
    }
  }
  const mask = Buffer.alloc(Math.ceil(n / 32) * 4 * n);
  return Buffer.concat([header, pixels, mask]);
}

function ico(images) {
  const head = Buffer.alloc(6 + 16 * images.length);
  head.writeUInt16LE(0, 0);
  head.writeUInt16LE(1, 2);
  head.writeUInt16LE(images.length, 4);
  let offset = head.length;
  images.forEach(({ n, data }, i) => {
    const e = 6 + i * 16;
    head.writeUInt8(n >= 256 ? 0 : n, e);
    head.writeUInt8(n >= 256 ? 0 : n, e + 1);
    head.writeUInt16LE(1, e + 4);
    head.writeUInt16LE(32, e + 6);
    head.writeUInt32LE(data.length, e + 8);
    head.writeUInt32LE(offset, e + 12);
    offset += data.length;
  });
  return Buffer.concat([head, ...images.map((i) => i.data)]);
}

async function build(name, largeSvg, smallSvg) {
  const images = [];
  for (const n of SIZES) {
    const { rgba, png } = await render(n <= SMALL_MAX ? smallSvg : largeSvg, n);
    images.push({ n, data: n >= 256 ? png : bmp(rgba, n) });
  }
  const out = ico(images);
  writeFileSync(`${dir}${name}`, out);
  console.log(`${name}: ${SIZES.join(', ')} px, ${out.length} bytes`);
}

try {
  await build('app.ico', large, small);
  await build('live.ico', withLiveDot(large), withLiveDot(small));
} finally {
  await browser.close();
}
