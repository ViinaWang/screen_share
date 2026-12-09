# Native Hyprland: viewing and per-offer exchange

This trial uses the existing foreground Linux host and the official XDG ScreenCast picker. It does **not** inject keyboard or pointer input on Hyprland, claim a persistent grant there, install a portal implementation, or change compositor permissions.

## Check and start

For a matching release-candidate bundle, start with [the one-command Linux launcher](linux-lan-launcher.md). Previous trial archives (e.g. CI #15) and external deployments still use the separate commands below.

From your Hyprland session, with the [native host dependencies](../linux_host/README.md) installed:

```sh
python3 linux_host/publisher.py --check-capabilities
python3 linux_host/publisher.py --url wss://share.example/ws --show-cursor
```

The first command prints what the current portal advertises without opening a picker, asking for a publisher token or starting a share. `null` means the service/property did not return a valid answer; it does not mean your session granted or rejected a permission. If the portal is not running, check the Wayland session's normal portal setup; this command does not install or start a backend. The second command requires the normal local picker and one monitor. `--show-cursor` requests an embedded cursor only if advertised; omit it to leave the system's cursor setting unchanged.

Compare the viewer ID, then type `view ID`. The Viewer says **View only** and explains why Control is absent while Exchange can still be enabled individually. Set `exchange-on ID` for a specific admitted viewer and approve each offer separately. `exchange-off ID`, `drop ID` and `stop` retain their existing behavior. There is no auto-approval, native clipboard polling, or background service.

An explicit `--allow-control` or `--trusted-viewers` on Hyprland stops before the picker or login/token prompt, even if a custom portal on the bus advertises keyboard and pointer. Start a new invocation without those flags to use one-time viewing. Supported GNOME/KDE Wayland control still requires both devices advertised, a verified unlocked desktop monitor, a fresh RemoteDesktop+ScreenCast picker with both devices granted, and individual viewer authorization. If a check fails, it does not try another input route. A dropped lock monitor or portal ends the share, not pauses it for automatic resume.

## Upstream feasibility (checked December 7, 2026)

| Candidate | Verified in upstream source | Why this trial does not enable control |
| --- | --- | --- |
| Stock portal | [XDPH v1.5.0 manifest](https://github.com/hyprwm/xdg-desktop-portal-hyprland/blob/v1.5.0/hyprland.portal) and [current manifest](https://github.com/hyprwm/xdg-desktop-portal-hyprland/blob/main/hyprland.portal) declare ScreenCast and InputCapture but not RemoteDesktop. [PR #402](https://github.com/hyprwm/xdg-desktop-portal-hyprland/pull/402) proposing RemoteDesktop / ConnectToEIS was open at review. | InputCapture's ability to obtain local input is not a permission to deliver remote input. A proposed EIS endpoint is not a stable or verified backend. |
| Standard Wayland virtual devices | Hyprland v0.57.2 wires [virtual keyboards](https://github.com/hyprwm/Hyprland/blob/v0.57.2/src/protocols/VirtualKeyboard.cpp) and [virtual pointers](https://github.com/hyprwm/Hyprland/blob/v0.57.2/src/protocols/VirtualPointer.cpp) into the regular [seat input paths](https://github.com/hyprwm/Hyprland/blob/v0.57.2/src/managers/input/InputManager.cpp), which handle lock surfaces. | Creating a device is not a capture-session-scoped input grant. Neither protocol supplies a per-event condition that forbids delivery to a lock surface. A local yes/no prompt by itself does not close that gap. |
| Lock monitoring | [Lock-notify protocol](https://github.com/hyprwm/hyprland-protocols/blob/main/protocols/hyprland-lock-notify-v1.xml) reports when the transition is complete. [Stable lock manager](https://github.com/hyprwm/Hyprland/blob/v0.57.2/src/managers/SessionLockManager.cpp) waits for lock frames before notification on active outputs. The [hyprctl lock query](https://wiki.hypr.land/0.57.0/configuring/core/advanced-configuration/using-hyprctl/) reads state in a separate request. | An async signal or separate state query cannot make the subsequent delivery atomic across the point where compositor focus switches to the lock screen. It may inform UI, not authorize input. |
| Plugins / Lua | [Hyprland plugin guidance](https://wiki.hypr.land/hyprland-plugins/development/plugin-guidelines/) describes version-matched native plugins and hooks; [Lua events](https://wiki.hypr.land/configuring/core/advanced-configuration/events/) describe general input notifications. | No documented stock API was found that ties a remote device to one capture session and rejects its events at delivery when locked. A purpose-built compositor-side component could be investigated separately, but would constitute new trusted code with version-matching, device-identification, teardown and audit requirements. It is not a safe client-side shortcut. |

**Still missing for Hyprland control:** a maintained, permission-scoped sender endpoint tied to the approved capture/monitor, compositor-side admission and atomic rejection before lock-surface delivery (including queued input), and dependable device/held-state teardown on denial, lock, stop, session loss or driver failure. To qualify a supported route, verify those properties on a real or nested Hyprland compositor with a harmless test window, including lock transition, resume after unlock (must stay stopped), scope/approval and controller revocation. Use a fresh local system picker; do not widen seat permissions or restore earlier portal grants to make a test pass.

**Current evidence:** CI checks the non-mutating properties over real D-Bus in an isolated fixture and runs Chromium against the native host with synthetic video, manual admission, mode labels and separately approved text/file exchange. Those tests do not validate a real Hyprland picker, visible cursor composition, compositor input delivery, lock behavior or hardware codecs. The Dot cloud environment used for the signaling executable check had no installed Hyprland/nested compositor or exposed GPU render node.
