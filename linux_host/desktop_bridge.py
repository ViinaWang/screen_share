"""Internal Wayland capture worker for the GPUI application (inherited pipes only).

No web API, OS input, terminal commands, or automatic admission. The Rust process
owns the Viewer/listener and lifetime. Closing its command pipe cancels even the picker.
"""
import asyncio
import contextlib
import json
import os
import re
import ssl
import stat
import sys
from pathlib import Path
from urllib.parse import urlsplit
from ipaddress import IPv4Address, IPv4Network

PRIVATE = tuple(IPv4Network(n) for n in ('10.0.0.0/8', '172.16.0.0/12', '192.168.0.0/16'))
ID = re.compile(r'[a-zA-Z0-9_-]{1,80}')


class Operator:
    """Only locally clicked, still-present viewer IDs in this live share are admitted."""
    def __init__(self, output):
        self.output = output
        self.queue = asyncio.Queue(maxsize=32)

    def notify(self, kind, **fields):
        data = json.dumps(dict(type=kind, **fields), separators=(',', ':'), ensure_ascii=True)
        self.output.write(data + '\n')
        self.output.flush()

    def peers(self, host):
        self.notify('viewers', peers=[dict(id=k, admitted=v) for k, v in host.known.items()])

    async def input(self, reader):
        while line := await reader.readline():
            msg = json.loads(line)
            if not isinstance(msg, dict) or set(msg) != {'action', 'id'}:
                raise ValueError('Invalid local viewer decision.')
            action, peer = msg['action'], msg['id']
            if action not in ('admit', 'remove') or not isinstance(peer, str) or not ID.fullmatch(peer):
                raise ValueError('Invalid local viewer decision.')
            # Honest GUI cannot send remote commands. Reject excessive/malformed IPC rather
            # than allowing its EOF/parent-death watchdog to block on an operator queue.
            try:
                self.queue.put_nowait((action, peer))
            except asyncio.QueueFull:
                raise ValueError('Too many local viewer decisions.') from None

    async def decisions(self, host):
        while True:
            action, peer = await self.queue.get()
            if not host.sharing or peer not in host.known:
                continue
            if action == 'admit' and not host.known[peer]:
                host.known[peer] = True
                self.peers(host)
                host.task(host.offer(peer))
            elif action == 'remove':
                await host.disconnect(peer, True)


def start_options(msg):
    if not isinstance(msg, dict) or set(msg) != {'version','url','bearer','ca','cursor','source'}:
        raise ValueError('Invalid native startup message.')
    if type(msg['version']) is not int or msg['version'] != 1 or type(msg['cursor']) is not bool:
        raise ValueError('Mismatched native capture components. Reinstall the complete package.')
    token = msg['bearer']
    if not isinstance(token, str) or not re.fullmatch('[a-f0-9]{64}', token):
        raise ValueError('Missing private session credential.')
    if not isinstance(msg['url'], str):
        raise ValueError('Invalid embedded signaling URL.')
    uri = urlsplit(msg['url'])
    ip = IPv4Address(uri.hostname)
    if (uri.username is not None or uri.password is not None or uri.query or uri.fragment
            or uri.path != '/ws' or not uri.port or uri.scheme not in ('ws', 'wss')
            or (ip != IPv4Address('127.0.0.1') and
                (uri.scheme != 'wss' or not any(ip in block for block in PRIVATE)))):
        raise ValueError('Choose a loopback or private HTTPS interface in Settings.')
    ca = msg['ca']
    if ca is not None and (not isinstance(ca, str) or not Path(ca).is_absolute() or uri.scheme != 'wss'):
        raise ValueError('Choose the absolute path to a trusted issuing CA PEM file.')
    if msg['source'] not in ('monitor','window'):
        raise ValueError('Unsupported native capture source.')
    return uri, token, ca, msg['cursor'], msg['source']


async def native(msg, operator):
    uri, token, ca, cursor, source = start_options(msg)
    from arch_runtime import enable_arch_runtime
    enable_arch_runtime()
    try:
        import aiohttp
        from capture import Capture
        from portal import Portal, desktop_kind
        from publisher import Host
    except (ImportError, ValueError):
        raise RuntimeError('Native capture dependencies are missing. Reinstall Screen Share and its media/portal dependencies.') from None
    connect = {}
    if uri.scheme == 'wss':
        ctx = ssl.create_default_context()
        if ca:
            ctx.load_verify_locations(cafile=ca)
        # Validate the exact address, IP SAN and chain before opening the picker.
        _, writer = await asyncio.wait_for(asyncio.open_connection(uri.hostname, uri.port,
                                           ssl=ctx, server_hostname=uri.hostname), 5)
        writer.close()
        await writer.wait_closed()
        connect['ssl'] = ctx
    portal = Portal()
    track = None
    try:
        await portal.connect()
        # System source chooser on every start. No RemoteDesktop, input, restored
        # permission, or silent retry if the picker is cancelled or exits.
        if source == 'window':
            await portal.start_window_checked(show_cursor=cursor)
        else:
            await portal.start_checked(False, monitor_lock=False, show_cursor=cursor)
        if portal.dead.is_set():
            raise RuntimeError('The desktop portal session ended before capture started.')
        track = Capture(portal)
        async with aiohttp.ClientSession() as client:
            async with client.ws_connect(msg['url'], params={'role':'publisher'},
                    headers={'Authorization':'Bearer ' + token}, heartbeat=20, max_msg_size=1024*1024, **connect) as ws:
                await Host(portal, track, ws, desktop=desktop_kind(), managed=True,
                           exchange_mode=False, operator=operator, source_label='Wayland ' + source).run()
        operator.notify('portalEnded')
    finally:
        if track is not None:
            track.stop()
        await portal.close()


async def main(input_file, output):
    if not all(stat.S_ISFIFO(os.fstat(f.fileno()).st_mode) for f in (input_file, output)):
        return 2
    reader = asyncio.StreamReader(limit=8192)
    protocol = asyncio.StreamReaderProtocol(reader)
    transport, _ = await asyncio.get_running_loop().connect_read_pipe(lambda: protocol, input_file)
    operator = Operator(output)
    jobs = []
    try:
        first = await reader.readline()
        if not first:
            return 0
        msg = json.loads(first)
        # Start the guardian before opening the portal; a GUI close or SIGKILL
        # closes the pipe and cancels the in-flight request, not just live capture.
        guardian = asyncio.create_task(operator.input(reader))
        share = asyncio.create_task(native(msg, operator))
        jobs = [guardian, share]
        done, _ = await asyncio.wait(jobs, return_when=asyncio.FIRST_COMPLETED)
        for t in done:
            t.result()
        return 0
    except ssl.SSLCertVerificationError:
        operator.notify('error', message='TLS verification failed. Use a trusted certificate whose IP SAN matches the selected address.')
    except (TimeoutError, ConnectionError):
        operator.notify('error', message='The portal or built-in signaling connection was interrupted or timed out.')
    except (ValueError, RuntimeError, OSError) as err:
        # Only our own fixed errors + portal error names. Never emit the startup
        # payload, URLs/query strings, file contents or exception traceback.
        secret = msg.get('bearer') if 'msg' in locals() and isinstance(msg, dict) else None
        message = str(err)
        if secret and isinstance(secret, str):
            message = message.replace(secret, '[redacted]')
        operator.notify('error', message=''.join(c for c in message if c.isprintable())[:300] or 'Native capture failed.')
    except Exception:
        operator.notify('error', message='Native capture failed. Check the Wayland portal and PipeWire session.')
    finally:
        for job in jobs:
            job.cancel()
        await asyncio.gather(*jobs, return_exceptions=True)
        transport.close()
    return 1


if __name__ == '__main__':
    # stdout is a private, bounded JSON status protocol. Library diagnostics
    # (including the CLI's legacy print calls) never become UI or commands.
    channel = sys.stdout
    sys.stdout = sys.stderr
    try:
        result = asyncio.run(main(sys.stdin, channel))
    except BrokenPipeError:
        result = 0
    sys.exit(result)
