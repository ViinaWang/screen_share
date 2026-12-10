# Direct Linux ScreenCast capture feasibility target

Not a shipping executable and not wired into `ss-app` or `ss-core`. This small,
separately locked Cargo workspace tests a direct Linux source while the
application's Rust RTC adapter is reviewed separately. No changes to the main
workspace, Windows, encoding, Viewer, transport, crypto or release workflows.

The host must ask the XDG ScreenCast portal to select **one** requested monitor
or window, without a restore token. It uses the approved, restricted FD
(`pw_context_connect_fd`) and the returned stream serial, or the exact legacy
node ID when the portal doesn't provide a serial. It won't connect to a default
remote, unrelated node or fallback capture backend. Session/owner loss and local
Stop cancel the worker; Stop also works while the picker is open. Each new share
gets a new system picker; no permissions are persisted here. Both
`SelectSources` and `Start` can wait for a person, depending on the backend.
Stop closes the pending request and session without ever opening media.
Older wlr backends that wait synchronously for an external chooser may leave
that UI visible until it is dismissed; it no longer belongs to a live client.

The adapter negotiates one CPU-readable 8-bit packed plane: BGRx, BGRA, RGBx or
RGBA, in native sizes up to 7680×4320. It validates dimensions, positive stride,
chunk bounds and memory type, then copies only the requested pixel bytes.
There is one latest frame, not a backlog; copying releases the PipeWire buffer
before handing the application an owned frame. DMA-BUF-only, HDR, cropping,
orientation metadata, resizing, encoding and inputs are out of scope. A portal
that can't confirm the requested window type does not get substituted with a
monitor. No GStreamer, FFmpeg, Python or IPC helper is used by this target.

## Build and verify

Linux build inputs: a modern Rust toolchain, C toolchain, `pkg-config`,
`libpipewire-0.3-dev` (including libspa development files), `libclang-dev` for
bindgen. Runtime uses the system PipeWire library, daemon, session manager and
desktop ScreenCast portal. Rust's `pipewire` / `libspa` / sys versions are
0.10.1, using the PipeWire 0.3.77 API feature subset. `ashpd` 0.13.13, the
zbus/zvariant/serde protocol dependencies, Tokio and utilities reuse existing
application versions. Windows target and official packaging are unaffected.

```sh
m=crates/ss-linux-capture/Cargo.toml
cargo test --locked --all-targets --manifest-path "$m"
cargo build --locked --release --example portal_frames --manifest-path "$m"
```

To test real capture, use an unprivileged **disposable Ubuntu 24.04** session
with Sway/pixman, PipeWire, WirePlumber and the real wlr portal backend. It also
needs `swaybg grim fuzzel wtype dbus-daemon libglib2.0-bin jq tesseract-ocr
tesseract-ocr-eng fonts-dejavu-core`. Build the existing repository's
test-only SHM-compatible xdpw (no production installation):

```sh
work=$(mktemp -d /tmp/screen-share-install.XXXXXXXX)
bash scripts/build-ci-wlr-portal.sh "$work/test-portal"
mkdir "$work/evidence"
bash crates/ss-linux-capture/tests/wayland-smoke.sh \
  "${CARGO_TARGET_DIR:-crates/ss-linux-capture/target}/release/examples/portal_frames" \
  "$work/test-portal/xdg-desktop-portal-wlr" "$work/evidence"
```

The real portal sends the output list to an interactive chooser. The harness
observes its PID and rendered output name, denies one request, abandons another
while the picker is still open, then accepts two requests normally. Each allowed
session must receive distinctly dark and light compositor pixels through the
actual restricted PipeWire connection. It inspects graph creation/removal and
requires termination on local Stop or loss of the portal frontend. For a
legacy chooser that stays visible after a proven local Stop, the test logs the
limitation and presses Escape before asking for the next share. No screen
frames or permissions come from the harness itself. The headless result is not
a physical Hyprland/KDE/GNOME compatibility result or a GPUI acceptance test.

This branch only runs the capture probe workflow. It cannot publish or package the product; desktop integration and release are verified separately.
