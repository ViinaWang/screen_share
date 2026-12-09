# Screen Share desktop for Wayland

The Linux **Screen Share** application runs the same Rust GPUI window as the Windows sharer.
Start it from the desktop application menu. The Viewer is for the *other* person; it is not the host UI.
The app contains the matching web Viewer and HTTP(S)/WebSocket server. There is no second server
to start: only the portal/PipeWire media worker runs outside the GUI process.

## Try the installed app

1. On a supported x86-64 Debian/Ubuntu system, open the release candidate's **screen-share_…_amd64.deb**
   in your software installer. A package manager can install the same file with
   `sudo apt install ./screen-share_…_amd64.deb`. Your logged-in Wayland session needs a working
   PipeWire session and the matching portal backend, e.g. xdg-desktop-portal-hyprland on Hyprland.
   Use a Wayland-capable Vulkan driver. Installing the desktop app does not start a server, change
   firewall rules, install a certificate, or grant capture rights.
2. Find **Screen Share** in your application menu. The left side is the source panel; status, Viewer
   links, Viewers, Settings and Log are on the right. At startup it says **Not sharing**: there is no
   capture and no listener yet. Choose **Screens** (default), or **Windows** for a single window.
   Click **Start sharing**, then choose a source in your compositor's picker. Cancelling or denying the
   request keeps the desktop private. If the compositor cannot supply windows, select Screens
   yourself to share a monitor; the application never silently substitutes the whole screen.
3. When the portal has granted the source and the publisher is authenticated, **Viewer links**
   shows an address. **Copy** copies it; the QR button displays the same address. The default
   link (`http://127.0.0.1:<port>/`) opens on the sharing computer only. This is useful for trying
   the app before you configure LAN access.
4. Open the link in a browser. Compare the full **Viewer ID** shown there with the ID under **Viewers**
   in the desktop app; click **Admit** for that specific viewer. A link alone does not share the screen.
   **Remove** immediately withdraws permission for that viewer. Returning or reconnected devices
   must be admitted again. “Admitted” describes your decision, not network statistics or proof that
   the browser has rendered its first frame.
5. **Stop sharing** closes the capture session and the embedded listener. Closing the app ends
   sharing, including if the picker is still open; the Linux host does not hide to a tray.
   Log and status report errors. For another source, stop first, choose it, and start a new share.
   It will never resume a previous capture, even when you reopen the app.

### CachyOS / Arch and other Linux x86-64 desktops

On Arch or CachyOS with **standard CPython 3.14**, use the
**linux-x86_64-user-arch-cp314.tar.gz** asset from the dedicated CI gate.
It keeps the tested aiortc dependency set inside the user installation. PyAV,
PyGObject, GStreamer, PipeWire and the Wayland portal are still the distro's
packages. See the bundled README for the exact prerequisites. No pip, AUR,
network access or sudo is used by the app installer.

The regular **linux-x86_64-user.tar.gz** still expects all native dependencies
from the distro. For either archive, extract it, run `./install.sh --check`,
then `./install.sh` and open **Screen Share** from the menu. Use a matching
archive if Python or the PyAV API has changed. The installer won't overwrite
an installed app. Quit and run the printed `uninstall` path before installing
a different version; it removes the app and its entry, not personal settings.

The Arch CI gate checks the private runtime, real packaging and uninstall
on a clean official Arch userspace. It does not establish real CachyOS/Hyprland
capture or hardware support. A working portal/PipeWire session is still needed.

### Watch from a second machine

In **Settings**, choose **Private LAN** and enter the sharing host's exact RFC1918 address
(e.g. `192.168.1.20`), its PEM certificate chain and matching private key. If needed, choose the
PEM issuing CA as well; it is trusted **for this session only**. The certificate must include that
IP as an IP subject-alternative name. The viewing computer must also already trust its issuer.
Apply settings, then start a new share. Send the displayed **HTTPS** link, not your key. Do not
bypass certificate warnings. There is intentionally no wildcard, public listener, transparent HTTP
LAN fallback or automatic CA installation. Port `0` chooses a free TCP port if 7800 is occupied.
Video uses WebRTC in addition to that signaling connection; the app does not manage your firewall.

### What's the same, and what's different?

| Area | Windows and Linux | Platform detail |
| --- | --- | --- |
| Window and navigation | The same GPUI AppView, title bar, dark/light theme, source/status layout, Viewer links, Copy, QR, Settings and Log | Wayland uses its system picker; unlike Windows the desktop app cannot enumerate other windows before you approve sharing. |
| Start and stop | Start sharing; Stop sharing; visible error/status messages | Linux opens its listener only after an explicit start; access and the URL are cleared when capture ends. |
| Viewing | Matching browser Viewer, no viewer-side desktop install | Linux requests one source and shows individual one-time **Admit / Remove** decisions. Audio, native hardware-codec controls and source switching within a live session are not supplied by this Linux GUI. |
| Control, exchange and tray | Platform features are shown only when implemented | This Linux GUI is view-only; keyboard/mouse, persistent remote grants, file/clipboard exchange and hiding to tray are not active. Only the **Viewer link** is copied. The [native foreground CLI](../linux_host/README.md) still offers separately authorized file/text exchanges. |
| Preferences | Theme choice and editable settings | Linux stores nonsecret settings in the user's XDG config directory. No capture grant or publisher credential is stored. |

## Release acceptance

The headless package gate installs both the Debian package and the no-sudo archive, launches each
actual menu entry in a private Wayland session, and exercises start/cancel/link/stop/window close.
It verifies no video offer before clicking the matched **Admit** row, two decoded WebRTC views of
the real desktop across a theme change, and that **Remove** ends the viewer's media and requires
fresh admission. This gate uses a native loopback receiver; separate CI checks cover the browser
Viewer and Windows build. These checks do not certify a physical Hyprland desktop, native GPU
performance, or the other machine's certificate/firewall setup.

Before declaring a stable build, on a real Hyprland host and a second private LAN machine:

* Open the installed desktop app, cancel the picker once, and verify the port closes. Restart and
  grant exactly one intended source. Check the compositor's sharing indicator and a moving frame
  on the second machine after matching its Viewer ID. Check **Remove**, another connection, and
  a fresh **Admit**. A window share must not show any other application.
* Use **Stop sharing** and the compositor's stop control in separate sessions; the video/port
  and indicator should clear. Close the app once while the picker is open and again while live.
  Reopening it must not recapture. Refusing a certificate or source must never start a fallback.
* Confirm the app is usable at the display's actual scaling and compare the real installed GPUI
  screens with the matching Windows build. Audio, persistent device grants and hardware codecs
  require their own implementation/measurement; do not infer them from a rendered window.

The installed-package CI session uses Sway, PipeWire, and xdg-desktop-portal-wlr's interactive
dmenu chooser (Fuzzel). The portal enumerates the outputs. The test reads the visible output row
and exercises both Escape and an explicit acceptance. This changes only the disposable test
session. The application uses the user's normal XDG ScreenCast picker; a physical Hyprland
session with its default picker is a separate release check.

The stock Ubuntu 24.04 test backend (xdg-desktop-portal-wlr 0.7.1) rejects this
no-device, pixman-only output when screencopy advertises shared memory but no
DMA-BUF ([upstream issue #289](https://github.com/emersion/xdg-desktop-portal-wlr/issues/289)).
To exercise real frames without exposing the runner's DRM devices, the disposable
verifier builds and starts a checksum-pinned 0.7.1 test executable from a temporary
folder. Its small test-only patch keeps the normal SHM negotiation path when
DMA-BUF is absent. The private session checks that exact backend owns the portal bus name.
It still uses the real picker, real PipeWire stream and real compositor frames.
This helper is not packaged, does not replace any system service, and is neither
a requirement nor an installation workaround for real desktops.
