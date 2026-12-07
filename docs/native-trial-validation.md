# Native host trial: what to validate next

This is a test plan, not a hardware support claim. The portable browser host, native Wayland host, and native Windows host are different publishers. Use a disposable test desktop or a volunteered test machine; do not install remote-input services or change system security policy to make a test pass.

| Area | Trial implementation | Acceptance gate before calling it supported |
|---|---|---|
| Paired browser | Experimental Linux foreground host; Chrome/aiortc loopback and scoped proof tests in CI | Enroll once, close the browser, start a fresh picker-approved share, confirm reconnect. Clear browser data and repeat: no automatic access. Exercise keyboard layout, HiDPI and device revocation on real hardware. |
| Locking | Explicit GNOME/KDE lock monitor; unknown/missing monitor refuses trusted mode | Start sharing a harmless test card. Lock from the desktop while a paired device is connected. The process must stop and unlock must **not** resume it. Repeat on lost lock service/portal and passive waiting viewers; inspect behavior on fast user switching and suspend before extending support. |
| Hyprland input | No native control backend in this trial; stock portal capture may be view-only | Prefer a compositor-provided, permission-scoped RemoteDesktop/EIS session if available. Any different backend must be separately selected and explicitly authorized locally, tied to one foreground monitor share with a visible stop/revoke control. If a required permission, lock signal or release-on-disconnect mechanism is missing, report **view only**. A cancelled portal request must **never** try a second input route. |
| Linux H.264 sender | aiortc codec negotiation, no project-selected hardware encoder | On the same source, test a software baseline, then VA-API, then NVENC. Verify selected device/encoder, negotiated H.264 profile and first decoded frame in the receiver. Record resolution, rate, dropped frames, CPU and GPU activity. If startup or encode fails, retry the documented software baseline without re-requesting unrelated permissions. A codec appearing in a list is not evidence it encoded a frame. |
| Linux viewer decoding | Browser chooses its decoder | Report codec + observed decoder where exposed, otherwise **not reported**. Do not infer hardware decode from OS/GPU brand. Verify with real Linux browsers; software-only cloud CI is not a GPU test. |
| Audio | No native Wayland system audio in this trial | Non-blocking. Do not silently select a microphone or default audio monitor. |

The CI Linux signaling executable is suitable for a loopback HTTP/API and static viewer smoke test. It is not a native graphical capture test. Keep URLs, scope labels, and the View/Control/Exchange indicators truthful on each host.
