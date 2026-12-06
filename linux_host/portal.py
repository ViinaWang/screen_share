"""User-mediated XDG RemoteDesktop + ScreenCast. No persistent tokens or input-device access."""
import asyncio
import os
import secrets

from dbus_next import Message, MessageType, Variant
from dbus_next.aio import MessageBus

SERVICE = 'org.freedesktop.portal.Desktop'
ROOT = '/org/freedesktop/portal/desktop'
SC = 'org.freedesktop.portal.ScreenCast'
RD = 'org.freedesktop.portal.RemoteDesktop'
REQ = 'org.freedesktop.portal.Request'
SESSION = 'org.freedesktop.portal.Session'


class Portal:
    def __init__(self):
        self.bus = self.session = self.fd = None
        self.dead = asyncio.Event()
        self.waiting = {}
        self.node = self.serial = None
        self.size = None
        self.controls = False

    async def call(self, iface, member, signature='', body=None, *, path=ROOT, dest=SERVICE):
        r = await asyncio.wait_for(self.bus.call(Message(destination=dest, path=path, interface=iface,
                                      member=member, signature=signature, body=body or [])), 15)
        if r.message_type == MessageType.ERROR:
            raise RuntimeError(f'{iface}.{member}: {r.error_name}')
        return r

    async def connect(self):
        self.bus = await MessageBus(negotiate_unix_fd=True).connect()
        async def dbus(member, value):
            return await self.call('org.freedesktop.DBus',member,'s',[value],path='/org/freedesktop/DBus',dest='org.freedesktop.DBus')
        self.owner = (await dbus('GetNameOwner',SERVICE)).body[0]
        self.bus.add_message_handler(self.signal)
        for iface in (REQ,SESSION):
            await dbus('AddMatch',f"type='signal',sender='{self.owner}',interface='{iface}'")
        await dbus('AddMatch',f"type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='{SERVICE}'")

    def signal(self,m):
        if m.message_type!=MessageType.SIGNAL:
            return
        if m.sender=='org.freedesktop.DBus' and m.member=='NameOwnerChanged' and m.body[0]==SERVICE and m.body[1]==self.owner:
            self.dead.set()
        if m.sender!=self.owner:
            return
        if m.interface==SESSION and m.path==self.session and m.member=='Closed':
            self.dead.set()
        if m.interface==REQ and m.member=='Response' and m.path in self.waiting:
            fut=self.waiting[m.path]
            if not fut.done(): fut.set_result(m.body)

    async def request(self, iface, member, sig, *args, **opts):
        token='ss'+secrets.token_hex(12)
        name=self.bus.unique_name.lstrip(':').replace('.','_')
        path=f'{ROOT}/request/{name}/{token}'
        fut=asyncio.get_running_loop().create_future()
        self.waiting[path]=fut
        try:
            response=await self.call(iface,member,sig,[*args,{**opts,'handle_token':Variant('s',token)}])
            if response.body[0]!=path:
                raise RuntimeError('Unsupported portal request-handle convention')
            code,values=await asyncio.wait_for(fut,120)
            if code:
                raise RuntimeError('System sharing request declined or cancelled')
            return {k:v.value for k,v in values.items()}
        finally:
            self.waiting.pop(path,None)
            if not fut.done() or fut.cancelled():
                try: await self.call(REQ,'Close',path=path)
                except Exception: pass

    async def start(self, want_input):
        iface=RD if want_input else SC
        d=await self.request(iface,'CreateSession','a{sv}',session_handle_token=Variant('s','host'+secrets.token_hex(10)))
        self.session=d['session_handle']
        if want_input:
            await self.request(RD,'SelectDevices','oa{sv}',self.session,types=Variant('u',3))
        # Never request remote input alongside a window share: all accepted coordinates must be on one monitor.
        await self.request(SC,'SelectSources','oa{sv}',self.session,types=Variant('u',1),multiple=Variant('b',False))
        result=await self.request(iface,'Start','osa{sv}',self.session,'')
        sources=result.get('streams',[])
        if len(sources)!=1: raise RuntimeError('Select exactly one monitor')
        self.node,props=sources[0]
        props={k:v.value for k,v in props.items()}
        self.serial=props.get('pipewire-serial')
        self.size=props.get('logical_size',props.get('size'))
        dims=self.size and len(self.size)==2 and all(isinstance(x,int) and x>0 for x in self.size)
        self.controls=bool(want_input and result.get('devices',0)&3==3 and dims and props.get('source_type',1)==1)
        reply=await self.call(SC,'OpenPipeWireRemote','oa{sv}',[self.session,{}])
        index=reply.body[0]
        if index>=len(reply.unix_fds): raise RuntimeError('No portal PipeWire descriptor')
        self.fd=reply.unix_fds[index]

    async def input(self,member,signature,*args):
        if not self.controls or self.dead.is_set(): raise RuntimeError('System input permission unavailable')
        await self.call(RD,member,'oa{sv}'+signature,[self.session,{},*args])

    async def close(self):
        self.controls=False
        if self.session:
            try: await self.call(SESSION,'Close',path=self.session)
            except Exception: pass
        if self.fd is not None:
            os.close(self.fd);self.fd=None
        if self.bus:self.bus.disconnect()
