"""Foreground Wayland host. Start with: python3 linux_host/publisher.py --url wss://host/ws"""
import argparse
import asyncio
import contextlib
import getpass
import json
import os
import re
import shlex
import ssl
import sys
import time
from urllib.parse import urlsplit

from arch_runtime import enable_arch_runtime
enable_arch_runtime()
import aiohttp
from aiortc import RTCPeerConnection, RTCSessionDescription, RTCConfiguration, RTCIceServer, RTCRtpSender
from aiortc.contrib.media import MediaRelay
from aiortc.mediastreams import MediaStreamTrack, MediaStreamError
from trusted import TrustBook, origin_from_url
from trust_access import TrustedAccess
from aiortc.sdp import candidate_from_sdp
from portal import Portal, approved_lock_monitor, control_unavailable_reason, desktop_kind
from consent import Grants, translate
from exchange import Exchange, LABEL, MAX_PEERS, FILE_LIMIT, TEXT_LIMIT, read_local, save_new


class GatedTrack(MediaStreamTrack):
    kind = 'video'

    def __init__(self, source, permitted):
        super().__init__()
        self.source, self.permitted = source, permitted

    async def recv(self):
        if not self.permitted():
            raise MediaStreamError
        frame = await self.source.recv()
        if not self.permitted():
            raise MediaStreamError
        return frame

    def stop(self):
        self.source.stop()
        super().stop()


class Host:
    def __init__(self,portal,track,ws, *, exchange_mode=False, trust_book=None, desktop='other', managed=False, operator=None, source_label=None):
        if desktop == 'hyprland' and trust_book is not None:
            raise ValueError('Trusted viewers are unavailable on Hyprland.')
        if operator is not None and (not managed or trust_book or exchange_mode or portal.controls):
            raise ValueError('Desktop viewer admission requires the managed, view-only host.')
        self.operator = operator
        self.source_label = source_label
        self.desktop = desktop
        self.portal,self.track,self.ws=portal,track,ws
        self.grants=Grants();self.known={};self.pcs={};self.channels={};self.names={}
        self.relay=MediaRelay();self.ice=[];self.held=set();self.lock=asyncio.Lock()
        self.queue=asyncio.Queue(maxsize=128);self.epoch={};self.stop=asyncio.Event()
        self.jobs=set()
        self.exchange={}
        # A controller may reach the terminal on the shared monitor. Modes are
        # fixed for the lifetime of a portal session, not switchable via a command.
        self._exchange_mode=exchange_mode
        self.senders, self.subscriptions = {}, {}
        self.trust = TrustedAccess(self, trust_book) if trust_book else None
        self.managed = managed
        self.signal_ready = not (self.trust or managed)

    @property
    def sharing(self):
        return self.signal_ready and not self.stop.is_set() and not self.portal.dead.is_set()

    def can_view(self, p):
        return self.sharing and (self.known.get(p, False) or bool(self.trust and self.trust.valid_view(p)))

    def can_input(self, p, generation):
        return (self.input_allowed and self.can_view(p) and self.grants.accepts(p, generation)
                and (not self.trust or self.trust.permits_input(p)))

    def attach_video(self, p):
        sender = self.senders.get(p)
        if sender and p not in self.subscriptions and self.can_view(p):
            source = self.relay.subscribe(self.track, buffered=False)
            track = GatedTrack(source, lambda: self.can_view(p) and self.subscriptions.get(p) is track)
            self.subscriptions[p] = track
            sender.replaceTrack(track)

    def detach_video(self, p):
        if sender := self.senders.get(p):
            sender.replaceTrack(None)
        if track := self.subscriptions.pop(p, None):
            track.stop()

    @property
    def input_allowed(self):
        return self.sharing and self.desktop != 'hyprland' and not self._exchange_mode and self.portal.controls

    @property
    def native_mode(self):
        # The GUI currently offers view admission only. Don't tell the matching
        # browser it can enable clipboard/file exchange (the separate CLI can).
        if self.operator is not None:
            return 'view-only'
        if self.desktop == 'hyprland':return 'hyprland-view'
        if self.input_allowed:return 'portal-control'
        if self._exchange_mode:return 'view-exchange'
        return 'view-only'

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
            o=dict(t='control',available=self.input_allowed and self.can_view(p),nativeMode=self.native_mode,you=role,grant=self.grants.generation,paused=False,keyEnabled=False)
            if self.grants.owner and self.can_view(p):o['controller']=self.names.get(self.grants.owner,self.grants.owner)
            if notices and p in notices:o['notice']=notices[p]
            self.send(p,o)

    async def release_keys(self):
        async with self.lock:
            await self.release_held_locked()

    async def release_held_locked(self):
        held,self.held=self.held,set()
        for member,sig,key in held:
            with contextlib.suppress(Exception):await self.portal.input(member,sig,key,0)

    async def disconnect(self,p,forget=False):
        self.epoch[p]=self.epoch.get(p,0)+1
        owner=self.grants.owner==p
        self.detach_video(p)
        self.senders.pop(p,None)
        if self.trust:self.trust.clear(p)
        self.grants.leave(p)
        self.close_exchange(p)
        self.channels.pop(p,None)
        pc=self.pcs.pop(p,None)
        if forget:
            existed = p in self.known
            self.known.pop(p,None);self.names.pop(p,None)
            if existed and self.operator and self.sharing:self.operator.peers(self)
        if owner:await self.release_keys()
        if pc:await pc.close()
        self.status()

    async def offer(self,p):
        expected = self.epoch.get(p, 0)+1
        await self.disconnect(p)
        if self.epoch.get(p) != expected:return
        if p not in self.known or not (self.known[p] or self.trust) or not self.sharing:return
        epoch=self.epoch[p]
        pc=RTCPeerConnection(configuration=RTCConfiguration(iceServers=self.ice));self.pcs[p]=pc
        # In trusted mode an unadmitted peer negotiates a data-only lobby: the
        # video m-line is reserved, but the sender has NO capture source.
        tr=pc.addTransceiver('video', direction='sendonly')
        self.senders[p]=tr.sender
        self.attach_video(p)
        caps=RTCRtpSender.getCapabilities('video').codecs
        tr.setCodecPreferences(sorted(caps,key=lambda c:c.mimeType.lower()!='video/h264'))
        ch=pc.createDataChannel('meta',ordered=True);self.channels[p]=ch
        @ch.on('open')
        def opened():
            if self.pcs.get(p) is pc:
                if self.trust:self.trust.opened(p,pc)
                self.status()
        @ch.on('message')
        def message(raw):
            if self.pcs.get(p) is not pc or not isinstance(raw,str) or len(raw)>4096:return
            try:m=json.loads(raw)
            except ValueError:return
            if not isinstance(m,dict):return
            kind=m.get('t')
            if kind in ('trustStart','trustProof') and self.trust:
                self.trust.message(p,m)
            elif kind=='ping':
                if type(m.get('id')) is int and type(m.get('c')) in (float,int):
                    self.send(p,dict(t='pong',id=m['id'],c=m['c'],serverUs=time.time_ns()//1000))
            elif kind=='hello':
                name=m.get('name')
                if isinstance(name,str):self.names[p]=''.join(c for c in name if c.isprintable())[:32]
            elif kind=='controlRequest' and self.input_allowed and self.can_view(p):
                if p not in self.grants.pending and self.grants.request(p):
                    print('Control request from',p,repr(self.names.get(p,'')),'— type approve',p,'or deny',p,flush=True)
                    if self.trust:self.trust.control_request(p)
                self.status()
            elif kind=='controlCancel' and self.grants.owner!=p:
                if self.trust:self.trust.release(p)
                self.grants.pending.pop(p,None);self.status()
            elif kind=='controlRelease' and self.grants.owner==p:
                if self.trust:self.trust.release(p)
                self.grants.revoke();self.task(self.release_keys());self.status()
            elif kind=='input' and self.can_input(p,m.get('g')):
                try:self.queue.put_nowait((p,m['g'],m.get('e')))
                except asyncio.QueueFull:
                    if self.trust:self.trust.release(p,block=True)
                    self.grants.revoke();self.task(self.release_keys());self.status({p:dict(kind='revoked')})
        @ch.on('close')
        def channel_closed():
            if self.channels.get(p) is ch:
                if self.trust:
                    self.trust.clear(p)
                    if not self.known.get(p):self.detach_video(p)
                self.close_exchange(p)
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
            if not self.can_input(p,g) or not isinstance(e,dict):continue
            if e.get('k')=='releaseAll':
                await self.release_keys();continue
            async with self.lock:
                for event in translate(e,self.portal.node,self.portal.size):
                    if not self.can_input(p,g):break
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
                if (self.trust or self.managed) and m.get('publisherAuthenticated') is not True:
                    raise RuntimeError('This session requires a matching signaling server that enforces publisher authentication.')
                if self.operator and self.signal_ready:raise RuntimeError('Unexpected second signaling welcome.')
                self.signal_ready=True
                self.ice=[RTCIceServer(urls=i['urls'],username=i.get('username'),credential=i.get('credential')) for i in m.get('iceServers',[])]
                await self.ws.send_json(dict(type='shareState',share=dict(state='live',title=self.source_label or ('Hyprland monitor' if self.desktop == 'hyprland' else 'Wayland monitor'),hasAudio=False)))
                if self.operator:self.operator.notify('live')
                continue
            if kind=='error':
                if self.managed:raise RuntimeError('Signaling refused the session.')
                print('Signaling refused the session.',flush=True);break
            if self.managed and not self.signal_ready:raise RuntimeError('Signaling did not authenticate the publisher.')
            p=m.get('viewerId')
            if not isinstance(p,str) or not re.fullmatch(r'[a-zA-Z0-9_-]{1,80}',p):continue
            pc=self.pcs.get(p)
            if kind=='viewerWantsOffer':
                if p not in self.known:
                    self.known[p]=False
                    if self.operator:self.operator.peers(self)
                    else:print('Viewer',p,'waiting. Type: view',p,flush=True)
                if self.known[p] or self.trust:self.task(self.offer(p))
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

        if self.managed:raise RuntimeError('Connection to the bundled signaling server ended.')

    def close_exchange(self, p):
        exchange = self.exchange.get(p)
        if exchange:
            exchange.close()

    async def exchange_command(self, cmd, args):
        if not self._exchange_mode or self.portal.controls:
            print('Exchange is off in a control session. Stop and start without --allow-control.', flush=True)
            return
        p = args[0] if args else None

        def notice(message):
            print(f'Exchange {p}: {message}', flush=True)

        current = self.exchange.get(p)
        if cmd == 'exchange-on' and len(args) == 1:
            pc = self.pcs.get(p)
            meta = self.channels.get(p)
            if current:
                notice('Already enabled.')
            elif not self.can_view(p) or not pc or pc.connectionState != 'connected' or not meta or meta.readyState != 'open':
                notice('Admit the viewer and wait for it to connect first.')
            elif len(self.exchange) >= MAX_PEERS:
                notice(f'At most {MAX_PEERS} viewers may have exchange enabled at once.')
            else:
                channel = pc.createDataChannel(LABEL, ordered=True)

                def closed():
                    if self.exchange.get(p) is entry:
                        self.exchange.pop(p)
                        notice('Disabled; unsaved data discarded.')

                entry = Exchange(channel, notice, closed)
                self.exchange[p] = entry
                notice('Enabled for this viewer; each delivery still needs separate approval.')
            return
        if not current:
            print('Exchange is not enabled for that viewer.', flush=True)
            return
        if cmd == 'exchange-off' and len(args) == 1:
            current.close()
        elif cmd == 'accept' and len(args) == 2:
            if not current.accept(args[1]):
                notice('No pending offer with that ID.')
        elif cmd == 'cancel' and len(args) == 1:
            current.cancel()
        elif cmd == 'discard' and len(args) == 2:
            if current.received and current.received.offer.id == args[1]:
                current.discard()
                notice('Unsaved delivery discarded.')
            else:
                notice('No unsaved delivery with that ID.')
        elif cmd == 'save' and len(args) == 3:
            delivery = current.received
            if not delivery or delivery.offer.id != args[1]:
                notice('No unsaved delivery with that ID.')
                return
            # Only the locally typed path is used, and only this separate command can write.
            await asyncio.to_thread(save_new, args[2], delivery.data)
            if current.received is delivery:
                current.discard()
            notice('Saved to the local path you selected.')
        elif cmd in ('send-file', 'send-text') and len(args) == 2:
            if current.busy or current.channel.readyState != 'open':
                notice('Wait for the channel or finish the pending exchange first.')
                return
            is_text = cmd == 'send-text'
            data = await asyncio.to_thread(read_local, args[1], TEXT_LIMIT if is_text else FILE_LIMIT)
            if self.exchange.get(p) is current and not current.offer(
                'text' if is_text else 'file',
                'Clipboard text' if is_text else os.path.basename(args[1]), data
            ):
                notice('Could not offer the selection; check channel state, size and name.')
        else:
            print('Use help to see exchange commands.', flush=True)

    async def console(self):
        if self.operator:
            return await self.operator.decisions(self)
        reader=asyncio.StreamReader();proto=asyncio.StreamReaderProtocol(reader)
        transport,_=await asyncio.get_running_loop().connect_read_pipe(lambda:proto,sys.stdin)
        help_text = (
            'Commands: list, view ID, approve ID, deny ID, revoke, drop ID, stop.\n'
            'Exchange: exchange-on ID, exchange-off ID, send-file ID PATH, send-text ID UTF8_PATH,\n'
            '          accept ID OFFER_ID, cancel ID, save ID OFFER_ID NEW_PATH, discard ID OFFER_ID.\n'
            'Trusted mode: trusted, trust ID view|control FULL_FINGERPRINT, untrust FULL_FINGERPRINT.\n'
            'Pair only in a fresh no-control session. Quote paths containing spaces. Ctrl+C always stops.'
        )
        print('SHARING. Type help for commands. Ctrl+C always stops.', flush=True)
        try:
            while s:=await reader.readline():
                try:
                    parts = shlex.split(s.decode(errors='replace'))
                except ValueError:
                    print('Unmatched quote; use help.', flush=True)
                    continue
                if not parts:
                    continue
                cmd=parts[0];p=parts[1] if len(parts)==2 else None
                if cmd == 'help':
                    print(help_text, flush=True)
                    continue
                if cmd in ('exchange-on', 'exchange-off', 'accept', 'cancel', 'discard', 'save', 'send-file', 'send-text'):
                    try:
                        await self.exchange_command(cmd, parts[1:])
                    except FileExistsError:
                        print('Destination exists. Choose a new local path.', flush=True)
                    except UnicodeError:
                        print('Select a UTF-8 text file.', flush=True)
                    except (OSError, ValueError):
                        print('Local file operation failed. Check the chosen path, permissions and size.', flush=True)
                    continue
                if cmd in ('trusted','trust','untrust'):
                    if self.trust:
                        try:await self.trust.command(cmd,parts[1:])
                        except ValueError as err:print(str(err),flush=True)
                    else:print('Trusted viewers disabled for this share.',flush=True)
                    continue
                if cmd=='stop':return
                if cmd=='list':print(self.known,'controller:',self.grants.owner,'exchange:',list(self.exchange),flush=True)
                elif cmd=='view' and p in self.known and not self.known[p]:
                    self.known[p]=True
                    if self.trust and p in self.senders:
                        self.attach_video(p);self.trust.state(p,'manual');self.status()
                    else:self.task(self.offer(p))
                elif cmd=='approve' and p in self.channels and self.input_allowed and self.can_view(p):
                    if self.grants.owner is not None:print('Revoke the existing controller first.',flush=True);continue
                    await self.release_keys()
                    if self.input_allowed and self.can_view(p) and self.grants.approve(p):self.status({p:dict(kind='granted')});print('Controller:',p,flush=True)
                elif cmd=='deny' and p in self.grants.pending:
                    if self.trust:self.trust.release(p,block=True)
                    self.grants.deny(p);self.status({p:dict(kind='denied',retryAfterMs=3000)})
                elif cmd=='revoke':
                    prev=self.grants.owner
                    if self.trust:self.trust.release(prev,block=True)
                    self.grants.revoke();await self.release_keys();self.status({prev:dict(kind='revoked')})
                elif cmd=='drop' and p in self.known:await self.disconnect(p,True)
        finally:transport.close()

    async def tick(self):
        while True:
            await asyncio.sleep(1)
            if self.trust:await self.trust.tick()
            before=set(self.grants.pending);self.grants.prune()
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


async def diagnose():
    """Print observations, not permission. Never talk to signaling or open a picker."""
    portal = Portal()
    desktop = desktop_kind()
    ready = False
    try:
        try:
            await portal.connect()
            ready = True
        except (RuntimeError, OSError, TimeoutError, ValueError):
            pass
        caps = await portal.capabilities() if ready else dict.fromkeys((
            'monitor_advertised', 'embedded_cursor_advertised', 'keyboard_advertised', 'pointer_advertised'))
        if not approved_lock_monitor(desktop):
            reason = control_unavailable_reason(desktop)
        elif not all(caps[k] for k in ('keyboard_advertised', 'pointer_advertised')):
            reason = 'RemoteDesktop keyboard and pointer could not both be confirmed.'
        else:
            reason = 'Advertised only. The local lock monitor and picker still must approve this session.'
        print(json.dumps(dict(desktop=desktop, portal_reached=ready, **caps,
                              authorized=False, control_note=reason), indent=2), flush=True)
    finally:
        await portal.close()


async def run(args):
    if args.check_capabilities:
        await diagnose()
        return
    desktop = desktop_kind()
    if (args.allow_control or args.trusted_viewers) and not approved_lock_monitor(desktop):
        raise SystemExit(control_unavailable_reason(desktop))
    u=urlsplit(args.url)
    if u.username or u.password or u.query or u.fragment or u.path!='/ws' or not (u.scheme=='wss' or u.scheme=='ws' and u.hostname in ('localhost','127.0.0.1','::1')):
        raise SystemExit('Use wss://server/ws (or ws://127.0.0.1:port/ws) without credentials in the URL.')
    if not sys.stdin.isatty():raise SystemExit('Foreground interactive terminal required; no unattended mode.')
    managed = args.managed_signaling
    token = os.environ.get('SS_PUBLISHER_TOKEN')
    if managed and not token:raise SystemExit('Missing credential from the LAN launcher.')
    if not token:token = getpass.getpass('Publisher token (blank for local development): ')
    # Legacy external servers expect a query credential. The bundled pair uses
    # a fresh secret in a header so it never appears in URLs or HTTP error strings.
    params = {'role': 'publisher'} if managed else {'role': 'publisher', 'token': token}
    options = {'headers': {'Authorization': 'Bearer ' + token}} if managed else {}
    if args.tls_ca:
        if u.scheme != 'wss':raise SystemExit('A trusted CA requires wss://.')
        ctx = ssl.create_default_context()
        ctx.load_verify_locations(cafile=args.tls_ca)
        options['ssl'] = ctx
    try:
        from capture import Capture
    except (ImportError, ValueError) as err:
        raise SystemExit('Native capture dependencies unavailable (check GStreamer/PipeWire, GI and Python packages).') from err
    portal=Portal();track=None;book=None
    try:
        if args.trusted_viewers:
            if not token:raise SystemExit('Trusted viewers require publisher authentication.')
            try:origin=origin_from_url(args.url)
            except ValueError as e:raise SystemExit(str(e)) from e
        await portal.connect()
        await portal.start_checked(args.allow_control, monitor_lock=bool(args.trusted_viewers),
                                   show_cursor=args.show_cursor)
        if args.trusted_viewers:
            try:book=TrustBook(args.trusted_viewers, origin)
            except (OSError,ValueError) as e:raise SystemExit(str(e)) from e
        if portal.dead.is_set():raise SystemExit('Desktop locked or portal session ended.')
        track=Capture(portal)
        print('System input permission:', 'available, still needs per-viewer approval' if portal.controls else 'OFF',flush=True)
        if desktop == 'hyprland':
            print('Hyprland: view only. Exchange requires separate approval; keyboard and pointer control are unavailable.',flush=True)
        if args.show_cursor:
            print('Capture: requested embedded cursor from the system portal.', flush=True)
        print('Terminal exchange:', 'OFF in control mode' if args.allow_control else 'available, still needs per-viewer and per-offer approval', flush=True)
        async with aiohttp.ClientSession() as client:
            async with client.ws_connect(args.url,params=params,heartbeat=20,max_msg_size=1024*1024,**options) as ws:
                await Host(portal,track,ws,exchange_mode=not args.allow_control,trust_book=book,desktop=desktop,managed=managed).run()
    except (RuntimeError, TimeoutError) as e:
        raise SystemExit(f'Native share stopped: {e or type(e).__name__}') from e
    finally:
        if track:track.stop()
        await portal.close()
        if book:book.close()


if __name__=='__main__':
    ap=argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--url',default='ws://127.0.0.1:7800/ws')
    ap.add_argument('--check-capabilities',action='store_true',help='Report what the current portal advertises without a picker, token or sharing')
    ap.add_argument('--managed-signaling', action='store_true', help=argparse.SUPPRESS)
    ap.add_argument('--tls-ca', help='Additional trusted CA for the WSS server (PEM); hostname checks remain enabled')
    ap.add_argument('--show-cursor',action='store_true',help='Request a visible cursor in the monitor stream if the system portal supports it')
    ap.add_argument('--trusted-viewers',metavar='PRIVATE_DIR',help='Opt in to paired browser devices; requires trusted HTTPS/WSS, a publisher token and a working desktop lock monitor')
    ap.add_argument('--allow-control',action='store_true',help='Request keyboard and pointer in the monitor portal picker; turns off terminal exchange for the session')
    try:asyncio.run(run(ap.parse_args()))
    except KeyboardInterrupt:pass
