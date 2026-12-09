# screen-share — low-latency LAN screen sharing

A Windows desktop app (Rust) shares a window or a whole screen, with audio. Up to 5 viewers watch in a
browser by opening a link. They install nothing.

**Linux Wayland desktop RC:** install the **Screen Share** GUI package, then launch it from the
application menu. It uses this same GPUI host interface, the system picker, and an embedded Viewer
and signaling server. [Linux desktop quick start and platform differences](docs/linux-desktop.md).

| | Measured on the dev laptop (Intel Arc B390, 60 Hz, same machine) |
|---|---|
| Capture → display, hardware encoder (Quick Sync) | **p50 25 ms · p95 30 ms** |
| Glass-to-glass, hardware encoder | **p50 58 ms · p95 59 ms** |
| Glass-to-glass, software encoder (openh264) | p50 66 ms · p95 67 ms |
| 5 concurrent viewers | p50 22–30 ms each (capture → display) |
| New viewer joining mid-stream | first frame ≈ 0.2–0.3 s after page open |
| 5 % packet loss | video keeps flowing at ≈ 56 fps (NACK retransmissions) |

See [Latency measurement](#latency-measurement) for how these numbers are produced.

```
Sharer (Windows, Rust)                                                     Viewers (browser)
WGC capture ─► D3D11 VideoProcessor ─► H.264 encoder ─┐                     ┌─► Chrome / Edge
 (window/monitor)  BGRA→NV12, scale     MF HW │ openh264 ├─► str0m WebRTC ──UDP 7800──┤   (≤ 5)
WASAPI loopback ─────────────────────► Opus 10 ms ──────┘   one socket per IP  └─►
Embedded HTTP/WS server (TCP 7800): viewer page + signaling   ◄── or ──  external screen-share-signal
```

* **Technology choices and rejected alternatives:** [docs/selection-report.md](docs/selection-report.md)
* **GPUI feasibility spike:** [docs/gpui-spike.md](docs/gpui-spike.md)
* **Troubleshooting:** [docs/troubleshooting.md](docs/troubleshooting.md)

---

## 1. Build

Requirements (Windows 10 2004+ / Windows 11, x64):

| Tool | Notes |
|---|---|
| Rust ≥ 1.85, MSVC toolchain | `rustup default stable-x86_64-pc-windows-msvc` |
| Visual Studio Build Tools (C++ workload) | for openh264 (cc) and libopus |
| CMake ≥ 3.16 on `PATH` | for libopus (`opus` crate) |
| Node.js ≥ 20 + pnpm | viewer page (`frontend/`) |

One command builds everything into `dist\`:

```bash
powershell -ExecutionPolicy Bypass -File scripts/build.ps1
```

The script runs these steps. The viewer bundle is embedded into the binaries at compile time, so it must be built first:

```bash
pnpm -C frontend install
```
```bash
pnpm -C frontend build
```
```bash
cargo build --release -p ss-app -p ss-signal
```

Outputs:

| File | What |
|---|---|
| `dist\screen-share.exe` | Desktop client (GPUI). Built-in signaling server + viewer page. |
| `dist\screen-share-signal.exe` | Optional standalone signaling server + viewer page (external / future public deployment). |
| `dist\screen-share-cli.exe` | Headless sharer (testing, automation). Run with `--help`. |

## 2. Run and use

1. Start **`screen-share.exe`**. The first time, Windows Firewall asks whether to allow network access.
   Allow **private networks**. Alternatively, run once as administrator:
   ```bash
   powershell -ExecutionPolicy Bypass -File scripts/firewall.ps1
   ```
   This opens TCP + UDP 7800 on private/domain networks.
2. Pick a source in the left panel: **Windows** lists open windows (occluded windows work too);
   **Screens** lists monitors. Click **Start sharing**.
3. Send viewers the link shown under **Viewer link**, for example `http://192.168.1.20:7800/`.
   Use **Copy**, or **QR** for phones and tablets. Viewers open it in Chrome or Edge. That's all.
4. While sharing, you can:
   * select another source and click **Switch to selected source** (viewers stay connected);
   * minimise the shared window: viewers see "Sharing paused" and the stream resumes when it is restored;
   * close the shared window: sharing stops and viewers see why.
5. **Theme:** the app starts in the **dark** (deep gray) theme and ignores the Windows light/dark setting. The
   button in the top-right of the title bar (moon *Dark* / sun *Light*) shows the current theme;
   clicking it switches. The choice is saved to `screen-share.ui.json` next to the executable. The
   title bar is drawn by the app, so it always matches the chosen theme.
6. **Tray:** **Hide** in the title bar, or the window's close button, hides the app to the
   notification area while sharing goes on.
   * The tray icon gets a red dot while sharing. Its tooltip shows what is shared, how many viewers
     are connected and who is in control.
   * Click the icon to bring the window back. Right-click for **Stop sharing**, **Close button hides
     to tray** (turn this off to make the close button quit) and **Quit**.
   * While hidden, remote-control requests and an unexpected end of sharing appear as notifications.
     Clicking one opens the window.
   * Windows 11 may first put a new tray icon in the overflow (^) area. Drag it onto the taskbar to keep it visible.
7. **Settings** (saved to `screen-share.config.json` next to `screen-share.exe`, applied with
   *Apply & restart network*). Nothing is written to the user profile, so the folder is portable.
   It must be writable: avoid `Program Files`, or saving fails and an error appears under Settings.

| Setting | Default | Notes |
|---|---|---|
| Signaling | Built-in | *External server* connects to a `screen-share-signal` instance (see §4) |
| Port | 7800 | TCP (page + WebSocket) **and** UDP (media) |
| Host IPs | auto | Auto skips loopback, link-local, Hyper-V/WSL and proxy-TUN ranges (198.18.0.0/15). Set explicitly if the link shows the wrong network. |
| HTTPS | Off | *Self-signed* or *PEM files* (e.g. from mkcert / a corporate CA). Not required, see §5. |
| Max viewers | 5 | The 6th viewer gets "Room is full" |
| Encoder | Auto | Hardware (Media Foundation: Intel QSV / NVIDIA / AMD) with automatic fallback to openh264 |
| Audio | App / system | Window share → audio of that application's process tree; screen share → system audio except this app |
| Frame rate / bitrate / max resolution | 60 fps / 10 Mbit/s / 1920×1080 | Output keeps the aspect ratio and never upscales |

### Viewer page

* The status pill shows *Connecting → Starting stream → Live*, or *Paused*, *Not sharing*,
  *Sharer offline*, *Reconnecting*, *Error*. Error cards give a cause and a hint (firewall, room full,
  codec, signaling unreachable…) and offer **Retry now**.
* Reconnects automatically after network drops, a sharer restart, or ICE failure (exponential backoff).
* Audio starts muted if the browser blocks autoplay; click **Enable audio**.
* `S` toggles the statistics panel, or open with `?stats`. `F` toggles fit / 1:1. Double-click for fullscreen.
* Phones and tablets: pinch to zoom the picture, drag to pan, double-tap to fill the screen (again to
  see the whole picture). Tap to show the controls. In landscape the toolbar is a rail beside the
  picture, so it never covers the shared screen.

### Remote control

Works while a **whole screen** is shared (not a single window). Only one viewer controls at a time,
and the sharer decides who:

* A viewer taps **Control** in the toolbar. The first time, the page asks for a display name.
  The request appears in the sharer's *Viewers* panel with **Approve / Deny**, and the taskbar
  button flashes.
* **Approve** hands control over. If someone else had control, they lose it first and are told who has it now.
* **Deny**: that viewer can ask again after 3 s. Unanswered requests expire after 30 s.
* The sharer can also **Give control** to any connected viewer, or **Revoke** it. **Ctrl+Alt+Esc**
  takes control back from anywhere.
* **Local input wins**: while you use the sharer's own mouse or keyboard, remote input is ignored
  (for 1 s after the last local input). The controller sees *Paused*.
* All viewers see who is in control. Held keys and buttons are released on every handover and
  disconnect.

**Viewer invitations.** The QR image opens the viewer page; it is not a permanent remote-control grant. Importing the image does not submit a request. Select **Request control** and identify yourself. The sharer can approve, deny, or revoke at any time. A valid QR never displaces another controller. The invitation stays in the current browser tab only. Refresh or disable it on the host to invalidate old copies. Do not display secret QR codes on a shared screen.

Controlling from the viewer page:

* **Mouse and keyboard**: the pointer over the picture is the remote pointer. Keys are sent by
  physical position, so the sharer's keyboard layout and IME apply. The browser keeps a few shortcuts
  for itself (e.g. Ctrl+W).
* **Touch screens** work like a touchpad, with a cursor on the picture:
  * Drag one finger to move the cursor. Tap to click. Double-tap and drag to drag. Long-press to right-click.
  * Two-finger drag scrolls. A quick two-finger tap right-clicks (fingers landing together, not moving,
    not right after a scroll).
  * The **Zoom** button switches your gestures between the shared screen and the view (pinch to zoom,
    drag to pan, double-tap to fill). The view follows the cursor while zoomed in.
  * The keyboard button opens the soft keyboard (IME text such as Chinese is sent as typed). It also
    shows a strip with Esc, Tab, sticky Ctrl/Alt/Shift/Win, arrows, Backspace, Del and Enter.

Windows does not let injected input reach programs running as administrator, unless the sharer
also runs elevated. It also never reaches the UAC prompt, the lock screen or Ctrl+Alt+Del.

### Headless CLI (testing)

```bash
dist/screen-share-cli.exe --list
```
```bash
dist/screen-share-cli.exe --window "Notepad" --encoder hw --fps 60
```

Other flags: `--monitor N`, `--https`, `--signal-url ws://host:7800/ws --token …`, `--sim-loss 0.05`
(drops 5 % of outgoing RTP for recovery tests), `--audio off|auto|system`, `--max-width/--max-height`,
`--control-dry-run` (log remote input instead of injecting it), `--control-auto-approve`.
Remote-control decisions can be typed on stdin: `approve <viewer>`, `deny <viewer>`, `give <viewer>`, `revoke`,
`key <64 hex>` (set the control key), `key` (clear it).

## 3. Low-latency design (summary)

* **Capture:** Windows.Graphics.Capture on our own D3D11 device. Only the newest frame is used; if
  encoding is slow, stale frames are dropped instead of queued. Window resizes are debounced (300 ms) and
  letterboxed meanwhile.
* **Encode:** GPU colour conversion, then hardware H.264 with `MF_LOW_LATENCY` / `AVLowLatencyMode`,
  no B-frames, one reference frame, CBR. IDR frames only on demand. The software fallback uses openh264's
  real-time profile.
* **Keyframes:** viewer PLI/FIR requests and new viewers are coalesced into at most one IDR per 250 ms.
  A static screen re-encodes the cached last frame, so a joining viewer never waits for motion.
  Each viewer receives no delta frames until its first IDR.
* **Transport:** str0m (sans-IO WebRTC). One encode is fanned out to every viewer. NACK/RTX handles
  loss. The UDP socket has a 4 MB send buffer, and the Windows timer resolution is raised to 1 ms.
* **Playout:** the RTP `playout-delay` extension is set to 0/0 and `jitterBufferTarget = 0`, so Chrome
  renders frames as soon as they are decoded. Audio uses a separate MediaStream, so lip-sync never delays video.

## 4. External signaling server (provision for public deployment)

```bash
dist/screen-share-signal.exe --listen 0.0.0.0:7800 --publisher-token SECRET
```

Optional flags:
* TLS: `--tls-cert cert.pem --tls-key key.pem` or `--self-signed`.
* ICE servers for viewers (STUN/TURN): `--ice-server stun:stun.example.com:3478 --ice-server turn:turn.example.com:3478 --turn-username u --turn-credential p`.

Then, in the client: Settings → Signaling: *External server*. Set the URL `ws(s)://host:7800/ws` and the
token. Viewers open `http(s)://host:7800/`. The client reconnects automatically if the server restarts.
Media still flows directly between sharer and viewers. Settings also include *Host IPs* and
`nat_ips` (1:1 NAT addresses, config file) for advertising reachable addresses.

Public-internet deployment is a non-goal. What exists today is the external server, the token, TLS,
the ICE-server list for viewers, and NAT address advertisement. A sharer-side STUN/TURN client and
ICE-TCP are not implemented.

## 5. Verified risks

| Risk | Verdict | How it is handled |
|---|---|---|
| "Browsers require a secure context" | Not true for **receive-only** WebRTC: `RTCPeerConnection` has no `[SecureContext]`. Verified: plain HTTP works in Chrome/Edge with `isSecureContext === false`. | HTTP by default. Optional HTTPS (self-signed or PEM) is also verified (secure context true, `wss://` signaling). |
| Chrome mDNS `.local` host candidates | Chrome only offers `.local` candidates to a page that has no camera/microphone permission. | The sharer offers its real host IPs. The browser connects to them, and the sharer learns the browser as a peer-reflexive candidate. Verified in the browser's selected pair: `prflx ↔ 192.168.x.x:7800 host`. `.local` candidates are ignored. |
| H.264 profile / packetization-mode | The offer contains exactly one H.264 entry, `profile-level-id=42e01f;packetization-mode=1;level-asymmetry-allowed=1`. Both encoders produce Constrained Baseline. | Pinned by unit tests (`rtc::engine::tests`). Browser answers verified with that fmtp. |

## 6. Latency measurement

Three methods, from quickest to most complete. All are built into the viewer.

1. **Built-in capture → display** (always on): open the viewer with `?stats`.
   * The sharer sends `{rtp timestamp → capture time, encode time}` for every frame over a data channel.
     Clocks are aligned NTP-style over the same channel, using the minimum-RTT sample.
   * The page matches each presented frame by its RTP timestamp, using `requestVideoFrameCallback`.
   * It shows p50/p95 plus a breakdown: *encode*, *network + sync*, and *jitter buffer + decode + render*.
   * This covers everything from the moment Windows composited the frame until the browser presents it.
2. **Automated glass-to-glass** with a timestamp barcode:
   * Open `http://<sharer>:7800/clock.html` in a browser window and share **that window**. The page
     shows a millisecond clock plus a barcode of the current time, synced to the sharer clock.
   * Open the viewer with `?measure`, e.g. `http://<sharer>:7800/?measure`, on any device.
     It decodes the barcode from every received frame and shows *glass-to-glass p50/p95* in the top bar.
   * This additionally includes the source application's own paint and DWM composition.
   * Fully automated on one machine (starts everything and prints results):
     ```bash
     node frontend/e2e/glass.mjs 20
     ```
     Pass encoder options after `--`, e.g. `node frontend/e2e/glass.mjs 20 -- --encoder sw`.
3. **Manual / camera:** put the viewer next to `clock.html` on the same physical screen and take a
   screenshot, or film both screens with a 240 fps phone camera. Latency is the difference between the
   two clocks. This is the only method that also includes monitor scan-out.

Interpretation: glass-to-glass ≈ capture → display + about two display refreshes. The source app has
to paint, and DWM composites before Windows.Graphics.Capture delivers a frame.

## 7. Tests

```bash
cargo test --workspace
```
Covers the protocol wire format (incl. remote-control messages), the control state machine (handover,
cooldown, expiry, grants), key and pointer mapping, hub relay/limits/auth, the SDP offer (H.264 profile, RTX, playout
delay, separate audio stream), Annex-B parsing, output sizing, IP filtering, and URL building.

```bash
pnpm -C frontend test
```
Covers the barcode codec under scaling and noise, backoff, clock sync, latency correlation, and the
remote-control helpers (picture letterboxing, coordinate normalisation, wheel units, device names,
control-key parsing).

```bash
pnpm -C frontend e2e
```
Spawns the CLI sharer and drives installed Microsoft Edge through Playwright. Checks: 5 live viewers,
6th rejected, mid-stream join, renegotiation, latency threshold, sharer restart with auto-reconnect,
and 5 % loss recovery. Uses Edge because open-source Chromium builds lack H.264. Last run: 12/12 passed.

```bash
pnpm -C frontend e2e:control
```
Remote control, with the CLI in dry-run mode, so no real input is injected:
* Requests, approve, deny with cooldown, handover, stale-grant rejection, release, give/revoke, and the controller leaving.
* Desktop mouse, keys and wheel.
* Touch: tap, soft-keyboard Unicode text, and sticky Ctrl.
* Landscape phone: rail beside the picture, double-tap fill/reset, pinch, two-finger scroll without
  stray right-clicks, strict two-finger tap, and the Zoom mode toggle.

Last run: 46/46 passed.

```bash
pnpm -C frontend e2e:controlkey
```
Control key, also in dry-run mode:
* Importing an invitation grants no control. Each request needs host approval; the key lasts only for the tab.
* A valid key while someone else controls leads to an ordinary request.
* A replaced key is rejected and forgotten.
* A scanned link imports the key and clears it from the address bar.
* An image without a key gets a message.

Last run: 23/23 passed.

## 8. Repository layout

```
crates/ss-protocol   signaling + data-channel message types (mirrored in frontend/src/protocol.ts)
crates/ss-signal     signaling hub, HTTP(S) server, embedded viewer assets, bin screen-share-signal
crates/ss-core       capture (WGC), GPU convert, encoders (MF / openh264), audio (WASAPI+Opus),
                     WebRTC engine (str0m), signaling link, Sharer controller, examples/share.rs (CLI)
crates/ss-app        GPUI desktop client (bin screen-share); tray icon; app icon in assets/icon/
                     (SVG sources + generated .ico, embedded by build.rs without a resource compiler)
frontend/            viewer (index.html), latency test pattern (clock.html), vitest + Playwright e2e
docs/                selection report, GPUI spike, troubleshooting
scripts/             build.ps1, firewall.ps1, make-icons.mjs (regenerates the .ico files from the SVGs)
```

## 9. Known limitations

* Chromium browsers (Chrome/Edge) are the primary target. Firefox needs its OpenH264 plugin, which may
  be missing on offline networks; Safari is best effort.
* The GUI shows sources as titles and process names, with no thumbnails or icons. There is no local preview.
* Audio of UWP apps hosted in `ApplicationFrameHost` may not be captured in per-app mode. Use
  *Always system* instead.
* If a viewer runs on the sharing machine itself with system audio enabled, you get echo. Mute that
  viewer tab or use per-app audio.

## Portable Wayland publisher and exchange

Open `/host.html` on the serving origin to start a consented browser share. See [platform requirements, capabilities and limitations](docs/portable-host.md).

Native Windows builds also negotiate [optional hardware HEVC with shared-stream H.264 fallback](docs/windows-codecs.md).
