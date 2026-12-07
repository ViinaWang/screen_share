"""Run a CI-built signaling executable on loopback only, with no capture or real credentials."""
import json
import os
from pathlib import Path
import re
import secrets
import socket
import subprocess
import sys
import tempfile
import time
import urllib.request


def check(exe):
    exe = str(Path(exe).resolve(strict=True))
    version = subprocess.check_output([exe, '--version'], text=True, timeout=8).strip()
    with socket.socket() as probe:
        probe.bind(('127.0.0.1', 0))
        port = probe.getsockname()[1]
    with tempfile.TemporaryDirectory() as working:
        env = {'PATH': os.environ.get('PATH', ''), 'SS_PUBLISHER_TOKEN': secrets.token_hex(32)}
        proc = subprocess.Popen([exe, '--listen', f'127.0.0.1:{port}'], cwd=working, env=env,
                                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
            def read(path):
                with opener.open(f'http://127.0.0.1:{port}'+path, timeout=2) as resp:
                    assert resp.status == 200
                    return resp.read()
            for _ in range(80):
                if proc.poll() is not None:
                    raise RuntimeError(f'Signaling exited: {proc.returncode}')
                try:
                    info = json.loads(read('/api/info'))
                    break
                except OSError:
                    time.sleep(.1)
            else:
                raise RuntimeError('Loopback did not become ready')
            assert info['share']['state'] == 'offline' and info['viewers'] == 0
            assert json.loads(read('/api/time'))['serverTime'] > 0
            page = read('/').decode()
            assert 'id="device-dialog"' in page, 'embedded viewer missing or placeholder'
            js = re.search(r'<script[^>]*src="(/assets/[^"]+\.js)"', page)
            assert js and len(read(js.group(1))) > 1024, 'embedded viewer script missing'
            print(f'PASS: {version}: offline status, time API, embedded viewer and JavaScript outside the source tree.')
        finally:
            proc.terminate()
            try: proc.wait(timeout=5)
            except subprocess.TimeoutExpired: proc.kill(); proc.wait()


if __name__ == '__main__':
    check(sys.argv[1])
