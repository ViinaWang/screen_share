"""Bounded exchange-v1 for a locally enabled viewer. The protocol never handles local paths."""
from dataclasses import dataclass
import asyncio
import json
import os
import re
import stat
import tempfile
import unicodedata
import uuid

LABEL = 'exchange-v1'
CHUNK = 16 * 1024
FILE_LIMIT = 32 * 1024 * 1024
TEXT_LIMIT = 64 * 1024
BUFFER_LIMIT = 256 * 1024
TIMEOUT = 90
RETAIN = 300
MAX_PEERS = 3
ID = re.compile(r'[0-9a-fA-F-]{36}')


@dataclass(frozen=True)
class Offer:
    id: str
    kind: str
    name: str
    size: int

    @classmethod
    def parse(cls, raw):
        ident, kind, name, size = (raw.get(k) for k in ('id', 'kind', 'name', 'size'))
        if not isinstance(ident, str) or not ID.fullmatch(ident):
            return
        if kind not in ('file', 'text') or type(size) is not int:
            return
        if not 0 <= size <= (TEXT_LIMIT if kind == 'text' else FILE_LIMIT):
            return
        if not isinstance(name, str) or not name or name in ('.', '..'):
            return
        if any(c in '/\\' or unicodedata.category(c) in ('Cc', 'Cs') or
               '\u202a' <= c <= '\u202e' or '\u2066' <= c <= '\u2069' for c in name):
            return
        if len(name.encode('utf-16-le')) > 256:  # Match the browser's UTF-16 name limit.
            return
        return cls(ident, kind, name, size)

    def describe(self):
        # Don't pass a peer's file name directly to a terminal or interpret it as a path.
        return f'{self.kind} {ascii(self.name)} ({self.size} bytes)'


@dataclass
class Transfer:
    offer: Offer
    data: bytes | bytearray | None = None
    phase: str = 'offered'


def read_local(path, limit):
    """Only a regular local file chosen by the host; don't block on FIFOs or follow a final symlink."""
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC)
    with os.fdopen(fd, 'rb') as stream:
        info = os.fstat(stream.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_size > limit:
            raise ValueError('Select a regular file within the size limit.')
        data = stream.read(limit + 1)
        if len(data) > limit:
            raise ValueError('File exceeds the size limit.')
        return data


def save_new(path, data):
    """An explicit local destination. Never overwrite any existing file, link, or device."""
    folder = os.path.dirname(path) or '.'
    temp = None
    try:
        with tempfile.NamedTemporaryFile(dir=folder, prefix='.screen-share-', delete=False) as stream:
            temp = stream.name
            stream.write(data)
            stream.flush()
            os.fsync(stream.fileno())
        # Publish only complete contents, never replacing even an existing symlink.
        os.link(temp, path)
    finally:
        if temp:
            os.unlink(temp)


class Exchange:
    def __init__(self, channel, notice, on_close):
        self.channel = channel
        self.notice = notice
        self.on_close = on_close
        self.incoming = self.outgoing = self.received = None
        self.timer = self.retain = self.sending = None
        self.closed = False
        channel.on('open', self.opened)
        channel.on('message', self.message)
        channel.on('close', self.close)

    def opened(self):
        if not self.closed:
            self.notice('Exchange is ready.')

    @property
    def busy(self):
        return bool(self.incoming or self.outgoing or self.received)

    def send(self, value):
        if self.closed or self.channel.readyState != 'open':
            return False
        try:
            self.channel.send(json.dumps(value, separators=(',', ':')) if isinstance(value, dict) else value)
            return True
        except Exception:
            self.close()
            return False

    def touch(self):
        if self.timer:
            self.timer.cancel()
        self.timer = asyncio.get_running_loop().call_later(TIMEOUT, self.cancel, 'Transfer timed out.')

    def reset(self):
        if self.timer:
            self.timer.cancel()
        if self.sending and self.sending is not asyncio.current_task():
            self.sending.cancel()
        self.timer = self.sending = self.incoming = self.outgoing = None

    def discard(self):
        if self.retain:
            self.retain.cancel()
        self.retain = self.received = None

    def close(self):
        if self.closed:
            return
        self.closed = True
        self.reset()
        self.discard()
        if self.channel.readyState not in ('closing', 'closed'):
            self.channel.close()
        self.on_close()

    def cancel(self, status='Transfer cancelled.'):
        item = self.incoming or self.outgoing
        if item:
            self.send({'op': 'cancel', 'id': item.offer.id})
        self.reset()
        self.notice(status)

    def accept(self, ident):
        item = self.incoming
        if not item or item.offer.id != ident or item.phase != 'offered':
            return False
        item.data = bytearray()
        item.phase = 'receiving'
        if not self.send({'op': 'accept', 'id': ident}):
            self.reset()
            return False
        self.touch()
        return True

    def offer(self, kind, name, data):
        offer = Offer.parse(dict(id=str(uuid.uuid4()), kind=kind, name=name, size=len(data)))
        if self.busy or not offer:
            return False
        if kind == 'text':
            data.decode('utf-8')
        if not self.send(dict(op='offer', **vars(offer))):
            return False
        self.outgoing = Transfer(offer, data)
        self.touch()
        self.notice(f'Offered {offer.describe()}; waiting for recipient.')
        return True

    def message(self, wire):
        if self.closed:
            return
        if isinstance(wire, bytes):
            i = self.incoming
            if not i or i.phase != 'receiving' or not wire or len(wire) != min(CHUNK, i.offer.size - len(i.data)):
                self.cancel('Unexpected chunk; transfer discarded.')
                return
            i.data.extend(wire)
            self.touch()
            return
        if not isinstance(wire, str) or len(wire) > 1024:
            self.cancel('Invalid message; transfer discarded.')
            return
        try:
            msg = json.loads(wire)
        except (ValueError, RecursionError):
            return
        if not isinstance(msg, dict) or not isinstance(msg.get('id'), str) or not ID.fullmatch(msg['id']):
            return
        op, ident = msg.get('op'), msg['id']
        if op == 'offer':
            offer = Offer.parse(msg)
            if not offer or self.busy:
                self.send({'op': 'cancel', 'id': ident})
                return
            self.incoming = Transfer(offer)
            self.touch()
            self.notice(f'Incoming {offer.describe()}. Offer ID: {ident}')
            return
        item = self.incoming or self.outgoing
        if not item or item.offer.id != ident:
            return
        if op == 'cancel':
            self.reset()
            self.notice('Other person cancelled.')
        elif op == 'accept' and self.outgoing and item.phase == 'offered':
            item.phase = 'sending'
            self.touch()
            self.sending = asyncio.create_task(self.transmit(item))
        elif op == 'ack' and self.outgoing and item.phase == 'done':
            self.reset()
            self.notice('Recipient confirmed receipt.')
        elif op == 'end' and self.incoming:
            if item.phase != 'receiving' or len(item.data) != item.offer.size:
                self.cancel('Incomplete transfer discarded.')
                return
            if item.offer.kind == 'text':
                try:
                    item.data.decode('utf-8')
                except UnicodeError:
                    self.cancel('Invalid UTF-8 text discarded.')
                    return
            if not self.send({'op': 'ack', 'id': ident}):
                return
            self.reset()
            self.received = item
            self.retain = asyncio.get_running_loop().call_later(RETAIN, self.expire_delivery)
            self.notice(f'Received {item.offer.describe()}. Offer ID: {ident}; ready to save, not written.')

    def expire_delivery(self):
        self.discard()
        self.notice('Unsaved delivery expired.')

    async def transmit(self, item):
        for offset in range(0, item.offer.size, CHUNK):
            while self.channel.bufferedAmount > BUFFER_LIMIT:
                await asyncio.sleep(0.015)
            if item is not self.outgoing:
                return
            if not self.send(item.data[offset:offset+CHUNK]):
                return
            self.touch()
            # Yield even with an empty socket buffer, so stop/revoke remains responsive.
            await asyncio.sleep(0)
        if item is not self.outgoing:
            return
        item.phase = 'done'
        if self.send({'op': 'end', 'id': item.offer.id}):
            self.touch()
