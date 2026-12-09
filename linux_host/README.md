# Interactive native Wayland host (experimental)

For a normal application-menu sharing window, see the [native GPUI desktop app](../docs/linux-desktop.md). This document describes the separate foreground CLI.

The browser publisher is the lowest-friction option for viewing and exchanging files or clipboard text. This **separate foreground publisher** additionally supports remote pointer, keyboard and keysym input through XDG RemoteDesktop when available. It never opens a raw input device or restores earlier permission. There is no background service. It is a distinct publisher: stop any existing publisher first.

For an all-in-one LAN **startup** with the signaling service and viewer bundled, use [the release-candidate launcher](../docs/linux-lan-launcher.md). It runs this publisher in the foreground and shuts everything down together. For a separately managed signaling service, continue below.

On Hyprland, use [the view-only runbook](../docs/hyprland-capabilities.md): one-time viewer admission, optional embedded cursor and separately approved text/file exchange. Neither control nor persistent trust is enabled there.

On Debian-family systems install distro packages: `python3-aiohttp python3-cryptography python3-aiortc python3-av python3-numpy python3-dbus-next python3-gi gir1.2-gstreamer-1.0 gir1.2-gst-plugins-base-1.0 gstreamer1.0-pipewire gstreamer1.0-plugins-base`, PipeWire, xdg-desktop-portal and your session’s native backend. On other distributions use their equivalents. Run from an interactive terminal, alongside a separately running `screen-share-signal` serving the matching viewer. Example:

```sh
python3 linux_host/publisher.py --url ws://127.0.0.1:7800/ws --allow-control
```

Use `--check-capabilities` for a read-only report of this session's current portal. It never asks for a token or opens a picker. Add `--show-cursor` only if you want the cursor embedded and the report advertises it. Control mode requires an unlocked, monitored GNOME/KDE Wayland session and a successful combined picker; failure does not start a different mode automatically.

For a different machine use trusted `wss://host/ws`. The publisher token is prompted without echo if not in `SS_PUBLISHER_TOKEN`. Choose a monitor and devices in the system picker, compare the viewer’s ID, and type `view ID` to admit it. A viewer then presses **Request control**. By default, only `approve ID` at the host grants control, not its name or QR. Trial opt-in persistent pairing is described below. Use `deny ID`, `revoke`, `drop ID`, or `stop`. The foreground terminal and system sharing indicator remain visible. End capture in the system picker or Ctrl+C; no automatic resume. To avoid sharing your approval UI, keep the host terminal on an unshared display and use the compositor's trusted stop control if the shared desktop cannot be trusted.

### Optional file and text exchange

Launch **without** `--allow-control` for exchange mode. A session started with `--allow-control` never enables terminal exchange, even after revoking a viewer, because a controller may reach the host terminal on the shared display. To switch modes, stop sharing so the portal session and peer connections close, then start a fresh session.

After a viewer is admitted and connected, type `exchange-on ID`. This opens a separate channel; it grants no keyboard or pointer control. The viewer client must be built from the matching branch. Type `help` to see all commands.

- `send-file ID "my report.pdf"` offers the selected local file. `send-text ID "message.txt"` offers the selected UTF-8 text file, preserving line breaks. The viewer must accept before any bytes are sent. Use the browser publisher instead if you want clipboard buttons; this CLI never reads or writes the clipboard.
- An incoming message prints its type, name, size and **offer ID**, never its contents. Type `accept ID OFFER_ID` to receive it into memory. Then type `save ID OFFER_ID "a new local name.txt"` to write it, or `discard ID OFFER_ID` to forget it. The remote name is never a local path. The destination must be new and on a filesystem supporting hard links; an existing file or symlink is never replaced.
- `cancel ID` cancels an in-progress exchange. `exchange-off ID`, disconnecting, dropping the viewer, or stopping sharing discards unsaved content. Exchange can be enabled for up to three viewers; one transfer or unsaved delivery per viewer, 32 MiB per file, 64 KiB per UTF-8 text. Inactive transfers time out after 90 seconds and unsaved deliveries expire after 5 minutes.

As with control approval, keep the terminal on an unshared display if you do not want the viewer to see local paths or commands.

### Desktop and audio coverage

| Session | Video + manual exchange | Remote control |
| --- | --- | --- |
| Debian 12 GNOME (backend 43.1), Debian 13 GNOME (48.0) | Candidate with functioning XDG ScreenCast; physical testing outstanding | Both backend source versions implement keyboard/pointer Notify methods; the portal must grant both devices and report usable logical dimensions |
| KDE Plasma 5.27, 6.3 and current backend | Same | The referenced sources still provide Notify methods; compositor behavior and HiDPI need physical testing |
| Stock Hyprland | Candidate with functioning ScreenCast backend | View only in this build; see [why and the test gates](../docs/hyprland-capabilities.md) |

Source references: [GNOME 43.1](https://github.com/GNOME/xdg-desktop-portal-gnome/blob/43.1/src/remotedesktop.c), [GNOME 48.0](https://github.com/GNOME/xdg-desktop-portal-gnome/blob/48.0/src/remotedesktop.c), [KDE 5.27.5](https://github.com/KDE/xdg-desktop-portal-kde/blob/v5.27.5/src/remotedesktop.cpp), [KDE 6.3.5](https://github.com/KDE/xdg-desktop-portal-kde/blob/v6.3.5/src/remotedesktop.cpp), [current KDE](https://github.com/KDE/xdg-desktop-portal-kde/blob/master/src/remotedesktop.cpp), [Hyprland portal manifest](https://github.com/hyprwm/xdg-desktop-portal-hyprland/blob/main/hyprland.portal). The CLI does not connect through EIS-only backends. It does not bypass the compositor; missing permissions leave control disabled, or stop the session if an input call fails.

Control and exchange are **separate**, not simultaneous, modes in the native CLI. Native Wayland sends latest-frame video with H.264 preferred. The [ScreenCast picker](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.ScreenCast.html) selects video sources (monitor/window/virtual), not a PipeWire audio source. The CLI does not capture a default audio monitor or microphone elsewhere. For audio, use the portable browser publisher when the browser's picker explicitly offers audio for the chosen source; OS input will not be available in that mode. A native device chooser and real Wayland testing are still needed for native audio, international input behavior, HiDPI coordination, GPU encoding and H.265; this is not Windows feature parity.

### Opt-in trusted browsers (trial; native Linux host only)

Use the same trusted **HTTPS origin** for the viewer and **WSS** endpoint for the publisher, on a server you control with a strong publisher token and valid, stable TLS configuration. The matching signaling server must confirm that it authenticated the publisher; sending a token to an open or old server is not enough. HTTP, including localhost, cannot enroll or use a trusted credential. Use a private, dedicated directory for this host and origin. A *fresh foreground share with the normal portal picker is always required*. The option is off by default.

1. Start a **no-control** session: `python3 linux_host/publisher.py --url wss://desk.example/ws --trusted-viewers ~/.screen-share-trust`. On the viewer, open **Device access → Pair this browser**. Compare its complete fingerprint and current viewer ID with the host through a channel you trust.
2. Locally type `trust ID view FULL_FINGERPRINT` for viewing only or `trust ID control FULL_FINGERPRINT` for viewing **and** eligibility to control. A browser name, QR or copied fingerprint cannot authenticate a device. A control-enabled session never accepts new enrollments, even if nobody currently controls.
3. For future viewing, reconnect with the same browser profile and URL. For control, stop the pairing session, start a new one with the same options **plus** `--allow-control`, and grant input in the portal picker. A control-paired viewer still chooses **Control** each time it wants input. It cannot replace another controller. Viewing never grants exchange; exchange keeps its own per-viewer and per-offer consent.
4. Type `trusted` to list paired fingerprints/scopes, `revoke` to end current control (and suppress automatic control for that credential for the rest of this host run), or `untrust FULL_FINGERPRINT` to remove a device and close its active sessions. To change scope, untrust and pair again. **Forget on this browser** deletes this browser's private key, not the host's entry; clearing site data does the same.

The browser creates a non-exportable P-256 signing key in IndexedDB only after an explicit click, separately for this origin and host. This is a browser-profile key, not an assertion of hardware backing. The host stores only a public-key fingerprint and its scope. Reconnect/renewal requires a fresh, single-use, 20-second challenge bound to origin, host identity, signaling viewer ID, view/control scope and the actual connection's SHA-256 DTLS certificate fingerprint. Successful proof grants a renewable two-minute lease, not a reusable bearer token. Before admission the encrypted channel can exchange proof messages, but no capture track is attached. Revocation detaches the source and rechecks authorization before queued input is executed.

Trusted mode requires GNOME or KDE Wayland and a responding desktop lock monitor; it refuses unknown desktops. Locking or losing the lock service stops the whole share and unlocking does **not** restart it. There is no unattended service, login-screen support, raw device access, or restoration of portal consent. A compromised host, browser profile, TLS origin, or an already authorized full-desktop controller with access to sensitive applications is outside this protection. Keep the foreground terminal on an unshared display; grant control only to people/devices you trust with your unlocked desktop.

**Verification boundary:** CI uses Chromium, a real HTTPS signaling service and aiortc with synthetic video/input. It can check permission state and WebRTC transport, not real GNOME/KDE locking, monitor selection, GPU acceleration or an actual Hyprland input backend. Next: real compositor lock/revoke tests, a separately opted-in Hyprland backend (never fallback after portal denial), then Linux H.264 VA-API / NVENC with measured software fallback. Windows and the portable browser publisher do not implement persistent pairing in this trial.

See the [native trial acceptance checklist](../docs/native-trial-validation.md) for the remaining hardware and compositor gates.
