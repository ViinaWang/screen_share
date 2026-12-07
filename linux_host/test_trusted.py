import hashlib
import os
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import AsyncMock, patch
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec, utils
from dbus_next import Message, MessageType
from consent import Grants
from portal import Portal
from trusted import TrustBook, PeerProof, canonical, dtls_fingerprint, origin_from_url, CHALLENGE_TTL, LEASE_TTL


class TrustTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name)/'trust'
        self.book = TrustBook(self.path,'https://desk.example')
        self.addCleanup(lambda: self.book.close())
        self.t = 10.
        self.peer = PeerProof(self.book,'v1','b'*64, lambda:self.t)
        self.k = ec.generate_private_key(ec.SECP256R1())
        self.raw = self.k.public_key().public_bytes(serialization.Encoding.X962,serialization.PublicFormat.UncompressedPoint)
        self.key = hashlib.sha256(self.raw).hexdigest()

    def sign(self, scope='view', **changes):
        m = self.peer.challenge(scope)
        self.assertIsNotNone(m)
        m.update(changes)
        signed_host = SimpleNamespace(origin=m['origin'],host=m['host'])
        data = canonical(signed_host,m['peer'],m['scope'],m['nonce'],m['dtls'])
        sig = self.k.sign(data,ec.ECDSA(hashes.SHA256()))
        r,s = utils.decode_dss_signature(sig)
        return scope,self.raw.hex(),f'{r:064x}{s:064x}',m['nonce']

    def test_unknown_device_requires_explicit_enrolment_and_fresh_proof(self):
        proof = self.sign()
        self.assertFalse(self.peer.verify(*proof))
        self.assertTrue(self.peer.pairable(self.key))
        self.book.pair(self.key,'view')
        self.assertFalse(self.peer.verify(*proof))
        self.assertTrue(self.peer.verify(*self.sign()))
        self.assertFalse(self.peer.verify(*self.sign('control')))
        fresh = PeerProof(self.book,'v2','c'*64)
        self.assertFalse(fresh.verify(*proof))
        self.assertFalse(fresh.valid('view'))

    def test_domain_host_scope_peer_and_dtls_are_signed(self):
        self.book.pair(self.key,'control')
        for field, other in dict(origin='https://elsewhere',host='b'*32,scope='control',peer='v2',dtls='0'*64).items():
            with self.subTest(field=field):
                m = self.peer.challenge('view')
                values = dict(m)
                values[field] = other
                data = canonical(SimpleNamespace(origin=values['origin'],host=values['host']),values['peer'],values['scope'],values['nonce'],values['dtls'])
                r,s = utils.decode_dss_signature(self.k.sign(data,ec.ECDSA(hashes.SHA256())))
                self.assertFalse(self.peer.verify('view',self.raw.hex(),f'{r:064x}{s:064x}',m['nonce']))
                self.assertFalse(self.peer.valid('view'))

    def test_expiry_replay_revoke_and_scope(self):
        self.book.pair(self.key,'control')
        self.assertFalse(self.peer.verify(*self.sign('control')))  # view on this connection is required first
        proof = self.sign()
        self.t += CHALLENGE_TTL
        self.assertFalse(self.peer.verify(*proof))
        proof = self.sign()
        self.assertTrue(self.peer.verify(*proof))
        self.assertFalse(self.peer.verify(*proof))
        self.assertTrue(self.peer.verify(*self.sign('control')))
        self.assertTrue(self.peer.valid('control'))
        self.t += LEASE_TTL
        self.assertFalse(self.peer.valid('control'))
        self.assertFalse(self.peer.valid('view'))
        self.assertTrue(self.peer.verify(*self.sign()))
        self.book.forget(self.key)
        self.assertFalse(self.peer.valid('view'))
        self.assertFalse(self.peer.verify(*self.sign()))

    def test_renewal_needs_a_fresh_proof_before_the_old_lease_runs_out(self):
        self.book.pair(self.key,'control')
        first = self.sign()
        self.assertTrue(self.peer.verify(*first))
        self.assertTrue(self.peer.verify(*self.sign('control')))
        self.t += LEASE_TTL - 20
        self.assertTrue(self.peer.renew('view'))
        self.assertFalse(self.peer.verify(*first))
        self.assertTrue(self.peer.verify(*self.sign()))
        self.t += 21
        self.assertTrue(self.peer.valid('view'))
        self.assertFalse(self.peer.valid('control'))

    def test_persistence_and_origin_binding(self):
        origin_id = self.book.host
        self.book.pair(self.key,'view')
        self.book.close()
        with self.assertRaises(ValueError):TrustBook(self.path,'https://elsewhere')
        self.book = TrustBook(self.path,'https://desk.example')
        self.assertEqual(self.book.host,origin_id)
        self.assertTrue(self.book.allowed(self.key,'view'))

    def test_url_secure_and_canonical(self):
        self.assertEqual(origin_from_url('wss://Desk.Example:443/ws'),'https://desk.example')
        self.assertEqual(origin_from_url('wss://[::1]:444/ws'),'https://[::1]:444')
        for u in ('ws://127.0.0.1/ws','ws://desk/ws','wss://u:p@h/ws','wss://h/ws?x','https://h/ws','wss://h/view'):
            with self.subTest(u=u), self.assertRaises(ValueError):origin_from_url(u)
        os.chmod(self.path,0o755)
        with self.assertRaises(ValueError):TrustBook(self.path,'https://desk.example')

    def test_grant_never_displaces_an_owner(self):
        g = Grants()
        g.request('v1'); self.assertTrue(g.approve('v1'))
        g.request('v2'); self.assertFalse(g.approve('v2'))
        self.assertEqual(g.owner,'v1')

    def test_transport_binding(self):
        a = ':'.join(['AB']*32)
        b = ':'.join(['CD']*32)
        self.assertEqual(dtls_fingerprint(f'a=fingerprint:sha-256 {a}\r\n'),'ab'*32)
        self.assertIsNone(dtls_fingerprint(f'a=fingerprint:sha-256 {a}\r\na=fingerprint:sha-256 {b}\r\n'))
        self.assertIsNone(dtls_fingerprint('a=fingerprint:sha-1 '+a))


class LockTests(unittest.IsolatedAsyncioTestCase):
    async def test_no_desktop_no_unlock_bypass(self):
        p = Portal();p.call=AsyncMock()
        with patch.dict(os.environ,{'XDG_SESSION_TYPE':'wayland','XDG_CURRENT_DESKTOP':'Hyprland'}):
            with self.assertRaises(RuntimeError):await p.watch_lock()
        p.call.assert_not_awaited()

    async def test_already_locked_cannot_start(self):
        p = Portal()
        def reply(iface,member,*args,**kwargs):
            return SimpleNamespace(body={ 'GetNameOwner':[':1.7'],'AddMatch':[], 'GetActive':[True] }[member])
        p.call=AsyncMock(side_effect=reply)
        with patch.dict(os.environ,{'XDG_SESSION_TYPE':'wayland','XDG_CURRENT_DESKTOP':'GNOME'}):
            with self.assertRaises(RuntimeError):await p.watch_lock()
        self.assertTrue(all(c.args[1] not in ('Unlock','SetActive') for c in p.call.call_args_list))

    async def test_active_or_lost_monitor_ends_share_without_resume(self):
        p = Portal(); p.owner=':1.8'
        p.lock_owner,p.lock_service,p.lock_path=':1.7','org.gnome.ScreenSaver','/org/gnome/ScreenSaver'
        def signal(owner, active):
            return Message(message_type=MessageType.SIGNAL,sender=owner,path=p.lock_path,
                           interface=p.lock_service,member='ActiveChanged',signature='b',body=[active])
        p.signal(signal(':1.9',True));self.assertFalse(p.dead.is_set())
        p.signal(signal(':1.7',True));self.assertTrue(p.dead.is_set())
        p.signal(signal(':1.7',False));self.assertTrue(p.dead.is_set())
        p.dead.clear()
        p.signal(Message(message_type=MessageType.SIGNAL,sender='org.freedesktop.DBus',path='/org/freedesktop/DBus',
                         interface='org.freedesktop.DBus',member='NameOwnerChanged',signature='sss',
                         body=[p.lock_service,':1.7','']))
        self.assertTrue(p.dead.is_set())
