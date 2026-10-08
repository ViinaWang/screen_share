// The sharer's control key: a viewer presenting it gets remote control without approval while
// nobody else controls. The sharer hands it out as a QR image whose text is the viewer link with
// the key in the fragment (`http://host:port/#ck=<64 hex>`), so the same image works picked from a
// photo album (decoded here) and scanned with a phone camera (opens the page, see takeKeyFromHash).

import { CONTROL_KEY_HEX_LEN } from './protocol';

export const KEY_STORAGE = 'ss.controlKey';

const KEY_RE = new RegExp(`^[0-9a-f]{${CONTROL_KEY_HEX_LEN}}$`);

/** The control key in a QR text: a viewer link with `#ck=<key>`, or a bare key. */
export function parseKey(text: string): string | undefined {
  const t = text.trim();
  const bare = t.toLowerCase();
  if (KEY_RE.test(bare)) return bare;
  const hash = t.indexOf('#');
  if (hash < 0) return undefined;
  const k = new URLSearchParams(t.slice(hash + 1)).get('ck')?.toLowerCase();
  return k && KEY_RE.test(k) ? k : undefined;
}

/** `hash` without the `ck` parameter (other fragment parameters are kept). */
export function stripKey(hash: string): string {
  const p = new URLSearchParams(hash.replace(/^#/, ''));
  p.delete('ck');
  const rest = p.toString();
  return rest ? `#${rest}` : '';
}

/**
 * Takes a key from the page address (QR scanned with a camera) and removes it from the address bar
 * and the history entry. Returns the key, if there was a valid one.
 */
export function takeKeyFromHash(): string | undefined {
  const { hash, pathname, search } = window.location;
  if (!/[#&]ck=/.test(hash)) return undefined;
  const key = parseKey(hash);
  history.replaceState(history.state, '', pathname + search + stripKey(hash));
  return key;
}

interface DetectedBarcode {
  rawValue: string;
}
interface BarcodeDetectorLike {
  detect(source: ImageBitmapSource): Promise<DetectedBarcode[]>;
}
declare const BarcodeDetector:
  | { new (opts: { formats: string[] }): BarcodeDetectorLike; getSupportedFormats(): Promise<string[]> }
  | undefined;

/** Largest side the image is scaled to before decoding (camera photos are huge). */
const MAX_SIDE = 1600;

/** Finds the control key in a picture (e.g. a QR image from the photo album). */
export async function decodeImage(file: Blob): Promise<string | undefined> {
  const bitmap = await createImageBitmap(file);
  try {
    // Native detector where available (Android Chrome); jsQR elsewhere (desktop Windows, iOS).
    if (typeof BarcodeDetector !== 'undefined' && (await BarcodeDetector.getSupportedFormats()).includes('qr_code')) {
      const found = await new BarcodeDetector({ formats: ['qr_code'] }).detect(bitmap);
      for (const b of found) {
        const k = parseKey(b.rawValue);
        if (k) return k;
      }
    }
    const scale = Math.min(1, MAX_SIDE / Math.max(bitmap.width, bitmap.height));
    const w = Math.max(1, Math.round(bitmap.width * scale));
    const h = Math.max(1, Math.round(bitmap.height * scale));
    const canvas = document.createElement('canvas');
    canvas.width = w;
    canvas.height = h;
    const ctx = canvas.getContext('2d', { willReadFrequently: true });
    if (!ctx) return undefined;
    ctx.drawImage(bitmap, 0, 0, w, h);
    const { default: jsQR } = await import('jsqr');
    const img = ctx.getImageData(0, 0, w, h);
    const code = jsQR(img.data, w, h, { inversionAttempts: 'attemptBoth' });
    return code ? parseKey(code.data) : undefined;
  } finally {
    bitmap.close();
  }
}
