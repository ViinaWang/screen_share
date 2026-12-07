"""CI only: launch with dbus-run-session. A test bus, never a compositor or real picker."""
import asyncio
import json
import os
from pathlib import Path
import sys

from dbus_next import Message, MessageType, PropertyAccess
from dbus_next.aio import MessageBus
from dbus_next.service import ServiceInterface, dbus_property, method

ROOT = '/org/freedesktop/portal/desktop'
SERVICE = 'org.freedesktop.portal.Desktop'


class Cast(ServiceInterface):
    def __init__(self):
        super().__init__('org.freedesktop.portal.ScreenCast')
        self.session_attempts = 0

    @dbus_property(access=PropertyAccess.READ)
    def AvailableSourceTypes(self) -> 'u':
        return 3  # monitor and window advertised; the app still asks for a monitor only

    @dbus_property(access=PropertyAccess.READ)
    def AvailableCursorModes(self) -> 'u':
        return 3  # hidden and embedded

    @method()
    def CreateSession(self, options: 'a{sv}') -> 'o':
        self.session_attempts += 1
        return ROOT + '/request/must_not_open'


class Input(ServiceInterface):
    def __init__(self):
        super().__init__('org.freedesktop.portal.RemoteDesktop')

    @dbus_property(access=PropertyAccess.READ)
    def AvailableDeviceTypes(self) -> 'u':
        return 3


async def run(*args):
    env = {
        **os.environ, 'XDG_CURRENT_DESKTOP':'Hyprland', 'XDG_SESSION_TYPE':'wayland',
        'SS_PUBLISHER_TOKEN':'diagnostic-fixture-only',
    }
    proc = await asyncio.create_subprocess_exec(
        sys.executable, str(Path(__file__).resolve().parents[2] / 'linux_host' / 'publisher.py'),
        *args, env=env, stdin=asyncio.subprocess.DEVNULL,
        stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE)
    try:
        out, err = await asyncio.wait_for(proc.communicate(), 15)
        return proc.returncode, out.decode(), err.decode()
    finally:
        if proc.returncode is None:
            proc.kill()
            await proc.communicate()


async def main():
    bus = await MessageBus().connect()
    cast = Cast()
    bus.export(ROOT, cast)
    await bus.request_name(SERVICE)
    # dbus-next logs its expected UnknownInterface reply as a traceback. Keep
    # that case explicit so test logs distinguish it from an unexpected error.
    def absent_input(message):
        if (message.message_type == MessageType.METHOD_CALL and message.path == ROOT
                and message.interface == 'org.freedesktop.DBus.Properties' and message.member == 'Get'
                and message.body == ['org.freedesktop.portal.RemoteDesktop', 'AvailableDeviceTypes']):
            return Message.new_error(message,'org.freedesktop.DBus.Error.UnknownInterface','fixture has no RemoteDesktop')
    bus.add_message_handler(absent_input)
    try:
        code, out, err = await run('--check-capabilities')
        assert code == 0, err
        first = json.loads(out)
        assert first['portal_reached'] and first['desktop'] == 'hyprland'
        assert first['monitor_advertised'] and first['embedded_cursor_advertised']
        assert first['keyboard_advertised'] is None and first['pointer_advertised'] is None
        assert first['authorized'] is False and 'viewing' in first['control_note']
        bus.remove_message_handler(absent_input)
        bus.export(ROOT, Input())
        code, out, err = await run('--check-capabilities')
        assert code == 0, err
        second = json.loads(out)
        assert second['keyboard_advertised'] and second['pointer_advertised']
        assert second['authorized'] is False and second['control_note'] == first['control_note']
        code, out, err = await run('--allow-control')
        assert code != 0 and not out and 'No verified lock-safe' in err
        assert cast.session_attempts == 0
        print('PASS: real private D-Bus, ScreenCast/cursor masks, absent and advertised RemoteDesktop, diagnosis without a picker, fail-closed Hyprland input.')
    finally:
        bus.disconnect()
        await bus.wait_for_disconnect()


if __name__ == '__main__':
    asyncio.run(main())
