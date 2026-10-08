# Technology Selection Report

Scope: Windows sharing client (Rust) → ≤ 5 browser viewers on a LAN, end-to-end latency < 200 ms (goal < 100 ms).
Survey date: 2026-10 (crate versions as published on crates.io at that time).

## 1. Pre-flight verification of known risks

| Risk | Finding | Resolution |
|---|---|---|
| Secure context / HTTPS | WebRTC spec IDL: `[Exposed=Window] interface RTCPeerConnection` — **no `[SecureContext]`**. Only `getUserMedia`/`getDisplayMedia` (capture) are gated. A *receive-only* viewer works on `http://<LAN-IP>`. | Default: plain HTTP. Optional HTTPS: auto self-signed cert (rcgen, SAN = LAN IPs + hostname) or user-supplied PEM (mkcert / corporate CA). Viewer code avoids secure-context-only APIs (`crypto.randomUUID`, `crypto.subtle`, async Clipboard). |
| Chrome mDNS host candidates (`xxxx.local`) | Chrome obfuscates its host candidates when no capture permission was granted — i.e. always, for a pure viewer. | Avoided by design: the **sharer is the offerer** and puts its *real* LAN host candidates in the SDP. The browser sends STUN checks to them; the sharer learns the browser address as a **peer-reflexive** candidate. Remote `.local` candidates are dropped, never resolved. IP auto-selection skips loopback, link-local and `198.18.0.0/15` (proxy TUN fake-IP range); explicit override available. |
| H.264 profile / packetization-mode | Browsers answer with the payload type whose `profile-level-id` + `packetization-mode` match. Mismatch ⇒ no video or black frames. | The sharer offers **only** what its encoders produce: `profile-level-id=42e01f;packetization-mode=1;level-asymmetry-allowed=1` (Constrained Baseline; level asymmetry lets us exceed level 3.1). CB has no B-frames/reordering ⇒ decoders never hold frames for reorder. SPS/PPS are sent with every IDR. |

## 2. Choices

| Area | Choice | Why | Rejected alternatives |
|---|---|---|---|
| WebRTC stack | **str0m 0.24** (sans-IO), `wincrypto` backend | Pure Rust; Windows CNG crypto (no OpenSSL/NASM). Full ICE, DTLS/SRTP, H.264 + Opus packetization (FU-A/STAP-A from Annex-B), NACK/RTX, `Event::KeyframeRequest` for PLI/FIR, TWCC/BWE, `playout-delay` header extension. Sans-IO lets one UDP socket serve all viewers with full control over timing. | **webrtc-rs `webrtc` 0.21** – async Pion port, heavy, historically unstable; its new sans-IO **`rtc` 0.21** is young. **LiveKit `libwebrtc`** – large prebuilt C++ that wants to own capture/encode. **GStreamer webrtcbin** – needs a large runtime install. |
| Screen capture | **Windows.Graphics.Capture** through `windows` 0.62 directly | Per-window (HWND) and per-monitor capture, works for occluded windows, GPU textures on *our* D3D11 device (zero-copy into converter/encoder), border and cursor toggles, frame-rate cap. | **windows-capture 2.0** – nice, but hides device/texture ownership and owns threading. **xcap / scap** – CPU copies. **DXGI Desktop Duplication** – monitors only. |
| Colour conversion | **D3D11 Video Processor** BGRA → NV12 | GPU-only, < 1 ms. | CPU conversion (several ms/frame at 1080p). |
| Video encoder | **Media Foundation hardware H.264 MFT** (primary) + **openh264 0.9** (software fallback) | MF exposes Intel QSV, NVIDIA NVENC and AMD AMF through one API, accepts D3D11 NV12 textures, supports `AVLowLatencyMode`, B-frames = 0, forced IDR, dynamic bitrate. openh264 compiles from source (cc) and produces Constrained Baseline; its real-time camera profile encodes 1080p in ≈6 ms on the dev laptop (the screen-content profile measured ≈38 ms, so it is not used). | **FFmpeg** (`ffmpeg-next`, `rsmpeg`) – DLL shipping + bindgen. Direct **NVENC/AMF/oneVPL** – vendor-specific. **x264** – GPL + external build. **AV1/HEVC** – deferred: H.264 interop is the stated requirement and has universal HW decode. |
| Audio | **wasapi 0.25** loopback + **opus 0.4** | Per-process loopback (window shares: the window's process tree) and device loopback (monitor shares); event-driven 10 ms packets; Opus 10 ms frames for low delay. | **cpal** – no process loopback. **unsafe-libopus** (pure Rust transpile) kept as fallback if cmake is unavailable. |
| Signaling / HTTP | **axum 0.8** + WebSocket on tokio, **rust-embed** for the viewer, **axum-server + rustls** for optional TLS, **rcgen** for self-signed certs | One hub implementation is embedded in the sharer (zero deployment on LAN) and also builds as a standalone `screen-share-signal` binary for an external/public server. | Separate Node signaling server (extra deployment), MQTT/other brokers (overkill). |
| GUI | **GPUI via gpui-kit 0.7 (pinned)** behind a Phase‑0 spike gate; fallback **egui/eframe 0.36** | See §3. | see §3 |
| Viewer frontend | **pnpm + Vite + TypeScript (vanilla)**, vitest, Playwright (Edge channel) | A single screen with a state machine; tiny bundle, no runtime framework. Playwright must use installed Edge/Chrome because open-source Chromium builds lack H.264. | React/Svelte – unnecessary for one screen. |

## 3. GUI framework comparison

Needs: list windows/monitors (with icons), start/stop, settings form, share link, viewer list/stats, logs. Must integrate with a tokio-based core.

| Framework | State (2026‑10) | Pros | Cons |
|---|---|---|---|
| **GPUI** (Zed) | `gpui` 0.2.2 on crates.io is stale (2025‑10). Current upstream ships as `gpui-pre` snapshots (several per week); `gpui-kit` 0.7 (Longbridge) pins a snapshot and bundles gpui-component (60+ widgets). Community fork `gpui-ce`. | GPU-rendered (DX11 on Windows), DirectWrite text, polished component set, proven on Windows by Zed and Longbridge Pro. | Pre‑1.0, API churn between snapshots, three competing distributions, thin docs, very heavy dependency tree / compile time. |
| **egui / eframe** | 0.3x, very mature, huge user base. | Simple immediate mode, fast compile, small binary, trivial texture upload (icons/preview), trivially driven from channels. | Less native look. |
| iced 0.14 | Stable-ish, Elm architecture. | Clean architecture. | Smaller widget set, API churn. |
| Slint 1.18 | Stable 1.x. | Declarative DSL, Fluent style. | Separate DSL, license terms (royalty-free w/ attribution or GPL). |
| Tauri 2 / Dioxus | WebView2 based. | Reuse web skills. | Splits client logic into JS + IPC; not "a Rust GUI". |
| Freya / Makepad / Xilem | RC / niche / experimental. | — | Maturity. |

Decision procedure: GPUI (via gpui-kit, pinned) was the first choice behind a time‑boxed spike gate with egui as fallback; the GUI is a thin layer over the GUI-agnostic `ss_core::Sharer` API, so swapping is cheap. **Spike result: PASS** (see `docs/gpui-spike.md`) → GPUI via `gpui-kit = "=0.7.1"` is used.

## 4. Low-latency settings summary

* Capture: WGC free-threaded frame pool (2 buffers), `MinUpdateInterval` = 1/fps, border off, cursor configurable.
* Encode: MF `MF_LOW_LATENCY`, `CODECAPI_AVLowLatencyMode=1`, `AVEncMPVDefaultBPictureCount=0`, 1 reference frame, CBR with a ≈0.5 s VBV, infinite GOP + IDR on demand; openh264 `CameraVideoRealTime` (measured 6× faster than `ScreenContentRealTime`), MTU-sized multi-threaded slices, no B-frames, frame skipping disabled.
* Transport: one encoder fanned out; coalesced IDR (≤1/250 ms) on PLI/FIR/new viewer; per-viewer gate until its first IDR; NACK/RTX on; big socket send buffer; `timeBeginPeriod(1)`.
* Playout: RTP `playout-delay` min=max=0 (Chrome “render ASAP”), `RTCRtpReceiver.jitterBufferTarget = 0`, audio in a separate MediaStream so lip-sync never delays video.
