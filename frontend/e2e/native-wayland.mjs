// Hosted CI: Chromium inspecting a native aiortc publisher with a synthetic video track.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdtemp, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { chromium } from 'playwright-core';

const dir=await mkdtemp(join(tmpdir(),'screen-share-wayland-'));
const textPath=join(dir,'outgoing text.txt'), filePath=join(dir,'received fixture.bin');
const greeting='From the terminal, 你好\nSecond line\n';
await writeFile(textPath,greeting);
const host=spawn('/usr/bin/python3',['-u','frontend/e2e/native_host_fixture.py'],{stdio:['pipe','pipe','pipe'],env:{...process.env,SS_CI_HYPRLAND:'1'}});
let output='', stderr='';
host.stdout.on('data',b=>{output+=b;});
host.stderr.on('data',b=>{stderr+=b;});
host.stdin.on('error',()=>{}); // The Python entry point may already have terminated during failure cleanup.
const send=command=>host.stdin.write(command+'\n');
async function line(pattern, since=0){
    const deadline=Date.now()+20_000;
    do{
        const m=output.slice(since).match(pattern);
        if(m)return m;
        if(host.exitCode!==null)break;
        await delay(40);
    }while(Date.now()<deadline);
    throw Error('Native terminal did not report '+pattern);
}
let browser;
try {
    await line(/SHARING/);
    browser=await chromium.launch({channel:'chrome',headless:true,args:['--autoplay-policy=no-user-gesture-required']});
    const view=await browser.newPage();
    view.on('pageerror',err=>console.log('viewer page error',err.message));
    await view.goto('http://127.0.0.1:17800');
    const [,id]=await line(/Viewer ([a-zA-Z0-9_-]+) waiting/);
    assert.equal(await view.locator('video').evaluate(v=>v.srcObject),null);
    send('view '+id);
    await view.waitForFunction(()=>document.querySelector('video').videoWidth>0,{},{timeout:30_000});
    assert.equal(await view.locator('#btn-control').isVisible(),false);
    await view.locator('#native-mode').click();
    const mode=view.getByRole('dialog',{name:'View only'});
    assert.match(await mode.textContent(),/no verified lock-safe keyboard or pointer backend for Hyprland/);
    await mode.getByRole('button',{name:'Close'}).click();
    assert.equal(await view.locator('#btn-exchange').isVisible(),false);
    const mark=output.length;
    send('exchange-on '+id);
    await line(/Exchange is ready/,mark);
    await view.mouse.move(450,300);
    await view.locator('#btn-exchange').click();
    const exchange=view.locator('#exchange-mount');
    send('send-text '+id+' "'+textPath+'"');
    const accept=exchange.getByRole('button',{name:'Accept offer'});
    await accept.waitFor();
    assert.equal(await exchange.locator('textarea').inputValue(),'');
    await accept.click();
    await view.waitForFunction(value=>document.querySelector('#exchange-mount textarea').value===value,greeting);
    await line(/Recipient confirmed receipt/);
    const fixture=Buffer.alloc(50_000,137);
    await exchange.locator('input[type=file]').setInputFiles({
        name:'fixture.bin',mimeType:'application/octet-stream',buffer:fixture,
    });
    const begin=output.length;
    await exchange.getByRole('button',{name:'Offer file'}).click();
    const [,offer]=await line(/Incoming file.*Offer ID: ([a-f0-9-]{36})/,begin);
    send('accept '+id+' '+offer);
    await line(/ready to save, not written/,begin);
    await assert.rejects(stat(filePath),{code:'ENOENT'});
    send('save '+id+' '+offer+' "'+filePath+'"');
    await line(/Saved to the local path/,begin);
    assert.deepEqual(await readFile(filePath),fixture);
    send('exchange-off '+id);
    await view.waitForFunction(()=>document.querySelector('#btn-exchange').hidden&&!document.querySelector('#exchange-dialog').open);
    await view.waitForFunction(()=>window.__viewer.currentPhase==='live'&&document.querySelector('video').videoWidth>0);
    send('stop');
    await view.waitForFunction(()=>['idle','offline'].includes(window.__viewer.currentPhase));
    await view.locator('#native-mode').waitFor({state:'hidden'});
    console.log('PASS: native publisher admission, synthetic video, Hyprland view-only UI, gated text/file exchange, explicit local save, revoke and stop.');
} catch(error) {
    console.log('Native host terminal:',output,'\nNative host stderr:',stderr);
    throw error;
} finally {
    host.stdin.end();
    if (host.exitCode===null)host.kill();
    if (browser)await browser.close();
    await rm(dir,{recursive:true,force:true});
}
