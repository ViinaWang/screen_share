#!/usr/bin/env python3
"""Run the bundled signaling service and one picker-approved Wayland publisher."""

import argparse
import ipaddress
import os
from pathlib import Path
import secrets
import selectors
import signal
import socket
import ssl
import subprocess
import sys
import time

HOST = Path(__file__).resolve().parent
PRIVATE = tuple(ipaddress.ip_network(n) for n in ('10.0.0.0/8', '172.16.0.0/12', '192.168.0.0/16'))


def cli(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--lan', metavar='PRIVATE_IPV4', help='listen only on this private interface; requires trusted TLS')
    parser.add_argument('--port', type=int, default=7800, help='TCP port (default 7800; 0 picks a free port)')
    parser.add_argument('--tls-cert', help='server PEM certificate chain; its SAN must include the selected private IP')
    parser.add_argument('--tls-key', help='private key for the server certificate (PEM)')
    parser.add_argument('--tls-ca', help='optional additional issuing CA trusted only for this run (PEM)')
    parser.add_argument('--show-cursor', action='store_true', help='request cursor if the portal advertises it')
    parser.add_argument('--check-capabilities', action='store_true', help='inspect the local portal without starting a service or a share')
    args = parser.parse_args(argv)
    if not 0 <= args.port <= 65535:
        parser.error('port must be 0–65535')
    if args.lan:
        try:
            addr = ipaddress.IPv4Address(args.lan)
        except ValueError:
            parser.error('--lan needs a private IPv4 interface address')
        if not any(addr in network for network in PRIVATE):
            parser.error('use an RFC1918 interface address, not a public, loopback, or wildcard address')
        if not args.tls_cert or not args.tls_key:
            parser.error('LAN viewers need trusted HTTPS; supply --tls-cert and --tls-key, or omit --lan to test locally')
    if bool(args.tls_cert) != bool(args.tls_key) or (args.tls_ca and not args.tls_cert):
        parser.error('supply a matching --tls-cert and --tls-key for HTTPS')
    return args


class UserStop(Exception):
    def __init__(self, signum):
        self.signum = signum


def read_ready(proc, expected_ip, expected_port, check_stop, timeout=12):
    # A positive handshake from *our child*, not an HTTP probe that might hit an
    # unrelated program already using 7800. Never read a secret from this pipe.
    deadline = time.monotonic() + timeout
    buf = b''
    with selectors.DefaultSelector() as sel:
        sel.register(proc.stdout, selectors.EVENT_READ)
        while time.monotonic() < deadline:
            check_stop()
            if proc.poll() is not None:
                raise RuntimeError('signaling could not start (check the listen address, port and TLS files)')
            if not sel.select(0.1):
                continue
            data = os.read(proc.stdout.fileno(), 128)
            if not data:
                raise RuntimeError('signaling stopped before confirming its listener')
            buf += data
            if b'\n' in buf or len(buf) > 96:
                break
    prefix = f'SS_READY_V1 {expected_ip}:'.encode()
    if not buf.startswith(prefix) or not buf.endswith(b'\n') or len(buf) > 96:
        raise RuntimeError('missing or invalid readiness message; use the signal executable from the same package')
    number = buf[len(prefix):-1]
    if not number.isdigit() or not 1 <= int(number) <= 65535 or expected_port not in (0, int(number)):
        raise RuntimeError('unexpected listener in readiness message')
    return int(number)


def stop_child(proc):
    if proc is None or proc.poll() is not None:
        return
    # SIGINT lets the Python publisher leave the portal session and the Rust
    # service gracefully drain. Only signal explicit Popen handles we own.
    proc.send_signal(signal.SIGINT)
    try:
        proc.wait(timeout=3)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait()


def run(args):
    publisher = HOST / 'publisher.py'
    if args.check_capabilities:
        return subprocess.run([sys.executable, str(publisher), '--check-capabilities']).returncode
    if not sys.stdin.isatty():
        raise RuntimeError('run in a foreground terminal to approve viewers and stop sharing')
    binary = HOST.parent / 'screen-share-signal'
    if not binary.is_file() or not os.access(binary, os.X_OK):
        raise RuntimeError('screen-share-signal is missing or not executable; unpack the complete matching Linux bundle')
    addr = args.lan or '127.0.0.1'
    tls = bool(args.tls_cert)
    cmd = [str(binary), '--listen', f'{addr}:{args.port}', '--announce-ready']
    ctx = None
    if tls:
        cmd += ['--tls-cert', args.tls_cert, '--tls-key', args.tls_key]
        ctx = ssl.create_default_context()
        if args.tls_ca:
            ctx.load_verify_locations(cafile=args.tls_ca)

    # No shell, URL token, auth file, stable secret, or privileged network setup.
    env = dict(os.environ, SS_PUBLISHER_TOKEN=secrets.token_urlsafe(32))
    server = host = None
    interrupted = 0
    def requested(signum, _frame):
        nonlocal interrupted
        interrupted = signum
    def check_stop():
        if interrupted:
            raise UserStop(interrupted)
    old_handlers = {s: signal.signal(s, requested) for s in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP)}
    try:
        server = subprocess.Popen(cmd, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE)
        port = read_ready(server, addr, args.port, check_stop)
        if tls:
            # Verify the issuing chain AND address identity from this same
            # machine before asking for a screen or sending an auth header.
            with socket.create_connection((addr, port), timeout=4) as raw:
                with ctx.wrap_socket(raw, server_hostname=addr):
                    pass
        check_stop()
        url = f'{"https" if tls else "http"}://{addr}:{port}/'
        ws = f'{"wss" if tls else "ws"}://{addr}:{port}/ws'
        pub_cmd = [sys.executable, str(publisher), '--managed-signaling', '--url', ws]
        if args.tls_ca:
            pub_cmd += ['--tls-ca', args.tls_ca]
        if args.show_cursor:
            pub_cmd += ['--show-cursor']
        host = subprocess.Popen(pub_cmd, env=env)
        print(f'Viewer ({"private LAN" if args.lan else "this machine only"}): {url}', flush=True)
        print('Choose a monitor, compare the viewer ID, then type view ID. Stop with Ctrl-C or stop.', flush=True)
        while True:
            check_stop()
            if server.poll() is not None:
                raise RuntimeError('signaling exited; ending this share')
            code = host.poll()
            if code is not None:
                return code if code >= 0 else 128 - code
            time.sleep(0.1)
    except UserStop as stop:
        return 128 + stop.signum
    finally:
        try:
            stop_child(host)
        finally:
            try:
                stop_child(server)
            finally:
                if server is not None and server.stdout is not None:
                    server.stdout.close()
                for s, old in old_handlers.items():
                    signal.signal(s, old)


def main():
    try:
        return run(cli())
    except ssl.SSLCertVerificationError:
        print('screen-share-lan: TLS verification failed. Use a certificate trusted for the selected IP; do not bypass verification.', file=sys.stderr)
    except (OSError, RuntimeError) as err:
        print(f'screen-share-lan: {err}', file=sys.stderr)
    return 1


if __name__ == '__main__':
    sys.exit(main())
