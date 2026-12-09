"""Test-only, view-only loopback peer. Never contacts a STUN service or requests input."""
import asyncio
import json
import os
import re
import sys
from pathlib import Path

import aiohttp
from aiortc import RTCConfiguration, RTCPeerConnection, RTCSessionDescription
from aiortc.mediastreams import MediaStreamError
from PIL import Image, ImageStat


def write_atomic(path, text):
    tmp = path.with_name("." + path.name)
    tmp.write_text(text)
    tmp.replace(path)


async def frame_with_luma(video, path, expected):
    while True:
        frame = await video.recv()
        image = frame.to_image()
        grey = image.convert("L")
        low, high = grey.getextrema()
        luma = ImageStat.Stat(grey.resize((64, 40), Image.Resampling.BOX)).mean[0]
        if high-low < 40 or frame.pts is None or not expected(luma):
            continue
        # Atomic rename: the UI driver OCRs actual decoded pixels, not a local screenshot.
        tmp = path.with_name("." + path.name)
        image.save(tmp, format="PNG")
        tmp.replace(path)
        return {"width": image.width, "height": image.height, "pts": frame.pts, "luma": luma}


async def wait_media_end(video):
    while True:
        try:
            await video.recv()
        except MediaStreamError:
            assert video.readyState == "ended"
            return


async def wait_marker(path):
    while not path.exists():
        await asyncio.sleep(.05)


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
                    viewer_id = msg["viewerId"]
                    assert isinstance(viewer_id, str) and re.fullmatch(r"v[0-9]+", viewer_id)
                    await sock.send_json({"type": "requestOffer"})
                    write_atomic(out / "viewer-waiting", viewer_id + "\n")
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
            dark = await asyncio.wait_for(
                frame_with_luma(video, out / "received-frame.png", lambda luma: luma < 95), 32)
            light = await asyncio.wait_for(
                frame_with_luma(video, out / "received-light-frame.png", lambda luma: luma > 165), 40)
            write_atomic(out / "receiver.json", json.dumps({"frames": [dark, light]}) + "\n")
            # aiortc reports the track ended after remote RTCP BYE / transport disconnect.
            # A stalled video or a test-side call to close the track does not pass.
            await asyncio.wait_for(wait_media_end(video), 55)
            (out / "viewer-ended").touch()
            await asyncio.wait_for(wait_marker(out / "viewer-request-again"), 30)
            await sock.send_json({"type": "requestOffer"})
            (out / "viewer-retrying").touch()
            async for message in sock:
                if message.type == aiohttp.WSMsgType.TEXT and message.json().get("type") == "offer":
                    (out / "viewer-reoffered").touch()
                    raise RuntimeError("A removed viewer received a fresh offer without approval")
    finally:
        await pc.close()


if __name__ == "__main__":
    if os.environ.get("WLR_BACKENDS") != "headless" or "DISPLAY" in os.environ:
        raise SystemExit("Private headless smoke session required")
    asyncio.run(asyncio.wait_for(run(Path(sys.argv[1])), 200))
