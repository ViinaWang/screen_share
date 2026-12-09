#!/usr/bin/env bash
# Run as an unprivileged user in a disposable Ubuntu VM/container *after* installing the .deb or per-user archive.
# Never reuse the caller's session, display, portal, home, PipeWire socket, or clipboard.
set -euo pipefail
if [[ ( $# != 2 && $# != 4 ) || $EUID == 0 ]]; then
  echo 'Usage (unprivileged): bash scripts/smoke-linux-desktop.sh EMPTY_EVIDENCE_DIR TEST_PORTAL [EXPECTED_USER_DESKTOP_FILE EXPECTED_USER_ELF]' >&2; exit 2
fi
suite="$(cd "$(dirname "$0")/../tests/linux-desktop" && pwd)"
mkdir -p -- "$1"
evidence="$(cd "$1" && pwd)"
if [[ -n "$(ls -A -- "$evidence")" ]]; then echo 'Use an empty evidence directory.' >&2; exit 2; fi
portal=$(realpath -e -- "$2")
[[ "$portal" =~ ^/tmp/screen-share-install\.[[:alnum:]]+/test-portal/xdg-desktop-portal-wlr$ && -x "$portal" ]] || {
  echo 'Expected the verifier-built portal in an isolated test directory.' >&2; exit 2;
}
desktop=$(realpath -e -- "${3:-/usr/share/applications/screen-share.desktop}")
app=$(realpath -e -- "${4:-/usr/lib/screen-share/screen-share}")
[[ ${desktop##*/} == screen-share.desktop && ${desktop%/*} == */applications && -x $app ]] || exit 2
dirs=/usr/share
if [[ $# == 4 ]]; then
  dirs="$(dirname "$(dirname "$desktop")"):/usr/share"
fi
shopt -s nullglob
icds=(/usr/share/vulkan/icd.d/lvp_icd*.json)
if ((${#icds[@]} != 1)); then echo "Missing or ambiguous Mesa lavapipe driver" >&2; exit 2; fi
work="$(mktemp -d /tmp/screen-share-qa.XXXXXXXX)"
trap 'rm -rf -- "$work"' EXIT
umask 077
mkdir -p "$work"/{home,run,config,cache,data,state}
# Fixed paths and env -i are deliberate: no inherited host sessions, capture hooks, or proxies.
# Sway gets only a headless output and its software renderer, never DRM/libinput devices.
cd -- "$work/home"
env -i PATH=/usr/bin:/bin HOME="$work/home" XDG_RUNTIME_DIR="$work/run" \
  XDG_CONFIG_HOME="$work/config" XDG_DATA_HOME="$work/data" XDG_STATE_HOME="$work/state" \
  XDG_CACHE_HOME="$work/cache" XDG_DATA_DIRS="$dirs" XDG_CURRENT_DESKTOP=sway \
  XDG_SESSION_TYPE=wayland LANG=C.UTF-8 LC_ALL=C.UTF-8 WLR_BACKENDS=headless \
  WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
  OMP_THREAD_LIMIT=1 LIBGL_ALWAYS_SOFTWARE=1 VK_ICD_FILENAMES="${icds[0]}" XDG_DESKTOP_PORTAL_DIR=/usr/share/xdg-desktop-portal/portals \
  timeout --signal=TERM --kill-after=10s 8m dbus-run-session -- \
  /usr/bin/python3 -B "$suite/smoke.py" "$evidence" "$desktop" "$app" "$portal"
