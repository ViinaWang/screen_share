import asyncio
from contextlib import redirect_stdout
import io
import json
import os
from pathlib import Path
import tempfile
import unittest
import uuid
from types import SimpleNamespace
from unittest.mock import AsyncMock, Mock, patch

from aiortc import RTCPeerConnection
from exchange import CHUNK, FILE_LIMIT, LABEL, TEXT_LIMIT, Exchange, Offer, read_local, save_new
from publisher import Host


class DummyChannel:
    readyState = 'open'
    bufferedAmount = 0

    def __init__(self):
        self.callbacks = {}
        self.sent = []

    def on(self, event, callback):
        self.callbacks[event] = callback

    def send(self, payload):
        self.sent.append(payload)

    def close(self):
        self.readyState = 'closed'
        self.callbacks['close']()


async def until(check, timeout=10):
    async with asyncio.timeout(timeout):
        while not check():
            await asyncio.sleep(0.01)


class ExchangeTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.messages = []
        self.channel = DummyChannel()
        self.closed = []
        self.exchange = Exchange(self.channel, self.messages.append, lambda: self.closed.append(True))
        self.offer = dict(op='offer', id=str(uuid.uuid4()), name='hello.txt', size=3, kind='text')

    async def asyncTearDown(self):
        self.exchange.close()

    async def test_unaccepted_payload_is_discarded(self):
        self.exchange.message(json.dumps(self.offer))
        self.assertFalse(self.exchange.accept(str(uuid.uuid4())))
        self.exchange.message(b'abc')
        self.exchange.message(json.dumps(dict(op='end', id=self.offer['id'])))
        self.assertIsNone(self.exchange.received)
        self.assertEqual([json.loads(m)['op'] for m in self.channel.sent], ['cancel'])

    async def test_incomplete_and_invalid_utf8(self):
        for data in (b'ab', b'\xff\xff\xff'):
            self.exchange.message(json.dumps(self.offer))
            self.assertTrue(self.exchange.accept(self.offer['id']))
            self.exchange.message(data)
            self.exchange.message(json.dumps(dict(op='end', id=self.offer['id'])))
            self.assertIsNone(self.exchange.received)
        self.assertEqual([json.loads(m)['op'] for m in self.channel.sent],
                         ['accept', 'cancel', 'accept', 'cancel'])

    async def test_correct_text_received_only_in_memory(self):
        self.exchange.message(json.dumps(self.offer))
        self.assertTrue(self.exchange.accept(self.offer['id']))
        self.exchange.message(b'abc')
        self.exchange.message(json.dumps(dict(op='end', id=self.offer['id'])))
        self.assertEqual(self.exchange.received.data, b'abc')
        self.assertIn('not written', self.messages[-1])
        self.assertTrue(self.exchange.busy)
        self.assertFalse(self.exchange.offer('text', 'another.txt', b'abc'))
        self.exchange.discard()
        self.assertFalse(self.exchange.busy)

    async def test_closed_channel_interrupts_backpressure(self):
        self.assertTrue(self.exchange.offer('file', 'a.bin', b'1' * (CHUNK + 1)))
        offer = self.exchange.outgoing.offer
        self.channel.bufferedAmount = 10**9
        self.exchange.message(json.dumps(dict(op='accept', id=offer.id)))
        await asyncio.sleep(0)
        self.exchange.close()
        self.exchange.close()
        await asyncio.sleep(0)
        self.assertEqual(self.closed, [True])
        self.assertEqual(len(self.channel.sent), 1)
        self.assertFalse(self.exchange.busy)

    async def test_expire_both_pending_and_retained(self):
        self.exchange.message(json.dumps(self.offer))
        self.exchange.cancel('Transfer timed out.')
        self.assertFalse(self.exchange.busy)
        self.exchange.message(json.dumps(self.offer))
        self.exchange.accept(self.offer['id'])
        self.exchange.message(b'abc')
        self.exchange.message(json.dumps(dict(op='end', id=self.offer['id'])))
        self.exchange.expire_delivery()
        self.assertFalse(self.exchange.busy)

    def test_offer_limits(self):
        for bad in (dict(id='no'), dict(size=True), dict(size=TEXT_LIMIT+1), dict(kind='file', size=FILE_LIMIT+1),
                    dict(name='../a'), dict(name='q\u202e'), dict(name='q\u001b'), dict(name='😀'*65)):
            with self.subTest(bad=bad):
                self.assertIsNone(Offer.parse(dict(self.offer, **bad)))
        self.assertIsNotNone(Offer.parse(dict(self.offer, size=0, name='😀'*64)))

    def test_only_local_regular_source_and_new_destination(self):
        with tempfile.TemporaryDirectory() as root:
            d = Path(root)
            original = d / 'original'
            original.write_bytes(b'disposable')
            link = d / 'link'
            link.symlink_to(original)
            fifo = d / 'fifo'
            os.mkfifo(fifo)
            with self.assertRaises(OSError):
                read_local(link, 100)
            with self.assertRaises(ValueError):
                read_local(fifo, 100)
            with self.assertRaises(ValueError):
                read_local(original, 2)
            self.assertEqual(read_local(original, 100), b'disposable')
            for path in (link, original):
                with self.assertRaises(FileExistsError):
                    save_new(path, b'new')
            out = d / 'your local name'
            save_new(out, b'new')
            self.assertEqual(out.read_bytes(), b'new')
            self.assertEqual(out.stat().st_mode & 0o777, 0o600)
            self.assertEqual(original.read_bytes(), b'disposable')
            self.assertEqual(set(d.iterdir()), {out, original, link, fifo})

    async def test_control_session_cannot_enable_or_save_even_after_revoke(self):
        portal = SimpleNamespace(controls=True, dead=asyncio.Event())
        host = Host(portal, None, None)
        pc = Mock(connectionState='connected')
        host.pcs['test'] = pc
        host.channels['test'] = DummyChannel()
        self.assertTrue(host.input_allowed)
        portal.controls = False
        self.assertFalse(host.input_allowed)
        with redirect_stdout(io.StringIO()) as out, patch('publisher.save_new') as save:
            await host.exchange_command('exchange-on', ['test'])
            await host.exchange_command('save', ['test', self.offer['id'], 'must-not-read'])
        self.assertIn('Stop and start without --allow-control.', out.getvalue())
        pc.createDataChannel.assert_not_called()
        save.assert_not_called()
        self.assertEqual(host.exchange, {})

    async def test_exchange_session_never_forwards_queued_control(self):
        portal = SimpleNamespace(controls=True, dead=asyncio.Event(), input=AsyncMock(), node=1, size=(320, 180))
        host = Host(portal, None, None, exchange_mode=True)
        host.grants.accepts = Mock(return_value=True)
        self.assertFalse(host.input_allowed)
        host.held.add(('NotifyKeyboardKeysym', 'iu', 65))
        task = asyncio.create_task(host.consume())
        try:
            await host.queue.put(('test', 1, {'k': 'releaseAll'}))
            await until(host.queue.empty)
            portal.input.assert_not_awaited()
            self.assertTrue(host.held)
        finally:
            task.cancel()
            with self.assertRaises(asyncio.CancelledError):
                await task

    async def test_aiortc_loopback(self):
        a, b = RTCPeerConnection(), RTCPeerConnection()
        aa = Exchange(a.createDataChannel(LABEL, ordered=True), lambda _: None, lambda: None)
        recipient = []

        @b.on('datachannel')
        def datachannel(ch):
            self.assertEqual(ch.label, LABEL)
            recipient.append(Exchange(ch, lambda _: None, lambda: None))

        try:
            async with asyncio.timeout(20):
                await a.setLocalDescription(await a.createOffer())
                await b.setRemoteDescription(a.localDescription)
                await b.setLocalDescription(await b.createAnswer())
                await a.setRemoteDescription(b.localDescription)
            await until(lambda: recipient and aa.channel.readyState == 'open')
            bb = recipient[0]
            data = bytes(range(100)) * 500
            self.assertTrue(aa.offer('file', 'fixture.bin', data))
            await until(lambda: bb.incoming is not None)
            self.assertIsNone(bb.incoming.data)
            self.assertTrue(bb.accept(bb.incoming.offer.id))
            await until(lambda: bb.received is not None and not aa.busy)
            self.assertEqual(bb.received.data, data)
            bb.discard()
            self.assertTrue(bb.offer('text', 'empty.txt', b''))
            await until(lambda: aa.incoming is not None)
            self.assertTrue(aa.accept(aa.incoming.offer.id))
            await until(lambda: aa.received is not None and not bb.busy)
            self.assertEqual(aa.received.data, b'')
            aa.close()
            await until(lambda: bb.closed)
            self.assertIsNone(aa.received)
        finally:
            aa.close()
            for exchange in recipient:
                exchange.close()
            await asyncio.gather(a.close(), b.close())
