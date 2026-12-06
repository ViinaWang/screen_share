"""Foreground Wayland host. Start with: python3 linux_host/publisher.py --url wss://host/ws"""
import argparse
import asyncio
import contextlib
import getpass
import json
import os
import re
import sys
import time
from urllib.parse import urlsplit

import aiohttp
from aiortc import RTCPeerConnection, RTCSessionDescription, RTCConfiguration, RTCIceServer, RTCRtpSender
from aiortc.contrib.media import MediaRelay
from aiortc.sdp import candidate_from_sdp
from portal import Portal
from capture import Capture
from consent import Grants, translate


class Host:
    def __init__(self,portal,track,ws):
        self.portal,self.track,self.ws=portal,track,ws
        self.grants=Grants();self.known={};self.pcs={};self.channels={};self.names={}
        self.relay=MediaRelay();self.ice=[];self.held=set();self.lock=asyncio.Lock()
        self.queue=asyncio.Queue(maxsize=128);self.epoch={};self.stop=asyncio.Event()
        self.jobs=set()

    def task(self,coro):
        task=asyncio.create_task(coro);self.jobs.add(task)
        def done(t):
            self.jobs.discard(t)
            if not t.cancelled() and t.exception():print('Peer operation failed:',type(t.exception()).__name__,flush=True)
        task.add_done_callback(done)

    def send(self,id,message):
        ch=self.channels.get(id)
        if ch and ch.readyState=='open':
            try:ch.send(json.dumps(message,separators=(',',':')))
            except Exception:pass

    def status(self,notices=None):
        for p in list(self.channels):
            role='controller' if p==self.grants.owner else ('pending' if p in self.grants.pending else 'none')
            o=dict(t='control',available=self.portal.controls,you=role,grant=self.grants.generation,paused=False,keyEnabled=False)
            if self.grants.owner:o['controller']=self.names.get(self.grants.owner,self.grants.owner)
            if notices and p in notices:o['notice']=notices[p]
            self.send(p,o)

    async def release_keys(self):
        async with self.lock:
            held,self.held=self.held,set()
            for member,sig,key in held:
                with contextlib.suppress(Exception):await self.portal.input(member,sig,key,0)

    async def disconnect(self,p,forget=False):
        self.epoch[p]=self.epoch.get(p,0)+1
        owner=self.grants.owner==p
        self.grants.leave(p)
        if owner:await self.release_keys()
        self.channels.pop(p,None)
        pc=self.pcs.pop(p,None)
        if pc:await pc.close()
        if forget:self.known.pop(p,None);self.names.pop(p,None)
        self.status()

    async def offer(self,p):
        await self.disconnect(p)
        if not self.known.get(p) or self.stop.is_set():return
        epoch=self.epoch[p]
        pc=RTCPeerConnection(configuration=RTCConfiguration(iceServers=self.ice));self.pcs[p]=pc
        track=self.relay.subscribe(self.track,buffered=False)
        sender=pc.addTrack(track)
        caps=RTCRtpSender.getCapabilities('video').codecs
        tr=next(t for t in pc.getTransceivers() if t.sender is sender)
        tr.setCodecPreferences(sorted(caps,key=lambda c:c.mimeType.lower()!='video/h264'))
        ch=pc.createDataChannel('meta',ordered=True);self.channels[p]=ch
        @ch.on('open')
        def opened():
            if self.pcs.get(p) is pc:self.status()
        @ch.on('message')
        def message(raw):
            if self.pcs.get(p) is not pc or not isinstance(raw,str) or len(raw)>4096:return
            try:m=json.loads(raw)
            except ValueError:return
            if not isinstance(m,dict):return
            kind=m.get('t')
            if kind=='ping':
                if type(m.get('id')) is int and type(m.get('c')) in (float,int):
                    self.send(p,dict(t='pong',id=m['id'],c=m['c'],serverUs=time.time_ns()//1000))
            elif kind=='hello':
                name=m.get('name')
                if isinstance(name,str):self.names[p]=''.join(c for c in name if c.isprintable())[:32]
            elif kind=='controlRequest' and self.portal.controls:
                if p not in self.grants.pending and self.grants.request(p):
                    print('Control request from',p,repr(self.names.get(p,'')),'— type approve',p,'or deny',p,flush=True)
                self.status()
            elif kind=='controlCancel':
                self.grants.pending.pop(p,None);self.status()
            elif kind=='controlRelease' and self.grants.owner==p:
                self.grants.revoke();self.task(self.release_keys());self.status()
            elif kind=='input' and self.portal.controls and self.grants.accepts(p,m.get('g')):
                try:self.queue.put_nowait((p,m['g'],m.get('e')))
                except asyncio.QueueFull:
                    self.grants.revoke();self.task(self.release_keys());self.status({p:dict(kind='revoked')})
        @ch.on('close')
        def channel_closed():
            if self.channels.get(p) is ch:
                owned=self.grants.owner==p;self.grants.leave(p)
                if owned:self.task(self.release_keys())
                self.status()
        @pc.on('connectionstatechange')
        async def changed():
            if self.pcs.get(p) is pc and pc.connectionState=='failed':await self.disconnect(p)
        try:
            await pc.setLocalDescription(await pc.createOffer())
            if self.epoch.get(p)==epoch:
                await self.ws.send_json(dict(type='offer',viewerId=p,sdp=pc.localDescription.sdp))
        except Exception:
            if self.pcs.get(p) is pc:await self.disconnect(p)
            raise

    async def consume(self):
        while True:
            p,g,e=await self.queue.get()
            if not self.grants.accepts(p,g) or not self.portal.controls or not isinstance(e,dict):continue
            if e.get('k')=='releaseAll':
                await self.release_keys();continue
            async with self.lock:
                for event in translate(e,self.portal.node,self.portal.size):
                    if not self.grants.accepts(p,g):break
                    member,sig,*args=event
                    if member in ('NotifyKeyboardKeysym','NotifyKeyboardKeycode','NotifyPointerButton'):
                        token=(member,sig,args[0])
                        if args[-1]:self.held.add(token)
                        else:self.held.discard(token)
                    try:await self.portal.input(member,sig,*args)
                    except Exception:
                        # Do not seek raw devices or another permission path.
                        self.grants.revoke();self.portal.controls=False;self.portal.dead.set();self.status()
                        return

    async def socket(self):
        async for message in self.ws:
            if message.type!=aiohttp.WSMsgType.TEXT:break
            m=message.json();kind=m.get('type')
            if kind=='welcome':
                self.ice=[RTCIceServer(urls=i['urls'],username=i.get('username'),credential=i.get('credential')) for i in m.get('iceServers',[])]
                await self.ws.send_json(dict(type='shareState',share=dict(state='live',title='Wayland monitor',hasAudio=False)))
                continue
            if kind=='error':print('Signaling refused the session.',flush=True);break
            p=m.get('viewerId')
            if not isinstance(p,str) or not re.fullmatch(r'[a-zA-Z0-9_-]{1,80}',p):continue
            pc=self.pcs.get(p)
            if kind=='viewerWantsOffer':
                if self.known.get(p):self.task(self.offer(p))
                elif p not in self.known:
                    self.known[p]=False;print('Viewer',p,'waiting. Type: view',p,flush=True)
            elif kind=='viewerLeft':await self.disconnect(p,True)
            elif pc and kind=='answer' and pc.signalingState=='have-local-offer':
                try:await pc.setRemoteDescription(RTCSessionDescription(sdp=m['sdp'],type='answer'))
                except Exception:await self.disconnect(p)
            elif pc and kind=='candidate':
                d=m['candidate']
                try:
                    c=candidate_from_sdp(d['candidate'].removeprefix('candidate:'))
                    c.sdpMid=d.get('sdpMid');c.sdpMLineIndex=d.get('sdpMLineIndex');await pc.addIceCandidate(c)
                except (ValueError,KeyError):pass

    async def console(self):
        reader=asyncio.StreamReader();proto=asyncio.StreamReaderProtocol(reader)
        transport,_=await asyncio.get_running_loop().connect_read_pipe(lambda:proto,sys.stdin)
        print('SHARING. Commands: list, view ID, approve ID, deny ID, revoke, drop ID, stop. Ctrl+C always stops.',flush=True)
        try:
            while s:=await reader.readline():
                parts=s.decode(errors='replace').strip().split();cmd=parts[0] if parts else '';p=parts[1] if len(parts)==2 else None
                if cmd=='stop':return
                if cmd=='list':print(self.known,'controller:',self.grants.owner,flush=True)
                elif cmd=='view' and p in self.known and not self.known[p]:self.known[p]=True;self.task(self.offer(p))
                elif cmd=='approve' and p in self.channels and self.portal.controls:
                    if self.grants.owner is not None:print('Revoke the existing controller first.',flush=True);continue
                    await self.release_keys()
                    if self.grants.approve(p):self.status({p:dict(kind='granted')});print('Controller:',p,flush=True)
                elif cmd=='deny' and p in self.grants.pending:
                    self.grants.deny(p);self.status({p:dict(kind='denied',retryAfterMs=3000)})
                elif cmd=='revoke':
                    prev=self.grants.owner;self.grants.revoke();await self.release_keys();self.status({prev:dict(kind='revoked')})
                elif cmd=='drop' and p in self.known:await self.disconnect(p,True)
        finally:transport.close()

    async def tick(self):
        while True:
            await asyncio.sleep(1);before=set(self.grants.pending);self.grants.prune()
            expired=before-set(self.grants.pending)
            if expired:self.status({p:dict(kind='expired') for p in expired})

    async def run(self):
        tasks=[asyncio.create_task(c) for c in (self.console(),self.socket(),self.consume(),self.portal.dead.wait(),self.tick())]
        try:
            done,_=await asyncio.wait(tasks,return_when=asyncio.FIRST_COMPLETED)
            for t in done:t.result()
        finally:
            self.stop.set();self.grants.revoke()
            for t in tasks+list(self.jobs):t.cancel()
            await asyncio.gather(*tasks,*self.jobs,return_exceptions=True)
            await self.release_keys()
            for p in list(self.known):await self.disconnect(p,True)


async def run(args):
    u=urlsplit(args.url)
    if u.username or u.password or u.query or u.fragment or u.path!='/ws' or not (u.scheme=='wss' or u.scheme=='ws' and u.hostname in ('localhost','127.0.0.1','::1')):
        raise SystemExit('Use wss://server/ws (or ws://127.0.0.1:port/ws) without credentials in the URL.')
    if not sys.stdin.isatty():raise SystemExit('Foreground interactive terminal required; no unattended mode.')
    token=os.environ.get('SS_PUBLISHER_TOKEN') or getpass.getpass('Publisher token (blank for local development): ')
    portal=Portal();track=None
    try:
        await portal.connect();await portal.start(args.allow_control)
        track=Capture(portal)
        print('System input permission:', 'available, still needs per-viewer approval' if portal.controls else 'OFF',flush=True)
        async with aiohttp.ClientSession() as client:
            async with client.ws_connect(args.url,params={'role':'publisher','token':token},heartbeat=20,max_msg_size=1024*1024) as ws:
                await Host(portal,track,ws).run()
    finally:
        if track:track.stop()
        await portal.close()


if __name__=='__main__':
    ap=argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--url',default='ws://127.0.0.1:7800/ws')
    ap.add_argument('--allow-control',action='store_true',help='Request keyboard and pointer in the monitor portal picker; still requires local approval per viewer')
    try:asyncio.run(run(ap.parse_args()))
    except KeyboardInterrupt:pass
