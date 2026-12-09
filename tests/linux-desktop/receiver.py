"""Test-only, view-only loopback peer. Never contacts a STUN service or requests input."""
import asyncio
import json
import os
import sys
from pathlib import Path

import aiohttp
from aiortc import RTCConfiguration, RTCPeerConnection, RTCSessionDescription


async def run(out):
    pc = RTCPeerConnection(RTCConfiguration(iceServers=[]))
    track = asyncio.get_running_loop().create_future()
    pc.on("track", lambda t: track.set_result(t) if t.kind == "video" and not track.done() else None)
    try:
        async with aiohttp.ClientSession() as client, client.ws_connect(
            "http://127.0.0.1:7800/ws", params={"role": "viewer"}, heartbeat=15
        ) as sock:
            while True:
                msg = await sock.receive_json()
                if msg["type"] == "welcome":
                    assert msg["viewerId"]
                    await sock.send_json({"type": "requestOffer"})
                    (out / "viewer-waiting").touch()
                elif msg["type"] == "error":
                    raise RuntimeError(msg.get("code", "signaling error"))
                elif msg["type"] == "offer":
                    # One offered SDP includes the host's gathered candidates.
                    (out / "viewer-offered").touch()
                    await pc.setRemoteDescription(RTCSessionDescription(sdp=msg["sdp"], type="offer"))
                    await pc.setLocalDescription(await pc.createAnswer())
                    await sock.send_json({"type": "answer", "sdp": pc.localDescription.sdp})
                    break
            video = await asyncio.wait_for(track, 8)
            for _ in range(45):
                frame = (await asyncio.wait_for(video.recv(), 15)).to_image()
                if max(high - low for low, high in frame.getextrema()) < 40:
                    continue
                # Atomic rename: the UI driver OCRs the *received* image, not the local screenshot.
                tmp = out / ".received-frame.png"
                frame.save(tmp); tmp.replace(out / "received-frame.png")
                (out / "receiver.json").write_text(json.dumps({"decoded": True, "width": frame.width,
                                                               "height": frame.height}) + "\n")
                # Stay connected until signaled to leave/stop. Close/error is also expected.
                async for _ in sock:
                    pass
                return
            raise RuntimeError("Only flat frames received")
    finally:
        await pc.close()


if __name__ == "__main__":
    if os.environ.get("WLR_BACKENDS") != "headless" or "DISPLAY" in os.environ:
        raise SystemExit("Private headless smoke session required")
    asyncio.run(asyncio.wait_for(run(Path(sys.argv[1])), 120))
