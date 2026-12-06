"""CI-only native Host entry point; no real desktop, audio, or input device."""
import asyncio
from pathlib import Path
import sys
from types import SimpleNamespace

import aiohttp
from aiortc import VideoStreamTrack

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'linux_host'))
from publisher import Host


async def main():
    portal = SimpleNamespace(controls=False, dead=asyncio.Event())
    video = VideoStreamTrack()
    try:
        async with aiohttp.ClientSession() as client:
            async with client.ws_connect(
                'ws://127.0.0.1:17800/ws', params={'role': 'publisher', 'token': 'ci-only-disposable'},
            ) as ws:
                await Host(portal, video, ws, exchange_mode=True).run()
    finally:
        video.stop()


if __name__ == '__main__':
    asyncio.run(main())
