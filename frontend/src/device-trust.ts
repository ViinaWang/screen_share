/** WebCrypto proof of possession for the native host. Never creates a key on arrival. */
import type { TrustChallenge, TrustHello, TrustState, MetaRequest } from './protocol';

const hex = (bytes: ArrayBuffer) => Array.from(new Uint8Array(bytes), x => x.toString(16).padStart(2, '0')).join('');
export function localFingerprint(sdp: string): string | undefined {
  const all = new Set(Array.from(sdp.matchAll(/^a=fingerprint:sha-256 ((?:[0-9a-f]{2}:){31}[0-9a-f]{2})\r?$/gim),
    m => m[1].replaceAll(':','').toLowerCase()));
  return all.size === 1 ? [...all][0] : undefined;
}
export function validChallenge(m: TrustChallenge, hello: TrustHello, origin: string, peer: string, dtls: string | undefined): boolean {
  return !!dtls && origin.startsWith('https://') && m.origin === origin && m.origin === hello.origin &&
    m.host === hello.host && /^[a-f0-9]{32}$/.test(m.host) && m.peer === peer &&
    (m.scope === 'view' || m.scope === 'control') && /^[a-f0-9]{64}$/.test(m.nonce) && m.dtls === dtls;
}
export function signedData(m: TrustChallenge): Uint8Array<ArrayBuffer> {
  return new TextEncoder().encode(JSON.stringify(['screen-share/trust/v1', m.origin, m.host, m.peer, m.scope, m.nonce, m.dtls]));
}

type Device = { privateKey: CryptoKey; public: string; fingerprint: string };
const dbName = 'screen-share-device-v1';
function openKeys(): Promise<IDBDatabase> {
  return new Promise((resolve,reject) => {
    const r = indexedDB.open(dbName, 1);
    r.onupgradeneeded = () => r.result.createObjectStore('hosts');
    r.onsuccess = () => resolve(r.result);
    r.onerror = r.onblocked = () => reject(new Error('Device storage unavailable'));
  });
}
async function entry<T>(mode: IDBTransactionMode, action: (s: IDBObjectStore) => IDBRequest<T>): Promise<T> {
  const db = await openKeys();
  try {
    return await new Promise<T>((resolve,reject) => {
      const tx = db.transaction('hosts',mode);
      const request = action(tx.objectStore('hosts'));
      tx.oncomplete = () => resolve(request.result);
      tx.onabort = tx.onerror = () => reject(tx.error ?? new Error('Device storage unavailable'));
    });
  } finally { db.close(); }
}
async function existing(host: string): Promise<Device | undefined> {
  const value: Device | undefined = await entry('readonly', s => s.get(host));
  if (value && (value.privateKey.extractable || !/^04[a-f0-9]{128}$/.test(value.public)))
    throw new Error('Invalid stored device');
  return value;
}
async function create(host: string): Promise<Device> {
  const pair = await crypto.subtle.generateKey({name:'ECDSA',namedCurve:'P-256'}, false, ['sign','verify']);
  const raw = await crypto.subtle.exportKey('raw',pair.publicKey);
  const d = { privateKey:pair.privateKey, public:hex(raw), fingerprint:hex(await crypto.subtle.digest('SHA-256',raw)) };
  try { await entry('readwrite', s => s.add(d,host)); }
  catch (err) { const winner = await existing(host); if (winner) return winner; throw err; }
  return d;
}

export class DeviceTrust {
  private hello?: TrustHello;
  private key?: Device;
  private generation = 0;
  private pendingUntil = 0;
  private controlling = false;
  private busy = false;
  private paired = false;
  private button = document.querySelector<HTMLButtonElement>('#btn-device')!;
  private dialog = document.querySelector<HTMLDialogElement>('#device-dialog')!;
  private action = document.querySelector<HTMLButtonElement>('#device-create')!;
  private forget = document.querySelector<HTMLButtonElement>('#device-forget')!;
  private info = document.querySelector<HTMLElement>('#device-info')!;
  private fingerprint = document.querySelector<HTMLElement>('#device-fingerprint')!;
  private waitingButton = document.querySelector<HTMLButtonElement>('#waiting-device')!;
  constructor(private readonly send: (req: MetaRequest) => boolean, private readonly id: () => string,
              private readonly sdp: () => string, private readonly retry: () => void) {
    this.button.onclick = this.waitingButton.onclick = () => this.dialog.showModal();
    document.querySelector<HTMLButtonElement>('#device-close')!.onclick = () => this.dialog.close();
    this.action.onclick = () => void this.pair();
    this.forget.onclick = () => void this.remove();
  }
  private get supported(): boolean {
    return window.top === window && window.isSecureContext && location.protocol === 'https:' &&
      !!window.crypto?.subtle && typeof indexedDB !== 'undefined';
  }
  reset(): void {
    ++this.generation;
    this.hello = this.key = undefined;
    this.pendingUntil = 0; this.controlling = false; this.busy = false; this.paired = false;
    this.waitingButton.hidden = this.button.hidden = true;
    this.fingerprint.textContent = '';
    if (this.dialog.open) this.dialog.close();
  }
  controlRequest(): void { this.pendingUntil = Date.now()+35_000; }
  cancelControl(): void { this.pendingUntil = 0; this.controlling = false; }
  controlStatus(role: string): void { this.controlling = role === 'controller'; }
  private draw(text: string): void {
    this.info.textContent = text;
    this.fingerprint.textContent = this.key?.fingerprint ?? '';
    this.action.hidden = this.paired || !this.supported || !this.hello?.pairing;
    this.action.disabled = this.busy;
    this.action.textContent = this.key ? 'Show pairing request again' : 'Pair this browser';
    this.forget.hidden = !this.key;
  }
  async connected(m: TrustHello): Promise<void> {
    this.reset();
    const generation = this.generation;
    this.hello = m;
    this.button.hidden = false; this.waitingButton.hidden = !m.waiting;
    if (!this.supported || m.origin !== location.origin || !/^[a-f0-9]{32}$/.test(m.host)) {
      this.action.hidden = this.forget.hidden = true;
      this.info.textContent = 'Device trust requires the matching HTTPS site, a top-level tab and browser key storage. Ask the host for one-time admission.';
      return;
    }
    this.busy = true; this.draw('Checking this browser for a previously paired device…');
    try {
      const key = await existing(m.host);
      if (generation !== this.generation) return;
      this.key = key;
      this.busy = false;
      this.draw(key ? 'Verifying this browser with the host…' : m.pairing ?
        'Pair only a browser profile you control. The host must compare the fingerprint and choose viewing or viewing plus control.' :
        'This browser is not paired. The host can admit it once, or start a separate no-control session for pairing.');
      if (key) this.send({t:'trustStart'});
    } catch { if (generation === this.generation) { this.busy = false; this.draw('Browser key storage is unavailable. One-time admission still works.'); } }
  }
  state(m: TrustState): void {
    this.paired = m.state === 'trusted-view' || m.state === 'trusted-control';
    this.waitingButton.hidden = !m.waiting;
    const text: Record<string,string> = {
      'unpaired':'Compare the complete fingerprint below with the host. No permission has been granted.',
      'pairing-off':'This browser is not paired. Enrollment is disabled during control sessions.',
      'trusted-view':'Trusted for viewing. Control still needs separate host approval.',
      'trusted-control':'Trusted for viewing and eligible for control when the host enables it. Use Control to request it.',
      'manual':'The host admitted you for this connection only.',
      'revoked':'The host removed this trusted device.', 'expired':'The device session expired; reconnect to verify again.',
      'unavailable':'The secure transport could not be verified. Ask for one-time admission.',
    };
    this.draw(text[m.state] ?? 'Ask the host about this connection.');
  }
  private async pair(): Promise<void> {
    if (!this.hello?.pairing || this.busy || !this.supported || this.hello.origin !== location.origin) return;
    const generation = this.generation; this.busy = true;
    try {
      const key = this.key ?? await create(this.hello.host);
      if (generation !== this.generation) return;
      this.key = key;
      this.send({t:'trustStart'});
      this.draw('Compare the full fingerprint with the host. Only the host can approve permission.');
    } catch { if (generation === this.generation) this.draw('Could not save a non-exportable key. Ask for one-time admission.'); }
    finally { if (generation === this.generation) { this.busy = false; this.action.disabled = false; } }
  }
  private async remove(): Promise<void> {
    if (!this.hello || !this.key || this.busy) return;
    const generation = this.generation;
    this.busy = true;
    try {
      await entry('readwrite', s => s.delete(this.hello!.host));
      if (generation !== this.generation) return;
      this.reset(); this.retry();
    } catch { if (generation === this.generation) { this.busy = false; this.draw('Could not remove the key. Ask the host to revoke it.'); } }
  }
  async challenge(m: TrustChallenge): Promise<void> {
    const key = this.key, hello = this.hello, generation = this.generation;
    if (!key || !hello || !this.supported || !validChallenge(m,hello,location.origin,this.id(),localFingerprint(this.sdp()))) return;
    if (m.scope === 'control' && !this.controlling && this.pendingUntil < Date.now()) return;
    try {
      // Another tab may have removed this device since we loaded it. A cached
      // CryptoKey must not silently renew after clearing site data.
      const saved = await existing(hello.host);
      if (generation !== this.generation || !saved || saved.fingerprint !== key.fingerprint) return;
      const sig = hex(await crypto.subtle.sign({name:'ECDSA',hash:'SHA-256'},key.privateKey,signedData(m)));
      if (generation !== this.generation || key !== this.key) return;
      this.send({t:'trustProof', scope:m.scope, nonce:m.nonce, public:key.public, sig});
    } catch { if (generation === this.generation) this.draw('This browser could not sign the host challenge.'); }
  }
}
