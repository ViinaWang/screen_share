SCREEN SHARE | Linux x86_64 user installation
Extract the archive. As the logged-in user, run ./install.sh once, then pick
Screen Share from your desktop's application menu. Do not use sudo. The menu
launches the Rust desktop app; no terminal or browser is the host UI.

./install.sh --check only checks files and libraries. ./install.sh --uninstall
or ~/.local/share/screen-share/uninstall removes the app and menu entry, not
personal settings. With XDG_DATA_HOME set, use that directory instead of
~/.local/share. Remove an older user install before updating. Modified or
unrelated files are never overwritten. No system packages, keys, services,
firewall rules, trust stores or portal permissions are configured.

Requirements: modern 64-bit x86 Linux with glibc compatible with the binary,
a working Vulkan driver (hardware or Mesa), Wayland, xkbcommon including the
X11 support library, Fontconfig and a usable font. Capture needs a functioning
PipeWire session, the ScreenCast backend for your compositor, GStreamer with
pipewiresrc and base plugins, and /usr/bin/python3 with aiohttp, aiortc, av,
cryptography, dbus_next, gi (Gst/GstVideo typelibs) and numpy. The preflight
checks the system interpreter that the app really uses. It does not open a
picker, imply that a GPU works, or test your desktop remotely.

On CachyOS/Arch with Hyprland use this archive, not the .deb. An already
working xdg-desktop-portal-hyprland and PipeWire desktop are prerequisites.
Arch names include libxkbcommon-x11, python-gobject, python-av, python-numpy,
gst-plugin-pipewire and gst-plugins-base. aiortc must already import in the
system Python. Check your distro's packaging; using this installer does not
add the AUR, run pip, or install anything on your behalf. This is a generic
glibc build, not a CachyOS-native package or certification of that compositor.
A real OS picker and explicit viewer approval are still required.
