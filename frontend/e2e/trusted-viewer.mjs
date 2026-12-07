// Synthetic media and input only. Test certificates are confined to this loopback fixture.
import assert from 'node:assert/strict';
import { spawn, execFileSync } from 'node:child_process';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { once } from 'node:events';
import { chromium } from 'playwright-core';
const dir = await mkdtemp(join(tmpdir(),'ss-device-'));
const cert = join(dir,'cert.pem'), key = join(dir,'key.pem');
const port = 17801, url = 'https://127.0.0.1:'+port;
let server, host, browser, out = '';
let serverLog = '';
async function until(fn, seconds=25) {
  const limit=Date.now()+seconds*1000;
  do { const result=await fn(); if(result)return result; await sleep(75); } while(Date.now()<limit);
  throw new Error('Timed out waiting for '+fn.toString());
}
function startHost(control) {
  out = '';
  host = spawn('/usr/bin/python3',['-u','frontend/e2e/native_host_fixture.py'],{env:{...process.env,
    SS_CI_TRUST_DIR:join(dir,'trust'),SS_CI_CONTROL:control?'1':'0',SS_CI_CA:cert,SS_CI_URL:'wss://127.0.0.1:'+port+'/ws'}});
  host.stdout.on('data',b=>out+=b); host.stderr.on('data',b=>out+=b);
  host.stdin.on('error',()=>{});
}
const send = s => host.stdin.write(s+'\n');
const phase = (page,name) => page.waitForFunction(want=>window.__viewer?.currentPhase===want,name,{timeout:35_000});
const role = (page,name) => page.waitForFunction(want=>window.__control?.state?.you===want,name,{timeout:15_000});
const id = page=>page.evaluate(()=>window.__viewer.viewerId);
async function stopHost(){
  const stopped=once(host,'exit');send('stop');await stopped;host=undefined;
}
async function open(){
  const ctx=await browser.newContext();
  await ctx.addInitScript(()=>localStorage.setItem('ss.viewerName','Fixture'));
  const page=await ctx.newPage();
  page.on('pageerror',error=>console.error('viewer page:',error));
  await page.goto(url);await phase(page,'admission');
  // A negotiated empty video m-line is not a captured frame.
  assert.equal(await page.locator('video').evaluate(v=>v.videoWidth),0);
  return page;
}
async function enroll(page,scope) {
  await page.locator('#waiting-device').click();
  await page.locator('#device-create').click();
  const fp = await until(async()=>{const s=await page.locator('#device-fingerprint').textContent();return /^[a-f0-9]{64}$/.test(s)?s:null;});
  const peer=await id(page);
  await until(()=>out.includes('Pair candidate '+peer+' '+fp));
  assert.equal(await page.locator('video').evaluate(v=>v.videoWidth),0);
  send('trust '+peer+' '+scope+' '+'0'.repeat(64));
  await until(()=>out.includes('Compare the full current fingerprint'));
  assert.equal(await page.locator('video').evaluate(v=>v.videoWidth),0);
  send('trust '+peer+' '+scope+' '+fp);
  await phase(page,'live');
  assert.ok(await page.locator('video').evaluate(v=>v.videoWidth>0));
  await page.locator('#device-close').click();
  return fp;
}
async function button(page) {
  await page.mouse.move(450,300);await page.locator('#btn-control').click();
}
try {
  execFileSync('openssl',['req','-x509','-newkey','rsa:2048','-nodes','-days','1','-subj','/CN=127.0.0.1',
    '-addext','subjectAltName=IP:127.0.0.1','-keyout',key,'-out',cert],{stdio:'ignore'});
  const pub=execFileSync('openssl',['x509','-in',cert,'-pubkey','-noout']);
  const der=execFileSync('openssl',['pkey','-pubin','-outform','DER'],{input:pub});
  const {createHash}=await import('node:crypto');
  const spki=createHash('sha256').update(der).digest('base64');
  server=spawn('target/debug/screen-share-signal',['--listen','127.0.0.1:'+port,'--tls-cert',cert,'--tls-key',key],
    {env:{...process.env,SS_PUBLISHER_TOKEN:'ci-only-disposable'}});
  server.stdout.on('data',b=>serverLog+=b);server.stderr.on('data',b=>serverLog+=b);
  await until(()=>serverLog.includes('viewer page:'));
  browser=await chromium.launch({channel:'chrome',headless:true,args:['--ignore-certificate-errors-spki-list='+spki,'--autoplay-policy=no-user-gesture-required']});
  startHost(false);await until(()=>out.includes('SHARING'));
  const a=await open(), b=await open();
  const aKey=await enroll(a,'control');
  await enroll(b,'view');
  const before=await id(a);
  await a.reload();await phase(a,'live');
  assert.notEqual(await id(a),before);
  assert.ok(await a.evaluate(()=>crypto.subtle && window.isSecureContext));
  const stored = await a.evaluate(async()=>{
    const db=await new Promise((res,rej)=>{const r=indexedDB.open('screen-share-device-v1');r.onsuccess=()=>res(r.result);r.onerror=()=>rej(r.error);});
    try {
      const record=await new Promise((res,rej)=>{const r=db.transaction('hosts').objectStore('hosts').getAll();r.onsuccess=()=>res(r.result[0]);r.onerror=()=>rej(r.error);});
      return {extractable:record.privateKey.extractable,keys:Object.keys(localStorage)};
    } finally {db.close();}
  });
  assert.equal(stored.extractable,false);
  assert.equal(stored.keys.some(x=>/trust|private|credential/i.test(x)),false);
  await stopHost();await phase(a,'offline');
  startHost(true);await until(()=>out.includes('SHARING'));
  await phase(a,'live');await phase(b,'live');
  // No control is granted just by reconnecting. The view-only device cannot upgrade itself.
  await role(a,'none');await button(b);await role(b,'pending');
  const bid=await id(b);
  send('approve '+bid);await role(b,'controller');
  await button(a);await role(a,'pending');await role(b,'controller');
  await button(a);await role(a,'none');await button(b);await role(b,'none');
  await button(a);await role(a,'controller');  // no host command
  const aid=await id(a);
  send('trust '+aid+' control '+aKey);
  await until(()=>out.includes('Pairing requires a fresh session'));
  await a.locator('#screen').focus();await a.keyboard.press('z');
  await until(()=>out.includes('Synthetic input: NotifyKeyboardKeycode'));
  send('untrust '+aKey);
  await until(()=>out.includes('Forgot device; affected sessions closed.'));
  await a.waitForFunction(()=>window.__viewer.currentPhase!=='live' || window.__viewer.peerConnection?.connectionState!=='connected');
  await a.reload();await phase(a,'admission');
  assert.equal(await a.locator('video').evaluate(v=>v.videoWidth),0);
  await phase(b,'live');
  // Old invitations do not become a device identity. Existing manual admission remains available.
  const q=await browser.newPage();
  await q.goto(url+'/#ck='+'ab'.repeat(32));
  await phase(q,'admission');
  assert.equal(await q.locator('video').evaluate(v=>v.videoWidth),0);
  const qid=await id(q);send('view '+qid);await phase(q,'live');
  await button(q);await q.locator('#name-card button[type=submit]').click();await role(q,'pending');
  await stopHost();await phase(q,'offline');
  console.log('PASS: HTTPS trust lobby, non-exportable browser key, no media before enrollment, view/control separation, reload + host restart, exclusive controller, active revocation and legacy QR.');
} catch(error) {
  console.error('Synthetic host:',out,'\nLoopback server:',serverLog);throw error;
} finally {
  if(host)host.kill();if(server)server.kill();if(browser)await browser.close();
  await rm(dir,{recursive:true,force:true});
}
