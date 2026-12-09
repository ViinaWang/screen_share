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


async def watch_signaling(sock, out):
    # Keep receiving while video runs: aiohttp processes PONG in receive().
    # A heartbeat timeout must not look like a successful Remove.
    async for message in sock:
        if message.type == aiohttp.WSMsgType.TEXT:
            data = message.json()
            if data.get("type") == "offer":
                (out / "viewer-reoffered").touch()
                raise RuntimeError("A viewer received an unexpected second offer")
            if data.get("type") == "error":
                raise RuntimeError(data.get("code", "signaling error"))
    if not (out / "viewer-stopping").is_file():
        raise RuntimeError("Viewer signaling closed before clicking Stop")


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
            async with asyncio.TaskGroup() as group:
                group.create_task(watch_signaling(sock, out))
                video = await asyncio.wait_for(track, 8)
                dark = await asyncio.wait_for(
                    frame_with_luma(video, out / "received-frame.png", lambda luma: luma < 95), 32)
                light = await asyncio.wait_for(
                    frame_with_luma(video, out / "received-light-frame.png", lambda luma: luma > 165), 40)
                write_atomic(out / "receiver.json", json.dumps({"frames": [dark, light]}) + "\n")
                # A stopped track is valid only after the real UI's Remove action.
                await asyncio.wait_for(wait_media_end(video), 55)
                if not (out / "viewer-removing").is_file():
                    raise RuntimeError("Remote video ended before clicking Remove")
                (out / "viewer-ended").touch()
                await asyncio.wait_for(wait_marker(out / "viewer-request-again"), 30)
                await sock.send_json({"type": "requestOffer"})
                (out / "viewer-retrying").touch()
                # The TaskGroup waits for the same socket to close after Stop.
    finally:
        await pc.close()


if __name__ == "__main__":
    if os.environ.get("WLR_BACKENDS") != "headless" or "DISPLAY" in os.environ:
        raise SystemExit("Private headless smoke session required")
    asyncio.run(asyncio.wait_for(run(Path(sys.argv[1])), 200))
