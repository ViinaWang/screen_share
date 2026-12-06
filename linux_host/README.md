# Interactive native Wayland host (experimental)

The browser publisher is the lowest-friction option for viewing and exchanging files. This **separate foreground publisher** additionally supports remote pointer, keyboard and Unicode input through XDG RemoteDesktop when available. It never opens a raw input device or restores earlier permission. There is no background service. It is a distinct publisher: stop any existing publisher first.

On Debian-family systems install distro packages: `python3-aiohttp python3-aiortc python3-av python3-numpy python3-dbus-next python3-gi gir1.2-gstreamer-1.0 gir1.2-gst-plugins-base-1.0 gstreamer1.0-pipewire gstreamer1.0-plugins-base`, PipeWire, xdg-desktop-portal and your session’s native backend. On other distributions use their equivalents. Run from an interactive terminal, alongside a separately running `screen-share-signal` serving the matching viewer. Example:

```sh
python3 linux_host/publisher.py --url ws://127.0.0.1:7800/ws --allow-control
```

For a different machine use trusted `wss://host/ws`. The publisher token is prompted without echo if not in `SS_PUBLISHER_TOKEN`. Choose a monitor and devices in the system picker, compare the viewer’s ID, and type `view ID` to admit it. A viewer then presses **Request control**. Only `approve ID` at the host grants control, not its name or QR. Use `deny ID`, `revoke`, `drop ID`, or `stop`. The foreground terminal and system sharing indicator remain visible. End capture in the system picker or Ctrl+C; no automatic resume. To avoid sharing your approval UI, keep the host terminal on an unshared display and use the compositor's trusted stop control if the shared desktop cannot be trusted.

* **GNOME / KDE:** requires their working ScreenCast backend; remote input additionally needs a RemoteDesktop implementation supporting the portal Notify methods. Input and capture come from the **same** approved session. Incomplete device permissions or missing logical monitor size leave control disabled. If the compositor rejects an input method the host stops, rather than bypassing it.
* **Hyprland:** ScreenCast-only portal backends work for viewing; a picker does not prove RemoteDesktop support. Omit `--allow-control` when unavailable. Full remote control is not claimed for a stock ScreenCast-only backend.
* This native path currently sends bounded latest-frame video (one common source, H.264 preferred through aiortc), no system audio or exchange channel. Unlike the portable browser publisher it does not negotiate H.265. Desktop native GPU acceleration, compositor input, HiDPI and input method coverage require physical validation. No global input surveillance/local-key suppression is implemented.
