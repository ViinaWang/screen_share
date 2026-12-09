# Linux native LAN host: release-candidate launcher

For the desktop app, use [Screen Share for Wayland](linux-desktop.md) from your application menu.
The following is the **terminal** option, not the desktop GUI.

Use the matching Linux x64 Wayland archive. It contains the screen-share-lan launcher, the native Python host, and the Rust signaling service with the web Viewer inside. Extract the entire archive together: no extra server or manually copied token is needed. Internally these are supervised child processes, not a single native GUI binary. The old standalone/native commands still work for an external deployment.

### Try it on the sharing machine

Use a foreground terminal **inside the Wayland session**. Install the [native host dependencies](../linux_host/README.md), including PipeWire and the normal desktop portal. The launcher does not change the firewall, install a portal or grant desktop permissions.

```sh
./screen-share-lan --check-capabilities  # inspect the portal, without starting a share
./screen-share-lan                       # no options: just this machine, not the LAN
```

Open the printed local Viewer URL, choose a harmless monitor in the system picker, compare the displayed viewer ID and type **view ID** in the host terminal. Sharing a real screen and admitting a viewer are separate actions. Use **exchange-on ID** only if that viewer should be able to offer files/text; approve each offer. Type **stop** or press Ctrl-C to close both services. Cancelling the picker or losing either process ends the session; it never reopens the picker automatically. If port 7800 is busy, leave the other process alone; use `--port 0` for a free port instead.

### Let another device on your private LAN view

Supply the host's **specific RFC1918 IPv4 interface address**, not a wildcard. Use a certificate whose IP Subject Alternative Name matches that address and whose issuer the viewers trust. If the host does not already trust that chain, pass the public issuing CA in `--tls-ca` (this affects the current invocation only). The key stays on the host. The launcher does not install a CA, use a public relay, or ask anyone to ignore a browser certificate warning.

```sh
./screen-share-lan --lan 192.168.1.20 --tls-cert /path/to/host-chain.pem \
  --tls-key /path/to/host-key.pem --tls-ca /path/to/issuing-ca.pem
```

The receiving browser opens the printed **https://192.168.1.20:7800/** address. Local publisher authentication is automatic using an ephemeral bearer header. The Viewer link contains no credential. Without a trusted LAN certificate, the supported starter mode is local-only HTTP; test it on the host rather than publishing an insecure link. A name-only certificate, IPv6 LAN, public hosting, automatic certificate enrollment and an unattended background service are outside this RC.

Stock Hyprland stays **view-only** plus separately approved exchange. This launcher never asks for remote keyboard/mouse, persistent grants, or audio. GNOME/KDE users who need a different mode should use the [existing explicit native CLI](../linux_host/README.md), not a permission fallback. Windows' embedded desktop mode is unchanged.

### Before promoting to stable

1. On a real Hyprland session, use the packaged entry point, cancel the picker and check that its TCP listener closes. Restart it, pick a real monitor, confirm the visible sharing indicator, then admit a second machine by the displayed ID.
2. Use a trusted LAN certificate on both devices. Verify a video frame, optional cursor if supported, keyboard/pointer controls absent, no incoming file saved without acceptance and no viewing by a newly connected client until admitted. Dropping a viewer, stopping from the portal, `stop`, and Ctrl-C must clean up the share.
3. Run the packaged CI smoke (from a checkout after building the matching signal binary with the Viewer embedded):

   ```sh
   SCREEN_SHARE_TEST_SIGNAL="$PWD/target/debug/screen-share-signal" \
     /usr/bin/python3 -m unittest discover -s linux_host -p 'test_launcher.py' -v
   ```

   Tests use an isolated package and real Rust HTTP(S)/Viewer and native publisher with a synthetic capture/picker, plus controlled subprocesses for failure cases. They cannot certify GPU encoders, physical capture, second-device network configuration or the compositor's lock behavior.
