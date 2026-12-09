#!/usr/bin/env bash
# CI only: prepare a clean dated Arch container, then test real user archive operations.
set -euo pipefail
[[ $# == 2 && $EUID == 0 && ( -f /.dockerenv || -f /run/.containerenv ) ]] || {
  echo 'Run only inside the disposable Arch CI container: ARCH_CP314.tar.gz STANDARD.tar.gz' >&2
  exit 2
}
[[ $(. /etc/os-release && echo "$ID") == arch && $(uname -m) == x86_64 ]]
suite="$(cd -- "$(dirname -- "$0")/../tests/linux-desktop" && pwd)"
arch=$(realpath -e -- "$1")
standard=$(realpath -e -- "$2")
work=$(mktemp -d /tmp/screen-share-arch.XXXXXXXX)
trap 'rm -rf -- "$work"' EXIT
chmod 0755 "$work"
cat >"$work/pacman.conf" <<'EOF'
[options]
Architecture = x86_64
SigLevel = Required DatabaseOptional
ParallelDownloads = 5
[core]
Server = https://archive.archlinux.org/repos/2026/12/09/$repo/os/$arch
[extra]
Server = https://archive.archlinux.org/repos/2026/12/09/$repo/os/$arch
EOF
pacman-key --init
pacman-key --populate archlinux
pacman --config "$work/pacman.conf" -Syyuu --noconfirm --needed \
  python python-av python-aiohttp python-cryptography python-dbus-next python-gobject python-numpy \
  python-pyee python-pyopenssl python-ifaddr python-dnspython python-typing_extensions \
  gstreamer gst-plugins-base gst-plugin-pipewire libxcb libxkbcommon libxkbcommon-x11 fontconfig wayland vulkan-icd-loader
pacman -Q python python-av gstreamer gst-plugin-pipewire glibc
qa=screen-share-qa
! id "$qa" >/dev/null 2>&1 || { echo 'Use a clean test container.' >&2; exit 1; }
useradd --create-home --home-dir "$work/home" --shell /usr/bin/bash "$qa"
runuser -u "$qa" -- env -i HOME="$work/home" LANG=C.UTF-8 PATH=/usr/bin:/bin \
  /usr/bin/bash "$suite/check-arch-portable.sh" "$arch" "$standard"
