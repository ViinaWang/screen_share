"""Trusted-device integration for the foreground native host only."""
from trusted import PeerProof, dtls_fingerprint


class TrustedAccess:
    def __init__(self, host, book):
        self.host, self.book = host, book
        self.peers = {}
        self.auto_control = set()
        self.blocked = set()
        self.starts = {}

    def opened(self, p, pc):
        sdp = pc.remoteDescription.sdp if pc.remoteDescription else ''
        proof = PeerProof(self.book, p, dtls_fingerprint(sdp))
        self.peers[p] = proof
        self.host.send(p, dict(t='trustHello', host=self.book.host, origin=self.book.origin,
                               waiting=not self.host.known.get(p), pairing=self.host._exchange_mode))
        if not proof.dtls:
            self.state(p, 'unavailable')

    def state(self, p, state):
        self.host.send(p, dict(t='trustState', state=state, waiting=not self.host.can_view(p)))

    def clear(self, p):
        self.peers.pop(p, None)
        self.starts.pop(p, None)
        self.auto_control.discard(p)

    def challenge(self, p, scope):
        proof = self.peers.get(p)
        if not proof:
            return
        message = proof.challenge(scope)
        if message:
            self.host.send(p, message)

    def valid_view(self, p):
        return bool((proof := self.peers.get(p)) and proof.valid('view'))

    def permits_input(self, p):
        if p not in self.auto_control:
            return True  # the existing, session-local host approval path
        proof = self.peers.get(p)
        return bool(proof and proof.valid('view') and proof.valid('control')
                    and proof.key not in self.blocked)

    def control_request(self, p):
        proof = self.peers.get(p)
        if (proof and proof.valid('view') and self.book.allowed(proof.key, 'control')
                and proof.key not in self.blocked and self.host.grants.owner is None):
            self.challenge(p, 'control')

    def release(self, p, block=False):
        proof = self.peers.get(p)
        if proof:
            if block and proof.key:
                self.blocked.add(proof.key)
            proof.release_control()
        self.auto_control.discard(p)

    def message(self, p, m):
        h = self.host
        proof = self.peers.get(p)
        if not proof or not h.sharing:
            return
        if m.get('t') == 'trustStart':
            if self.starts.get(p, 0) > proof.clock():return
            self.starts[p] = proof.clock() + 1
            self.challenge(p, 'view')
            return
        scope = m.get('scope')
        if scope not in ('view', 'control'):
            return
        if scope == 'control' and (not h.input_allowed or proof.key in self.blocked or
                (p not in h.grants.pending and p not in self.auto_control)):
            return
        previous = proof.candidate
        if not proof.verify(scope, m.get('public'), m.get('sig'), m.get('nonce')):
            if scope == 'view' and proof.candidate and proof.candidate != previous:
                if h._exchange_mode:
                    print('Pair candidate', p, proof.candidate[0], '— compare the full fingerprint on the viewer.', flush=True)
                    self.state(p, 'unpaired')
                else:
                    self.state(p, 'pairing-off')
            return
        if scope == 'view':
            h.attach_video(p)
            self.state(p, 'trusted-control' if self.book.allowed(proof.key, 'control') else 'trusted-view')
            h.status()
        elif h.grants.owner == p and p in self.auto_control:
            return  # renewed the currently active lease
        elif h.grants.owner is None:
            h.task(self.finish_control(p, proof))
        else:
            proof.release_control()

    async def finish_control(self, p, proof):
        h = self.host
        def eligible():
            return (self.peers.get(p) is proof and h.input_allowed and h.grants.owner is None
                    and p in h.grants.pending and proof.key not in self.blocked
                    and proof.valid('view') and proof.valid('control'))
        # Serialize cleanup of a previous controller's held keys with a grant.
        # An untrust/cancel/portal close during an awaited release must win.
        async with h.lock:
            if not eligible():return
            await h.release_held_locked()
            if eligible() and h.grants.approve(p):
                self.auto_control.add(p)
                h.status({p:dict(kind='granted')})

    async def command(self, cmd, args):
        h = self.host
        if cmd == 'trusted' and not args:
            for key, scope in self.book.devices():
                print(key, scope, flush=True)
        elif cmd == 'trust' and len(args) == 3:
            p, scope, key = args
            proof = self.peers.get(p)
            # A controller can type in the host terminal. A session started with
            # --allow-control is NEVER a pairing authority, even after revocation.
            if not h._exchange_mode or h.portal.controls:
                print('Pairing requires a fresh session started without --allow-control.', flush=True)
            elif not h.sharing or not proof or not proof.pairable(key) or scope not in ('view','control'):
                print('Compare the full current fingerprint and select view or control; ask the viewer to retry pairing.', flush=True)
            elif self.book.allowed(key, 'view'):
                print('Already paired. To change scope, untrust it and pair again.', flush=True)
            else:
                self.book.pair(key, scope)
                proof.pending.pop('view', None)
                self.challenge(p, 'view')  # enrolment is not a substitute for a fresh proof
                print('Paired', key, 'for', scope, flush=True)
        elif cmd == 'untrust' and len(args) == 1:
            key, = args
            if self.book.forget(key):
                victims = [p for p, proof in self.peers.items() if proof.key == key or
                           (proof.candidate and proof.candidate[0] == key)]
                # Invalidate ALL affected peers and detach their sources before awaiting any teardown.
                for p in victims:
                    h.known[p] = False
                    h.detach_video(p)
                    self.state(p, 'revoked')
                for p in victims:
                    await h.disconnect(p, True)
                print('Forgot device; affected sessions closed.', flush=True)
            else:
                print('No such trusted device.', flush=True)
        else:
            print('Use trusted, trust ID view|control FULL_FINGERPRINT, or untrust FULL_FINGERPRINT.', flush=True)

    async def tick(self):
        h = self.host
        for p, proof in list(self.peers.items()):
            if self.peers.get(p) is not proof:
                continue
            if 'view' in proof.lease and not proof.valid('view'):
                h.detach_video(p)
                self.state(p, 'expired')
                await h.disconnect(p, True)
                continue
            if proof.renew('view'):
                self.challenge(p, 'view')
            if p in self.auto_control:
                if not self.permits_input(p):
                    self.release(p)
                    if h.grants.owner == p:
                        h.grants.revoke()
                        await h.release_keys()
                        h.status({p:dict(kind='revoked')})
                elif proof.renew('control'):
                    self.challenge(p, 'control')
