import { describe, it, expect } from 'vitest';
import { localFingerprint, signedData, validChallenge } from './device-trust';
import type { TrustHello, TrustChallenge } from './protocol';

const hello:TrustHello = {t:'trustHello',host:'a'.repeat(32),origin:'https://desk.test',pairing:true,waiting:true};
const message:TrustChallenge={t:'trustChallenge',host:hello.host,origin:hello.origin,peer:'v5',scope:'view',nonce:'b'.repeat(64),dtls:'c'.repeat(64)};
describe('verified native transport',()=>{
  it('requires the current HTTPS origin, host, viewer id and browser transport',()=>{
    const ok = (m:TrustChallenge,o=hello.origin,p='v5',fp:string|undefined=message.dtls) => validChallenge(m,hello,o,p,fp);
    expect(ok(message)).toBe(true);
    expect(ok(message,'http://desk.test')).toBe(false);
    expect(ok({...message,origin:'https://another.test'})).toBe(false);
    expect(ok({...message,host:'d'.repeat(32)})).toBe(false);
    expect(ok(message,hello.origin,'v6')).toBe(false);
    expect(ok(message,hello.origin,'v5','e'.repeat(64))).toBe(false);
    expect(ok({...message,nonce:'short'})).toBe(false);
    const canonical = new TextDecoder().decode(signedData(message));
    expect(JSON.parse(canonical)).toEqual(['screen-share/trust/v1',hello.origin,hello.host,'v5','view',message.nonce,message.dtls]);
  });
  it('requires an unambiguous local SHA-256 SDP fingerprint',()=>{
    const f = Array(32).fill('CC').join(':'), line='a=fingerprint:sha-256 '+f+'\r\n';
    expect(localFingerprint(line+line)).toBe('c'.repeat(64));
    expect(localFingerprint(line+line.replaceAll('CC','11'))).toBeUndefined();
    expect(localFingerprint('')).toBeUndefined();
  });
});
