// Hosted CI: real browser peer connections/data channels, synthetic consented canvas track, no desktop input.
import assert from 'node:assert/strict';
import { chromium } from 'playwright-core';
const base='http://127.0.0.1:17800';
const browser=await chromium.launch({channel:'chrome',headless:true,args:['--autoplay-policy=no-user-gesture-required']});
const host=await browser.newPage(),view=await browser.newPage();
for(const [label,page] of [['host',host],['viewer',view]])page.on('pageerror',err=>console.log(label,'page error',err.message));
try {
 await host.addInitScript(()=>{navigator.mediaDevices.getDisplayMedia=async()=>{const canvas=document.createElement('canvas');canvas.width=320;canvas.height=180;
   const c=canvas.getContext('2d');let n=0;const draw=()=>{c.fillStyle=n++%2?'#ffc857':'#d27d89';c.fillRect(0,0,320,180);};draw();
   const interval=setInterval(draw,50);const s=canvas.captureStream(20);window.__fixture={s,interval};return s;};});
 await host.goto(base+'/host.html');await host.locator('#token').fill('ci-only-disposable');await host.locator('#start').click();
 await view.goto(base);const peer=host.locator('article').first();await peer.waitFor();assert.equal(await view.locator('video').evaluate(v=>v.srcObject),null);
 await peer.getByRole('button',{name:'Allow viewing'}).click();
 await view.waitForFunction(()=>document.querySelector('video').videoWidth>0);
 assert.equal(await view.locator('#btn-control').isVisible(),false);assert.equal(await view.locator('#btn-exchange').isVisible(),false);
 await peer.getByRole('button',{name:'Enable file/text exchange'}).click();await view.mouse.move(450,300);await view.locator('#btn-exchange').click();const vr=view.locator('#exchange-mount');
 await peer.locator('textarea').fill('hello, 你好');await peer.getByRole('button',{name:'Offer text'}).click();
 await vr.getByRole('button',{name:'Accept offer'}).waitFor();assert.equal(await vr.locator('textarea').inputValue(),'');await vr.getByRole('button',{name:'Accept offer'}).click();
 await view.waitForFunction(()=>document.querySelector('#exchange-mount textarea').value==='hello, 你好');
 await vr.locator('input[type=file]').setInputFiles({name:'fixture.bin',mimeType:'application/octet-stream',buffer:Buffer.alloc(50000,23)});await vr.getByRole('button',{name:'Offer file'}).click();
 await peer.getByRole('button',{name:'Accept offer'}).click();const save=peer.getByRole('link',{name:'Save fixture.bin'});await save.waitFor();
 assert.equal(await save.evaluate(async a=>{const u=new Uint8Array(await (await fetch(a.href)).arrayBuffer());return u.length===50000&&u.every(b=>b===23);}),true);
 await peer.locator('textarea').fill('not accepted');await peer.getByRole('button',{name:'Offer text'}).click();
 await vr.getByRole('button',{name:'Accept offer'}).waitFor();await vr.getByRole('button',{name:'Cancel exchange'}).click();
 await peer.getByText('Other person cancelled.').waitFor();assert.equal(await vr.locator('textarea').inputValue(),'hello, 你好');
 await peer.getByRole('button',{name:'Disable exchange'}).click();await view.waitForFunction(()=>document.querySelector('#btn-exchange').hidden&&!document.querySelector('#exchange-dialog').open);
 await view.waitForFunction(()=>window.__viewer.currentPhase==='live'&&document.querySelector('video').videoWidth>0);
 assert.equal(await peer.locator('section').count(),0);
 await host.locator('#stop').click();await view.waitForFunction(()=>window.__viewer.currentPhase==='idle'||window.__viewer.currentPhase==='offline');
 assert.equal(await host.evaluate(()=>window.__fixture.s.getTracks().every(t=>t.readyState==='ended')),true);console.log('PASS: explicit admission, media, separate exchange consent, text + multi-chunk file, stop.');
} catch(error){
 console.log('Host session:',await host.locator('#status').textContent(),'viewer phases:',await view.locator('#status-text').textContent());
 console.log('Exchange statuses:',await host.locator('section [role=status]').allTextContents(),await view.locator('#exchange-mount [role=status]').allTextContents());
 throw error;
} finally {await browser.close();}
