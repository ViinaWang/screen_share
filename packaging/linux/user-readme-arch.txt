Screen Share desktop: Arch Linux / CachyOS, x86_64, CPython 3.14
================================================================

This user archive uses the same Screen Share desktop binary and system
Wayland portal as the regular Linux archive. Its tested WebRTC dependency
set lives inside the app directory, not in system or user-site Python.
The installer downloads nothing and does not use sudo, pip, or the AUR.

Use your normal distro package management for missing system prerequisites:
  python (standard 3.14), python-av (14 through 19), python-aiohttp,
  python-cryptography, python-dbus-next, python-gobject, python-numpy,
  python-pyee, python-pyopenssl, python-ifaddr, python-dnspython,
  python-typing_extensions, gstreamer, gst-plugins-base, gst-plugin-pipewire,
  libxcb, libxkbcommon, libxkbcommon-x11, fontconfig, wayland, vulkan-icd-loader.
A working Wayland desktop, its matching ScreenCast portal, a PipeWire session,
and a Vulkan driver are required for sharing. This archive adds none of them.

Extract the archive as yourself, then run ./install.sh --check. If the check
passes, run ./install.sh and open Screen Share from the application menu.
Do not downgrade system Python or PyAV to force a different archive to work.
If the distro has moved to another ABI, use the corresponding Screen Share
build after it has been tested.

Start from Screens or Windows, accept the compositor's picker, then share the
Viewer link. Compare the Viewer's ID before clicking Admit. Remove revokes
viewing; Stop sharing or closing the app ends the share. The default link
works only on the host. Private LAN access needs an explicitly configured
trusted certificate. The Linux desktop is view-only.

Uninstall or roll back
-----------------------
Quit the app, then run the uninstall path printed by the installer
(default: ~/.local/share/screen-share/uninstall). The private runtime and
menu entry are removed; personal settings and unrelated entries remain.
The installer never overwrites an existing installation. To roll back,
extract the previous compatible archive, run its --check, and install it.
