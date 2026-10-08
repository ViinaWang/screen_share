# Troubleshooting

| Symptom (viewer page) | Likely cause | Fix |
|---|---|---|
| "Signaling connection lost – cannot reach the sharer" | App not running, wrong IP in the link, or TCP 7800 blocked | Start the app. Use a link from the app (Copy/QR). Allow the app in Windows Firewall, or run `scripts/firewall.ps1` as administrator. |
| "ICE connection failed" / stuck on "Starting the stream…" | UDP 7800 blocked, or the advertised IP is unreachable from the viewer | Allow UDP 7800 (the firewall prompt sometimes covers TCP only; the script opens both). Check the **Host IPs** setting: auto-detection skips loopback, link-local, Hyper-V/WSL and `198.18.0.0/15`, but VPN adapters may still be chosen. Enter the LAN IP explicitly. |
| Works on the sharer PC, not on other devices | Network profile is *Public* (rules apply to Private/Domain), Wi-Fi client isolation, or guest network | Set the network to Private, or run `firewall.ps1 -Port 7800` after editing the profile. Use a network without client isolation. |
| A proxy / VPN TUN (Clash, sing-box, …) is active on the sharer | The TUN adapter (`198.18.0.1`) can capture or redirect LAN traffic | Add the LAN subnet to the proxy's bypass rules, or pause TUN mode. The TUN address is never advertised. |
| "Video format negotiation failed" / "Could not accept the stream" | Browser without an H.264 decoder (Firefox offline without its OpenH264 plugin, some Chromium builds) | Use current Chrome or Edge. |
| "Room is full" | `max viewers` reached (default 5) | Close another viewer, or raise the limit in Settings. |
| Picture freezes, then "Video stalled", then recovers | Severe packet loss or a stalled source | The viewer renegotiates automatically. Check Wi-Fi quality; NACK/PLI counters are in the stats panel (`S`). |
| "Sharing paused – window minimized" | The shared window is minimized (Windows does not render minimized windows) | Restore the window. |
| Echo / feedback | A viewer on the sharing PC plays system audio that is captured again | Mute that viewer tab, or use *App / system* audio with a window share. |
| No audio | Browser autoplay policy | Click **Enable audio** in the viewer. |
| Yellow border around the shared window | Windows 10 / older Windows 11 builds cannot disable the capture border | Upgrade to a newer Windows 11 build. |
| Hardware encoder not used (stats show `openh264`) | No H.264 encoder MFT for the GPU, or it failed to initialise (see Log tab) | Update the GPU driver. The software encoder (≈ 6 ms/frame at 1080p on a modern CPU) is used automatically. |

## Diagnostics

* Viewer: press `S` for the statistics panel. It shows codec, decoder, resolution/fps/bitrate,
  jitter buffer, decode time, loss, NACK/PLI/FIR, the selected candidate pair, and latency p50/p95.
  `chrome://webrtc-internals` has full detail.
* Sharer: the **Log** tab of the app. For the CLI, set `RUST_LOG=debug` (e.g. `RUST_LOG=info,ss_core=debug`).
* `GET /api/info` returns the share state and viewer count. `GET /api/time` returns the server clock.
