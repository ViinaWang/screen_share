"""User-mediated XDG RemoteDesktop + ScreenCast. No persistent tokens or input-device access."""
import asyncio
import os
import secrets

from dbus_next import Message, MessageType, Variant
from dbus_next.aio import MessageBus
from dbus_next.errors import AuthError

SERVICE = 'org.freedesktop.portal.Desktop'
ROOT = '/org/freedesktop/portal/desktop'
SC = 'org.freedesktop.portal.ScreenCast'
RD = 'org.freedesktop.portal.RemoteDesktop'
REQ = 'org.freedesktop.portal.Request'
SESSION = 'org.freedesktop.portal.Session'
PROPERTIES = 'org.freedesktop.DBus.Properties'
MONITOR, WINDOW, EMBEDDED_CURSOR = 1, 2, 2
KEYBOARD, POINTER = 1, 2
INPUT_DEVICES = KEYBOARD | POINTER


def desktop_kind(environ=None):
    env = os.environ if environ is None else environ
    names = {name.strip().casefold() for name in env.get('XDG_CURRENT_DESKTOP', '').split(':')}
    if 'hyprland' in names or env.get('HYPRLAND_INSTANCE_SIGNATURE'):
        return 'hyprland'
    if 'gnome' in names:
        return 'gnome'
    if 'kde' in names:
        return 'kde'
    return 'other'


def approved_lock_monitor(kind):
    return kind in ('gnome', 'kde') and os.environ.get('XDG_SESSION_TYPE') == 'wayland'


def control_unavailable_reason(kind):
    if kind == 'hyprland':
        return ('Hyprland: this host supports viewing and separately approved exchange only. '
                'No verified lock-safe keyboard/pointer backend is available. '
                'Run without --allow-control and --trusted-viewers for one-time admission.')
    return 'No supported lock monitor for this desktop. Use one-time viewing without --allow-control or --trusted-viewers.'


def advertised(mask, bit):
    return None if mask is None else bool(mask & bit)


class PortalUnavailable(RuntimeError):
    """No share was opened because a requested portal capability could not be confirmed."""


class Portal:
    def __init__(self):
        self.bus = self.session = self.fd = self.owner = None
        self.dead = asyncio.Event()
        self.waiting = {}
        self.node = self.serial = None
        self.size = None
        self.controls = False
        self.lock_owner = self.lock_service = self.lock_path = None
        self.bus_watch = None

    async def call(self, iface, member, signature='', body=None, *, path=ROOT, dest=None):
        r = await asyncio.wait_for(self.bus.call(Message(destination=dest or self.owner or SERVICE, path=path, interface=iface,
                                      member=member, signature=signature, body=body or [])), 15)
        if r.message_type == MessageType.ERROR:
            raise RuntimeError(f'{iface}.{member}: {r.error_name}')
        return r

    async def connect(self):
        try:
            self.bus = await asyncio.wait_for(MessageBus(negotiate_unix_fd=True).connect(), 10)
        except (AuthError, EOFError, OSError, ValueError, TimeoutError):
            raise PortalUnavailable('Cannot connect to the desktop session bus. Use the terminal inside the Wayland session.') from None
        async def dbus(member, value):
            return await self.call('org.freedesktop.DBus',member,'s',[value],path='/org/freedesktop/DBus',dest='org.freedesktop.DBus')
        self.owner = (await dbus('GetNameOwner',SERVICE)).body[0]
        self.bus.add_message_handler(self.signal)
        for iface in (REQ,SESSION):
            await dbus('AddMatch',f"type='signal',sender='{self.owner}',interface='{iface}'")
        await dbus('AddMatch',f"type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='{SERVICE}'")
        self.bus_watch = asyncio.create_task(self._watch_disconnect())

    async def _watch_disconnect(self):
        try:
            await self.bus.wait_for_disconnect()
        except (OSError, EOFError):
            pass
        finally:
            self.dead.set()

    async def read_uint(self, iface, key):
        """Read a public bitmask from the active portal, without a picker or device grant."""
        if self.dead.is_set():
            return None
        try:
            reply = await self.call(PROPERTIES, 'Get', 'ss', [iface, key])
            value, = reply.body
        except (RuntimeError, OSError, TimeoutError, ValueError):
            return None
        return value.value if isinstance(value, Variant) and value.signature == 'u' else None

    async def capabilities(self):
        source, cursor, devices = await asyncio.gather(
            self.read_uint(SC, 'AvailableSourceTypes'),
            self.read_uint(SC, 'AvailableCursorModes'),
            self.read_uint(RD, 'AvailableDeviceTypes'),
        )
        return dict(monitor_advertised=advertised(source, MONITOR),
                    embedded_cursor_advertised=advertised(cursor, EMBEDDED_CURSOR),
                    keyboard_advertised=advertised(devices, KEYBOARD),
                    pointer_advertised=advertised(devices, POINTER))

    async def start_checked(self, want_input, *, monitor_lock=False, show_cursor=False):
        if (want_input or monitor_lock) and not approved_lock_monitor(desktop_kind()):
            raise PortalUnavailable(control_unavailable_reason(desktop_kind()))
        if want_input:
            mask = await self.read_uint(RD, 'AvailableDeviceTypes')
            if mask is None or (mask & INPUT_DEVICES) != INPUT_DEVICES:
                raise PortalUnavailable('RemoteDesktop did not advertise both keyboard and pointer. '
                                        'No control share was started; retry without --allow-control for viewing.')
        if want_input or monitor_lock:
            await self.watch_lock()
        await self.start(want_input, show_cursor=show_cursor)
        if want_input and not self.controls:
            raise PortalUnavailable('The picker did not grant both devices with one usable monitor. '
                                    'No share was published. Retry without --allow-control for viewing.')

    async def watch_lock(self):
        # Never unlock/restore, infer state from idle time, or substitute an input backend.
        # A missing or disappearing desktop-owned lock interface prevents trusted viewing and control.
        desktop = desktop_kind()
        if not approved_lock_monitor(desktop):
            raise PortalUnavailable('No supported lock monitor for this desktop. Use one-time viewing.')
        if desktop == 'gnome':
            service, path = 'org.gnome.ScreenSaver', '/org/gnome/ScreenSaver'
        else:
            service, path = 'org.freedesktop.ScreenSaver', '/org/freedesktop/ScreenSaver'

        async def dbus(member, value):
            r = await self.call('org.freedesktop.DBus', member, 's', [value],
                                path='/org/freedesktop/DBus', dest='org.freedesktop.DBus')
            return r.body

        owner, = await dbus('GetNameOwner', service)
        self.lock_owner, self.lock_service, self.lock_path = owner, service, path
        await dbus('AddMatch', f"type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='{service}'")
        await dbus('AddMatch', f"type='signal',sender='{owner}',path='{path}',interface='{service}',member='ActiveChanged'")
        active = await self.call(service, 'GetActive', path=path, dest=owner)
        if len(active.body) != 1 or active.body[0] is not False or await dbus('GetNameOwner', service) != [owner] or self.dead.is_set():
            raise RuntimeError('Could not confirm that the desktop is unlocked. No share was started.')

    def signal(self,m):
        if m.message_type!=MessageType.SIGNAL:
            return
        if (m.sender == 'org.freedesktop.DBus' and m.interface == 'org.freedesktop.DBus'
                and m.member == 'NameOwnerChanged' and m.body[:2] == [SERVICE, self.owner]):
            self.dead.set()
        if self.lock_owner:
            if (m.sender == self.lock_owner and m.path == self.lock_path and m.interface == self.lock_service
                    and m.member == 'ActiveChanged' and (len(m.body) != 1 or m.body[0] is not False)):
                self.dead.set()
            if (m.sender == 'org.freedesktop.DBus' and m.interface == 'org.freedesktop.DBus'
                    and m.member == 'NameOwnerChanged' and m.body[:2] == [self.lock_service, self.lock_owner]):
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

    async def start_window_checked(self, *, show_cursor=False):
        # A window is a separate, explicit local source selection. Never fall
        # back to a monitor (which could expose more than the selected window).
        if not advertised(await self.read_uint(SC, 'AvailableSourceTypes'), WINDOW):
            raise PortalUnavailable('This desktop portal does not advertise window sharing. Select Screens for a monitor instead.')
        await self.start(False, show_cursor=show_cursor, source_type=WINDOW)

    async def start(self, want_input, *, show_cursor=False, source_type=MONITOR):
        if self.dead.is_set():
            raise PortalUnavailable('The portal connection ended before sharing started.')
        if source_type not in (MONITOR, WINDOW) or (want_input and source_type != MONITOR):
            raise PortalUnavailable('Unsupported capture source for this session.')
        options = {'types': Variant('u', source_type), 'multiple': Variant('b', False)}
        if show_cursor:
            modes = await self.read_uint(SC, 'AvailableCursorModes')
            if not advertised(modes, EMBEDDED_CURSOR):
                raise PortalUnavailable('The portal did not advertise an embedded cursor. Retry without --show-cursor.')
            options['cursor_mode'] = Variant('u', EMBEDDED_CURSOR)
        iface=RD if want_input else SC
        d=await self.request(iface,'CreateSession','a{sv}',session_handle_token=Variant('s','host'+secrets.token_hex(10)))
        self.session=d['session_handle']
        if want_input:
            await self.request(RD,'SelectDevices','oa{sv}',self.session,types=Variant('u',INPUT_DEVICES))
        # Never request remote input alongside a window share: all accepted coordinates must be on one monitor.
        await self.request(SC,'SelectSources','oa{sv}',self.session, **options)
        result=await self.request(iface,'Start','osa{sv}',self.session,'')
        sources=result.get('streams',[])
        if len(sources)!=1: raise RuntimeError('Select exactly one requested source')
        self.node,props=sources[0]
        props={k:v.value for k,v in props.items()}
        self.serial=props.get('pipewire-serial')
        self.size=props.get('logical_size',props.get('size'))
        dims=self.size and len(self.size)==2 and all(isinstance(x,int) and x>0 for x in self.size)
        if (source_type == WINDOW and props.get('source_type') != WINDOW) or (source_type == MONITOR and props.get('source_type', MONITOR) != MONITOR):
            message = ('The portal returned a non-monitor source.' if source_type == MONITOR
                       else 'The portal did not confirm the requested window source.')
            raise PortalUnavailable(message + ' This share was stopped.')
        self.controls = bool(want_input and (result.get('devices', 0) & INPUT_DEVICES) == INPUT_DEVICES and dims)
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
        if self.bus_watch:
            self.bus_watch.cancel();await asyncio.gather(self.bus_watch,return_exceptions=True)
        if self.bus:self.bus.disconnect()
