"""Run the public entry point in a fresh synthetic unpacked bundle and PTY."""
import json
import os
from pathlib import Path
import pty
import re
import shutil
import signal
import ssl
import subprocess
import sys
import tempfile
import time
import unittest
import urllib.request


SOFTWARE = Path(__file__).resolve().parent
SERVER_FIXTURE = '''#!/usr/bin/env python3
import hashlib, os, signal, sys, time
from pathlib import Path
base=Path(os.environ['SS_TEST_DIR'])
(base/'server.pid').write_text(str(os.getpid()))
token=os.environ['SS_PUBLISHER_TOKEN']
assert len(token) >= 32 and token!='not-a-session-token' and all(token not in a for a in sys.argv)
(base/'digest').write_text(hashlib.sha256(token.encode()).hexdigest())
assert '--announce-ready' in sys.argv and '127.0.0.1:7800' in sys.argv
mode=os.environ.get('SS_TEST_MODE')
if mode=='bind-error': sys.exit(3)
print('unrelated server' if mode=='bad-ready' else 'SS_READY_V1 127.0.0.1:7800',flush=True)
signal.signal(signal.SIGINT,lambda *_:sys.exit(0))
while True:time.sleep(0.1)
'''
PUBLISHER_FIXTURE = '''
import hashlib, os, signal, sys, time
from pathlib import Path
base=Path(os.environ['SS_TEST_DIR'])
if '--check-capabilities' in sys.argv:
    assert not (base/'server.pid').exists()
    print('diagnosed');sys.exit(0)
token=os.environ['SS_PUBLISHER_TOKEN']
assert hashlib.sha256(token.encode()).hexdigest()==(base/'digest').read_text()
assert '--managed-signaling' in sys.argv and 'ws://127.0.0.1:7800/ws' in sys.argv
assert all(token not in a for a in sys.argv)
(base/'publisher.pid').write_text(str(os.getpid()))
mode=os.environ.get('SS_TEST_MODE')
if mode=='cancel':sys.exit(14)
if mode=='normal':sys.exit(0)
signal.signal(signal.SIGINT,lambda *_:sys.exit(0))
while True:time.sleep(0.1)
'''


class LaunchTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = Path(tmp.name)
        self.host = self.dir/'linux_host'
        self.host.mkdir()
        shutil.copy2(SOFTWARE/'launcher.py', self.host/'launcher.py')
        (self.dir/'screen-share-lan').symlink_to('linux_host/launcher.py')
        (self.dir/'screen-share-signal').write_text(SERVER_FIXTURE)
        (self.dir/'screen-share-signal').chmod(0o755)
        (self.host/'publisher.py').write_text(PUBLISHER_FIXTURE)
        self.master, self.slave = pty.openpty()
        self.addCleanup(os.close, self.master)
        self.addCleanup(os.close, self.slave)

    def launch(self, mode, *args):
        # Put the active Python (and its native publisher deps) first for the
        # packaged script's /usr/bin/env python3 shebang.
        env = dict(os.environ, SS_TEST_DIR=str(self.dir), SS_TEST_MODE=mode,
                   SS_PUBLISHER_TOKEN='not-a-session-token', XDG_CURRENT_DESKTOP='Hyprland',
                   PATH=os.path.dirname(sys.executable)+os.pathsep+os.environ['PATH'])
        proc = subprocess.Popen([str(self.dir/'screen-share-lan'), *args], stdin=self.slave,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, env=env)
        def cleanup():
            if proc.poll() is None:
                proc.terminate()
                proc.wait(8)
            proc.stdout.close()
        self.addCleanup(cleanup)
        return proc

    def wait_pid(self, role):
        path = self.dir/f'{role}.pid'
        for _ in range(150):
            if path.exists() and path.read_text():
                return int(path.read_text())
            time.sleep(.02)
        self.fail(f'{role} did not start')

    def assert_stopped(self, role):
        pid = self.wait_pid(role)
        with self.assertRaises(ProcessLookupError):
            os.kill(pid, 0)

    def test_diagnostics_open_no_listener(self):
        p = self.launch('inspect','--check-capabilities')
        self.assertEqual(p.wait(8),0)
        self.assertIn(b'diagnosed',p.stdout.read())
        self.assertFalse((self.dir/'server.pid').exists())

    def test_rejects_unsafe_bindings_and_lan_without_tls(self):
        for args in (('--lan','0.0.0.0'),('--lan','203.0.113.1'),('--lan','127.0.0.1'),
                     ('--lan','10.0.0.8'),('--port','65536')):
            with self.subTest(args=args):
                p = self.launch('invalid',*args)
                self.assertNotEqual(p.wait(5),0)
                self.assertFalse((self.dir/'server.pid').exists())

    def test_readiness_owned_by_child(self):
        for mode in ('bad-ready','bind-error'):
            with self.subTest(mode=mode):
                p = self.launch(mode)
                self.assertNotEqual(p.wait(8),0)
                self.assertFalse((self.dir/'publisher.pid').exists())
                self.assert_stopped('server')

    def test_new_private_session_and_normal_stop(self):
        digests = []
        for _ in range(2):
            p = self.launch('normal','--show-cursor')
            self.assertEqual(p.wait(8),0)
            self.assert_stopped('server')
            text = p.stdout.read()
            self.assertIn(b'http://127.0.0.1:7800/',text)
            self.assertNotIn(b'not-a-session-token',text)
            self.assertNotIn(b'token=',text)
            digests.append((self.dir/'digest').read_text())
        self.assertNotEqual(*digests)

    def test_picker_cancel_stops_owned_listener(self):
        p = self.launch('cancel')
        self.assertEqual(p.wait(8),14)
        self.assert_stopped('server')
        self.assert_stopped('publisher')

    def test_signal_death_stops_publisher(self):
        p = self.launch('wait')
        self.wait_pid('publisher')
        os.kill(self.wait_pid('server'), signal.SIGTERM)
        self.assertNotEqual(p.wait(8),0)
        self.assert_stopped('publisher')

    def test_ctrl_c_reaps_both_children(self):
        p = self.launch('wait')
        self.wait_pid('publisher')
        p.send_signal(signal.SIGINT)
        self.assertEqual(p.wait(8),130)
        self.assert_stopped('server')
        self.assert_stopped('publisher')

    def install_real_pair(self):
        # Keep all production code, except the actual physical source/picker.
        # The fixture is generated in the temporary bundle, not shipped or
        # selected by any mode of the production application.
        shutil.copy2(os.environ['SCREEN_SHARE_TEST_SIGNAL'], self.dir/'screen-share-signal')
        for path in SOFTWARE.glob('*.py'):
            if not path.name.startswith('test_'):
                shutil.copy2(path,self.host/path.name)
        with (self.host/'portal.py').open('a') as f:
            f.write("""
class FixturePortal:
    def __init__(self):
        self.controls=False; self.dead=asyncio.Event(); self.node=1; self.size=(320,240)
    async def connect(self):pass
    async def start_checked(self,want_input,**options):
        assert not want_input and not options['monitor_lock']
    async def close(self):pass
Portal=FixturePortal
""")
        (self.host/'capture.py').write_text('from aiortc import VideoStreamTrack\nclass Capture(VideoStreamTrack):\n    def __init__(self,portal): super().__init__()\n')
    def real_pair(self, args=(), ctx=None):
        self.install_real_pair()
        p = self.launch('real','--port','0',*args)
        import selectors
        def wait_url():
            with selectors.DefaultSelector() as sel:
                sel.register(p.stdout,selectors.EVENT_READ)
                output=b''
                end=time.monotonic()+10
                while time.monotonic()<end:
                    if not sel.select(.2):continue
                    chunk=os.read(p.stdout.fileno(),8192)
                    if not chunk:break
                    output+=chunk
                    if match:=re.search(rb'Viewer \(this machine only\): (https?://127\.0\.0\.1:\d+/)',output):
                        return match[1].decode()
                self.fail(f'no local viewer URL: {output.decode()}')
        url=wait_url()
        http=urllib.request.build_opener(urllib.request.ProxyHandler({}), urllib.request.HTTPSHandler(context=ctx))
        def get(path):
            with http.open(url+path,timeout=2) as response:
                return response.read()
        for _ in range(160):
            if p.poll() is not None:
                self.fail(p.stdout.read().decode())
            info=json.loads(get('api/info'))
            if info['publisherConnected'] and info['share']['state']=='live':
                break
            time.sleep(.08)
        else:
            self.fail('authenticated publisher did not announce live')
        self.assertIn(b'id="device-dialog"',get(''))
        os.write(self.master,b'stop\n')
        self.assertEqual(p.wait(12),0)
        text=p.stdout.read()
        self.assertIn(b'Hyprland: view only',text)
        self.assertNotIn(b'token=',text)
        with self.assertRaises(OSError):
            get('api/info')

    @unittest.skipUnless(os.getenv('SCREEN_SHARE_TEST_SIGNAL'), 'set SCREEN_SHARE_TEST_SIGNAL for packaged acceptance')
    def test_real_binary_real_native_publisher_with_fixture_capture(self):
        self.real_pair()

    def certs(self, ip):
        # Test-only local CA and leaf in the private temporary directory. They
        # are never installed in a trust store or included in the product.
        def openssl(*args):
            subprocess.run(['openssl',*args],cwd=self.dir,check=True,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
        key=['-newkey','ec','-pkeyopt','ec_paramgen_curve:P-256','-nodes']
        openssl('req','-x509','-new',*key,'-keyout','ca.key','-out','ca.pem','-days','1','-subj','/CN=Launcher fixture CA',
                '-addext','basicConstraints=critical,CA:TRUE','-addext','keyUsage=critical,keyCertSign,cRLSign')
        openssl('req','-new',*key,'-keyout','leaf.key','-out','leaf.csr','-subj','/CN=fixture')
        (self.dir/'ext').write_text(f'subjectAltName=IP:{ip}\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=serverAuth\nbasicConstraints=critical,CA:FALSE\n')
        openssl('x509','-req','-in','leaf.csr','-CA','ca.pem','-CAkey','ca.key','-CAcreateserial',
                '-days','1','-extfile','ext','-out','leaf.pem')
        return ['--tls-cert',str(self.dir/'leaf.pem'),'--tls-key',str(self.dir/'leaf.key')]

    @unittest.skipUnless(os.getenv('SCREEN_SHARE_TEST_SIGNAL'), 'set SCREEN_SHARE_TEST_SIGNAL for packaged acceptance')
    def test_real_https_and_scoped_ca(self):
        args = self.certs('127.0.0.1')
        ca = str(self.dir/'ca.pem')
        self.real_pair([*args, '--tls-ca',ca], ssl.create_default_context(cafile=ca))

    @unittest.skipUnless(os.getenv('SCREEN_SHARE_TEST_SIGNAL'), 'set SCREEN_SHARE_TEST_SIGNAL for packaged acceptance')
    def test_real_tls_rejects_untrusted_and_ip_mismatch_before_picker(self):
        args = self.certs('127.0.0.2')
        shutil.copy2(os.environ['SCREEN_SHARE_TEST_SIGNAL'], self.dir/'screen-share-signal')
        for check in ([], ['--tls-ca', str(self.dir/'ca.pem')]):
            with self.subTest(check=check):
                p=self.launch('real','--port','0',*args,*check)
                self.assertEqual(p.wait(10),1)
                output=p.stdout.read()
                self.assertIn(b'TLS verification failed',output)
                self.assertNotIn(b'Viewer (',output)
                self.assertFalse((self.dir/'publisher.pid').exists())


if __name__ == '__main__':
    unittest.main()
