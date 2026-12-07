"""Run a CI-built signaling executable on loopback only, with no capture or real credentials."""
import json
import os
from html.parser import HTMLParser
from pathlib import Path
import re
import secrets
import socket
import subprocess
import sys
import tempfile
import time
import urllib.request
from urllib.parse import urljoin, urlsplit


class BundledAssets(HTMLParser):
    """Collect actual module/stylesheet URLs regardless of attribute order or relative base."""
    def __init__(self):
        super().__init__()
        self.assets = []

    def handle_starttag(self, tag, attrs):
        a = dict(attrs)
        if tag == 'script' and a.get('type') == 'module':
            kind, ref = 'entry', a.get('src')
        elif tag == 'link' and a.get('rel') in ('modulepreload', 'stylesheet'):
            kind, ref = a['rel'], a.get('href')
        else:
            return
        if not ref:
            raise ValueError(f'Bundled {kind} has no URL')
        # Only read files from the test service. Both Vite's "./assets/..." and
        # absolute "/assets/..." resolve relative to the served index at "/".
        u = urlsplit(ref)
        if u.scheme or u.netloc or u.query or u.fragment:
            raise ValueError(f'Expected a local bundled {kind}, got {ref!r}')
        name = urljoin('/', ref)
        ext = 'css' if kind == 'stylesheet' else 'js'
        if not re.fullmatch(r'/assets/[A-Za-z0-9_.-]+\.' + ext, name):
            raise ValueError(f'Unexpected {kind} URL {ref!r}')
        self.assets.append((kind, name))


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
            def read(path, types=None):
                with opener.open(f'http://127.0.0.1:{port}'+path, timeout=2) as resp:
                    assert resp.status == 200
                    if types and resp.headers.get_content_type() not in types:
                        raise ValueError(f'Unexpected Content-Type for {path}: {resp.headers.get_content_type()}')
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
            references = BundledAssets()
            references.feed(page)
            references.close()
            assert any(k == 'entry' for k, _ in references.assets), 'no embedded module entry in index.html'
            assert any(k == 'stylesheet' for k, _ in references.assets), 'no embedded CSS in index.html'
            for kind, path in references.assets:
                types = {'text/css'} if kind == 'stylesheet' else {'application/javascript', 'text/javascript'}
                content = read(path, types)
                assert len(content) > (1024 if kind == 'entry' else 0), f'Missing or empty bundle: {path}'
            print(f'PASS: {version}: offline status, time API, embedded viewer and {len(references.assets)} referenced assets outside the source tree.')
        finally:
            proc.terminate()
            try: proc.wait(timeout=5)
            except subprocess.TimeoutExpired: proc.kill(); proc.wait()


if __name__ == '__main__':
    check(sys.argv[1])
