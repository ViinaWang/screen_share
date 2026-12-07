"""Origin-bound, opt-in public-key allowlist. No camera, portal or network I/O."""
import fcntl
import hashlib
import json
import os
import re
import secrets
import sqlite3
import stat
import time
from pathlib import Path
from urllib.parse import urlsplit

from cryptography.exceptions import InvalidSignature
from cryptography.hazmat.primitives import hashes
from cryptography.hazmat.primitives.asymmetric import ec, utils

CHALLENGE_TTL = 20
LEASE_TTL = 120
RENEW_AHEAD = 40
PAIR_TTL = 120


def origin_from_url(url):
    u = urlsplit(url)
    if (u.scheme != 'wss' or not u.hostname or u.username is not None or u.password is not None
            or u.path != '/ws' or u.query or u.fragment or not u.hostname.isascii()
            or not re.fullmatch(r'[A-Za-z0-9.:-]+', u.hostname)):
        raise ValueError('Trusted viewers require wss://host/ws and the matching HTTPS viewer.')
    host = f'[{u.hostname}]' if ':' in u.hostname else u.hostname
    return 'https://' + host + (f':{u.port}' if u.port not in (None, 443) else '')


def dtls_fingerprint(sdp):
    # A successful proof must match the browser's own negotiated transport, not a
    # fingerprint merely reported by that browser in a data-channel message.
    values = {m.replace(':', '').lower() for m in re.findall(
        r'^a=fingerprint:sha-256 ((?:[0-9a-f]{2}:){31}[0-9a-f]{2})\r?$', sdp, re.I | re.M)}
    return values.pop() if len(values) == 1 else None


class TrustBook:
    """Private, single-writer directory; only public-key fingerprints can grant access."""
    def __init__(self, directory, origin):
        path = Path(directory)
        path.mkdir(mode=0o700, exist_ok=True)
        mode = path.lstat()
        if not stat.S_ISDIR(mode.st_mode) or mode.st_uid != os.geteuid() or mode.st_mode & 0o077:
            raise ValueError('Use a private (0700), user-owned trust directory.')
        name = path / 'viewers.sqlite'
        self.fd = os.open(name, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
        self.db = None
        try:
            mode = os.fstat(self.fd)
            if not stat.S_ISREG(mode.st_mode) or mode.st_uid != os.geteuid() or mode.st_mode & 0o077:
                raise ValueError('Unsafe trust database ownership or permissions.')
            fcntl.flock(self.fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            self.db = sqlite3.connect(name)
            with self.db:
                self.db.execute('CREATE TABLE IF NOT EXISTS host (id INTEGER PRIMARY KEY CHECK(id=1), origin TEXT, uuid TEXT)')
                self.db.execute('CREATE TABLE IF NOT EXISTS devices (fingerprint TEXT PRIMARY KEY, scope TEXT NOT NULL CHECK(scope IN (\'view\',\'control\')))')
                self.db.execute('INSERT OR IGNORE INTO host VALUES (1, ?, ?)', (origin, secrets.token_hex(16)))
                self.origin, self.host = self.db.execute('SELECT origin, uuid FROM host WHERE id=1').fetchone()
                if self.origin != origin or not re.fullmatch('[a-f0-9]{32}', self.host):
                    raise ValueError('Trust database does not belong to this origin.')
        except BaseException:
            self.close()
            raise
        self._devices = dict(self.db.execute('SELECT fingerprint, scope FROM devices'))

    def close(self):
        if self.db is not None:
            self.db.close()
        os.close(self.fd)

    def allowed(self, key, scope):
        allowed = self._devices.get(key)
        return bool(allowed and scope in ('view','control') and (allowed == 'control' or scope == 'view'))

    def pair(self, key, scope):
        if not re.fullmatch('[a-f0-9]{64}', key) or scope not in ('view', 'control'):
            raise ValueError('Invalid public key fingerprint or scope.')
        with self.db:
            if not self.allowed(key, 'view') and self.db.execute('SELECT COUNT(*) FROM devices').fetchone()[0] >= 64:
                raise ValueError('Trust list full. Forget a device first.')
            self.db.execute('INSERT OR REPLACE INTO devices VALUES (?,?)', (key, scope))
        self._devices[key] = scope

    def forget(self, key):
        with self.db:
            changed = self.db.execute('DELETE FROM devices WHERE fingerprint=?', (key,)).rowcount != 0
        self._devices.pop(key, None)
        return changed

    def devices(self):
        return list(self.db.execute('SELECT fingerprint, scope FROM devices ORDER BY fingerprint'))


def canonical(book, peer, scope, nonce, dtls):
    return json.dumps(['screen-share/trust/v1', book.origin, book.host, peer, scope, nonce, dtls],
                      ensure_ascii=True, separators=(',', ':')).encode('ascii')


class PeerProof:
    """Ephemeral proof and lease state for precisely one open DTLS connection."""
    def __init__(self, book, peer, dtls, clock=time.monotonic):
        self.book, self.peer, self.dtls, self.clock = book, peer, dtls, clock
        self.pending, self.lease = {}, {}
        self.candidate = None
        self.key = None

    def challenge(self, scope):
        if scope not in ('view', 'control') or not self.dtls:
            return None
        now = self.clock()
        challenge = self.pending.get(scope)
        if challenge and challenge[1] > now:
            return None
        nonce = secrets.token_hex(32)
        self.pending[scope] = (nonce, now + CHALLENGE_TTL)
        return dict(t='trustChallenge', host=self.book.host, origin=self.book.origin, peer=self.peer,
                    scope=scope, nonce=nonce, dtls=self.dtls)

    def verify(self, scope, public, signature, nonce):
        if scope not in ('view', 'control'):
            return False
        challenge = self.pending.get(scope)
        if (not challenge or not isinstance(nonce, str) or nonce != challenge[0]
                or challenge[1] <= self.clock()):
            return False
        self.pending.pop(scope)  # one attempt per challenge, even for an invalid signature
        if (not isinstance(public, str) or not re.fullmatch(r'04[a-f0-9]{128}', public)
                or not isinstance(signature, str) or not re.fullmatch(r'[a-f0-9]{128}', signature)):
            return False
        raw = bytes.fromhex(public)
        fingerprint = hashlib.sha256(raw).hexdigest()
        if self.key is not None and fingerprint != self.key:
            return False
        try:
            key = ec.EllipticCurvePublicKey.from_encoded_point(ec.SECP256R1(), raw)
            der = utils.encode_dss_signature(int(signature[:64], 16), int(signature[64:], 16))
            key.verify(der, canonical(self.book, self.peer, scope, nonce, self.dtls), ec.ECDSA(hashes.SHA256()))
        except (ValueError, InvalidSignature):
            return False
        if scope == 'view':
            self.candidate = fingerprint, self.clock() + PAIR_TTL
        if not self.book.allowed(fingerprint, scope) or (scope == 'control' and not self.valid('view')):
            return False
        self.key = fingerprint
        self.lease[scope] = self.clock() + LEASE_TTL
        return True

    def pairable(self, fingerprint):
        return bool(self.candidate and self.candidate[0] == fingerprint and self.candidate[1] > self.clock())

    def valid(self, scope):
        return self.key is not None and self.lease.get(scope, 0) > self.clock() and self.book.allowed(self.key, scope)

    def renew(self, scope):
        return self.valid(scope) and self.lease[scope] - self.clock() < RENEW_AHEAD

    def release_control(self):
        self.lease.pop('control', None)
        self.pending.pop('control', None)
