"""Private desktop IPC + authenticated real-server tests. Only compositor/capture are synthetic."""
import asyncio
import io
import json
import os
from pathlib import Path
import secrets
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import Mock

import aiohttp
from desktop_bridge import Operator, start_options

HERE = Path(__file__).resolve().parent
TOKEN = 'a'*64
START = dict(version=1,url='ws://127.0.0.1:7800/ws',bearer=TOKEN,ca=None,cursor=False,source='monitor')


class Boundaries(unittest.IsolatedAsyncioTestCase):
    def test_refuses_ambient_secrets_wildcards_remote_http_and_query_credentials(self):
        for d in (dict(version=2),dict(bearer=''),dict(url='ws://0.0.0.0:7800/ws'),
                  dict(url='ws://192.168.1.20:7800/ws'),dict(url='wss://8.8.8.8:7800/ws'),
                  dict(url='ws://127.0.0.1:7800/ws?token=private'),dict(url='ws://user@127.0.0.1:7800/ws'),
                  dict(ca='./untrusted-path'),dict(cursor=1),dict(allow_control=True),dict(source='either')):
            with self.subTest(d=d), self.assertRaises(ValueError):
                start_options(dict(START,**d))
        self.assertEqual(start_options(dict(START,url='wss://10.0.0.11:7789/ws',ca='/etc/test.pem'))[0].hostname,'10.0.0.11')

    def test_hyprland_gui_does_not_advertise_cli_exchange(self):
        from publisher import Host
        portal=Mock(controls=False)
        gui=Host(portal,None,None,desktop='hyprland',managed=True,operator=Operator(io.StringIO()))
        cli=Host(portal,None,None,desktop='hyprland',managed=True,exchange_mode=True)
        self.assertEqual(gui.native_mode,'view-only')
        self.assertEqual(cli.native_mode,'hyprland-view')

    async def test_operator_has_no_terminal_command_or_remote_input_surface(self):
        for action in ('view','control','approve','trust','exchange-on','accept','save','send-file'):
            reader=asyncio.StreamReader()
            reader.feed_data((json.dumps(dict(action=action,id='v1'))+'\n').encode())
            reader.feed_eof()
            with self.subTest(action=action),self.assertRaises(ValueError):
                await Operator(io.StringIO()).input(reader)

    async def test_nonmatching_or_ended_viewer_never_admitted(self):
        gui = Operator(io.StringIO())
        host=Mock(sharing=False,known={'v1':False})
        async def consume():
            task=asyncio.create_task(gui.decisions(host))
            await asyncio.sleep(.01)
            task.cancel()
            await asyncio.gather(task,return_exceptions=True)
        gui.queue.put_nowait(('admit','v1'));await consume()
        self.assertFalse(host.known['v1']);host.offer.assert_not_called()
        host.sharing=True
        gui.queue.put_nowait(('admit','v2'));await consume()
        self.assertFalse(host.known['v1']);host.offer.assert_not_called()


class RealParts(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        if not os.getenv('SCREEN_SHARE_TEST_SIGNAL'):
            self.skipTest('set SCREEN_SHARE_TEST_SIGNAL to the matching, Viewer-bundled executable')
        tmp=tempfile.TemporaryDirectory(); self.addCleanup(tmp.cleanup)
        self.base=Path(tmp.name)
        for p in HERE.glob('*.py'):
            if not p.name.startswith('test_'):shutil.copy2(p,self.base/p.name)
        with (self.base/'portal.py').open('a') as f:
            f.write("""
class SyntheticPortal:
    def __init__(self): self.controls=False;self.dead=asyncio.Event();self.node=1;self.size=(320,240)
    async def connect(self):pass
    async def start_checked(self,want_input,*,monitor_lock,show_cursor):
        assert not want_input and not monitor_lock
        from pathlib import Path
        Path(__file__).with_name('picker-called').touch()
        if Path(__file__).with_name('cancel-picker').exists(): raise RuntimeError('System sharing request declined or cancelled')
        if Path(__file__).with_name('hold-picker').exists(): await asyncio.Event().wait()
    async def start_window_checked(self, *, show_cursor):
        from pathlib import Path
        Path(__file__).with_name('window-picker-called').touch()
    async def close(self):
        from pathlib import Path
        Path(__file__).with_name('closed').touch()
Portal=SyntheticPortal
""")
        (self.base/'capture.py').write_text("from aiortc import VideoStreamTrack\nclass Capture(VideoStreamTrack):\n def __init__(self,portal): super().__init__()\n")
        self.token=secrets.token_hex(32)
        self.server=await asyncio.create_subprocess_exec(os.environ['SCREEN_SHARE_TEST_SIGNAL'],'--listen','127.0.0.1:0',
                            '--announce-ready',env=dict(os.environ,SS_PUBLISHER_TOKEN=self.token),
                            stdin=asyncio.subprocess.DEVNULL,stdout=asyncio.subprocess.PIPE,stderr=asyncio.subprocess.DEVNULL)
        self.addAsyncCleanup(self.stop_server)
        ready=await asyncio.wait_for(self.server.stdout.readline(),8)
        self.addr=ready.decode().strip().split()[1]
        self.client=aiohttp.ClientSession()
        self.addAsyncCleanup(self.client.close)
        self.bridge=None
        self.addAsyncCleanup(self.stop_bridge)

    async def stop_server(self):
        if self.server.returncode is None:
            self.server.terminate()
            await self.server.wait()

    async def stop_bridge(self):
        if self.bridge is None:return
        if not self.bridge.stdin.is_closing():self.bridge.stdin.close()
        if self.bridge.returncode is None:
            try:await asyncio.wait_for(self.bridge.wait(),3)
            except TimeoutError:self.bridge.kill();await self.bridge.wait()

    async def start(self, **kwargs):
        self.bridge=await asyncio.create_subprocess_exec(sys.executable,'-E','-s','-u',str(self.base/'desktop_bridge.py'),
                      stdin=asyncio.subprocess.PIPE,stdout=asyncio.subprocess.PIPE,stderr=asyncio.subprocess.PIPE,
                      env=dict(os.environ,XDG_CURRENT_DESKTOP='Hyprland'))
        await self.send(dict(START,**dict({'url':'ws://'+self.addr+'/ws','bearer':self.token},**kwargs)))

    async def send(self,msg):
        self.bridge.stdin.write((json.dumps(msg)+'\n').encode())
        await self.bridge.stdin.drain()

    async def status(self):
        raw=await asyncio.wait_for(self.bridge.stdout.readline(),10)
        self.assertTrue(raw);self.assertNotIn(self.token.encode(),raw);return json.loads(raw)

    async def test_authenticated_real_viewer_is_pending_until_local_click(self):
        await self.start()
        self.assertEqual(await self.status(),{'type':'live'})
        async with self.client.get('http://'+self.addr+'/') as res:
            self.assertIn('device-dialog',await res.text())
        async with self.client.ws_connect('ws://'+self.addr+'/ws') as viewer:
            welcome=await viewer.receive_json(timeout=3);vid=welcome['viewerId']
            await viewer.send_json({'type':'requestOffer'})
            self.assertEqual(await self.status(),{'type':'viewers','peers':[{'id':vid,'admitted':False}]})
            # Even a requesting client to the real embedded-Viewer protocol receives no media offer.
            while True:
                try: message=await viewer.receive_json(timeout=.15)
                except TimeoutError:break
                self.assertNotEqual(message['type'],'offer')
            await self.send(dict(action='admit',id=vid))
            self.assertEqual(await self.status(),{'type':'viewers','peers':[{'id':vid,'admitted':True}]})
            await self.send(dict(action='remove',id=vid))
            self.assertEqual(await self.status(),{'type':'viewers','peers':[]})
        await self.stop_bridge()
        self.assertEqual(self.bridge.returncode,0)
        self.assertTrue((self.base/'closed').exists())
        self.assertNotIn(self.token.encode(),await self.bridge.stderr.read())

    async def test_explicit_window_source_does_not_widen_to_monitor(self):
        await self.start(source='window')
        self.assertEqual((await self.status())['type'],'live')
        self.assertTrue((self.base/'window-picker-called').is_file())
        self.assertFalse((self.base/'picker-called').is_file())
        async with self.client.get('http://'+self.addr+'/api/info') as r:
            self.assertEqual((await r.json())['share']['title'],'Wayland window')

    async def test_parent_exit_interrupts_pending_picker(self):
        (self.base/'hold-picker').touch()
        await self.start()
        for _ in range(150):
            if (self.base/'picker-called').is_file():break
            await asyncio.sleep(.03)
        self.assertTrue((self.base/'picker-called').exists())
        await self.stop_bridge()
        self.assertTrue((self.base/'closed').exists()); self.assertEqual(self.bridge.returncode,0)
        self.assertEqual(await self.bridge.stdout.read(),b'')

    async def test_picker_cancel_reports_visible_reason_not_live(self):
        (self.base/'cancel-picker').touch()
        await self.start()
        result=await self.status()
        self.assertEqual(result['type'],'error');self.assertIn('cancelled',result['message'])
        self.assertEqual(await self.bridge.wait(),1);self.assertTrue((self.base/'closed').exists())

    async def test_bad_publisher_auth_cannot_report_live_or_offer(self):
        await self.start(bearer='b'*64)
        result=await self.status()
        self.assertEqual(result['type'],'error');self.assertIn('refused',result['message'].lower())
        self.assertEqual(await self.bridge.wait(),1)
        self.assertTrue((self.base/'closed').exists())

    async def trusted_pair(self, ip):
        # Test-only and process-scoped. Never modify a system trust store.
        await self.stop_server()
        tls=tempfile.TemporaryDirectory(dir=self.base);self.addCleanup(tls.cleanup)
        certs=Path(tls.name)
        def ssl_cmd(*args):
            subprocess.run(['openssl',*args],cwd=certs,check=True,stdin=subprocess.DEVNULL,
                           stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
        key=['-newkey','ec','-pkeyopt','ec_paramgen_curve:P-256','-nodes']
        ssl_cmd('req','-x509','-new',*key,'-keyout','ca.key','-out','ca.pem','-days','1',
                '-subj','/CN=Private desktop bridge fixture','-addext','basicConstraints=critical,CA:TRUE',
                '-addext','keyUsage=critical,keyCertSign,cRLSign')
        ssl_cmd('req','-new',*key,'-keyout','leaf.key','-out','leaf.csr','-subj','/CN=fixture')
        (certs/'ext').write_text('subjectAltName=IP:'+ip+'\nextendedKeyUsage=serverAuth\nbasicConstraints=CA:FALSE\n')
        ssl_cmd('x509','-req','-in','leaf.csr','-CA','ca.pem','-CAkey','ca.key','-CAcreateserial',
                '-days','1','-extfile','ext','-out','leaf.pem')
        self.server=await asyncio.create_subprocess_exec(os.environ['SCREEN_SHARE_TEST_SIGNAL'],'--listen','127.0.0.1:0',
              '--announce-ready','--tls-cert',str(certs/'leaf.pem'),'--tls-key',str(certs/'leaf.key'),
              env=dict(os.environ,SS_PUBLISHER_TOKEN=self.token),stdin=asyncio.subprocess.DEVNULL,
              stdout=asyncio.subprocess.PIPE,stderr=asyncio.subprocess.DEVNULL)
        line=await asyncio.wait_for(self.server.stdout.readline(),8)
        self.addr=line.decode().strip().split()[1]
        return str(certs/'ca.pem')

    async def test_desktop_scoped_trusted_tls_then_native_picker(self):
        ca=await self.trusted_pair('127.0.0.1')
        await self.start(url='wss://'+self.addr+'/ws',ca=ca)
        self.assertEqual(await self.status(),{'type':'live'})
        self.assertTrue((self.base/'picker-called').exists())

    async def test_desktop_tls_untrusted_and_wrong_san_never_open_picker(self):
        ca=await self.trusted_pair('127.0.0.2')
        for explicit in (None,ca):
            await self.start(url='wss://'+self.addr+'/ws',ca=explicit)
            result=await self.status()
            self.assertEqual(result['type'],'error')
            self.assertIn('TLS verification failed',result['message'])
            self.assertEqual(await self.bridge.wait(),1)
            self.assertFalse((self.base/'picker-called').exists())

    async def test_server_loss_is_visible_and_closes_portal(self):
        await self.start();self.assertEqual((await self.status())['type'],'live')
        await self.stop_server()
        self.assertEqual((await self.status())['type'],'error')
        self.assertEqual(await self.bridge.wait(),1);self.assertTrue((self.base/'closed').exists())
