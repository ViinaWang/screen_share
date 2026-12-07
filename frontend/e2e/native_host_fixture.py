"""CI-only native Host entry point; no real desktop, audio, or input device."""
import asyncio
from pathlib import Path
import os
import ssl
import sys
from types import SimpleNamespace

import aiohttp
from aiortc import VideoStreamTrack

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'linux_host'))
from publisher import Host
from trusted import TrustBook, origin_from_url


async def main():
    controls = os.getenv('SS_CI_CONTROL') == '1'
    async def fake_input(*args):
        print('Synthetic input:', args[0], flush=True)
    portal = SimpleNamespace(controls=controls, dead=asyncio.Event(), size=(640,480), node=1, input=fake_input)
    url = os.environ.get('SS_CI_URL','ws://127.0.0.1:17800/ws')
    book = TrustBook(os.environ['SS_CI_TRUST_DIR'], origin_from_url(url)) if 'SS_CI_TRUST_DIR' in os.environ else None
    tls = ssl.create_default_context(cafile=os.environ['SS_CI_CA']) if book else True
    video = VideoStreamTrack()
    try:
        async with aiohttp.ClientSession() as client:
            async with client.ws_connect(
                url, ssl=tls, params={'role': 'publisher', 'token': 'ci-only-disposable'},
            ) as ws:
                await Host(portal, video, ws, exchange_mode=not controls, trust_book=book,
                           desktop='hyprland' if os.getenv('SS_CI_HYPRLAND')=='1' else 'other').run()
    finally:
        video.stop()
        if book:book.close()


if __name__ == '__main__':
    asyncio.run(main())
