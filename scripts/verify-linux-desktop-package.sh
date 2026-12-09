#!/usr/bin/env bash
# --contents never installs. --disposable is deliberately opt-in and root-only:
# run it in a fresh amd64 Ubuntu/Debian container, NOT on a user's computer.
set -euo pipefail
usage() {
  printf 'Usage: %s --contents PACKAGE.deb\n       %s --disposable PACKAGE.deb [EVIDENCE_DIR]\n' "$0" "$0" >&2
  exit 2
}
[[ $# -ge 2 && $# -le 3 ]] || usage
root=$(cd -- "$(dirname -- "$0")/.." && pwd)
mode=$1; deb=$(realpath -e -- "$2"); audit="$root/packaging/linux/check.py"
if [[ $mode == --contents && $# == 2 ]]; then exec python3 -B "$audit" deb "$deb"; fi
[[ $mode == --disposable ]] || usage
[[ $(id -u) = 0 && $(dpkg --print-architecture) = amd64 ]] || {
  echo "Use a fresh amd64 Debian/Ubuntu container as root." >&2; exit 2;
}
[[ -f /.dockerenv || -f /run/.containerenv || ( ${GITHUB_ACTIONS:-} = true && ${RUNNER_ENVIRONMENT:-} = github-hosted ) ]] || {
  echo "Refusing to install/purge outside a disposable container or hosted Actions runner." >&2; exit 2;
}
app=/usr/lib/screen-share
menu=/usr/share/applications/screen-share.desktop
icon=/usr/share/icons/hicolor/scalable/apps/screen-share.svg
paths=("$app" "$menu" "$icon" /usr/bin/screen-share /usr/share/doc/screen-share)
absent() {
  local path
  for path in "${paths[@]}"; do
    if [[ -e $path || -L $path ]]; then echo "Unexpected existing path: $path" >&2; return 1; fi
  done
}
absent
if dpkg-query -W -f='${Status}' screen-share >/dev/null 2>&1; then
  echo "Start with no previously installed screen-share package." >&2; exit 2
fi
[[ ! -e "$root/frontend/dist" ]] || {
  echo "Do not mount the build tree: a clean installation must not read frontend/dist." >&2; exit 2;
}
[[ -r "$root/scripts/smoke-linux-desktop.sh" && -d "$root/tests/linux-desktop" ]] || {
  echo "Mount scripts, packaging/linux and tests/linux-desktop as the verification harness." >&2; exit 2;
}
qa=screen-share-qa
! id "$qa" >/dev/null 2>&1 || { echo "Unexpected existing QA account; use a clean image." >&2; exit 2; }
job=$(mktemp -d /tmp/screen-share-install.XXXXXXXX); chmod 0755 "$job"
proof="$job/proof"; home="$job/home"; evidence=${3:-}
mkdir -p "$proof"
if [[ -n $evidence ]]; then
  mkdir -p -- "$evidence"; evidence=$(realpath -e -- "$evidence")
  [[ -z $(find "$evidence" -mindepth 1 -maxdepth 1 -print -quit) ]] || {
    echo "Use a new, empty evidence directory." >&2; exit 2;
  }
fi
purge_requested=0
purge_deb() {
  apt-get purge -y screen-share > "$proof/purge.log" 2>&1 || return 1
  absent || return 1
  [[ $(dpkg-query -W -f='${db:Status-Status}' screen-share 2>/dev/null) != installed ]] || return 1
  purge_requested=0
  echo 'PASS: package purged; all desktop entry, binary, helper, documentation and icon paths removed.' | tee -a "$proof/purge.log"
}
export DEBIAN_FRONTEND=noninteractive
cleanup() {
  local rc=$? cleanup_rc=0
  trap - EXIT; set +e
  if ((purge_requested)); then
    purge_deb || cleanup_rc=1
  fi
  if id "$qa" >/dev/null 2>&1; then userdel "$qa" >/dev/null 2>&1 || cleanup_rc=1; fi
  if [[ -n $evidence ]]; then chmod -R a+rX -- "$proof" && cp -r -- "$proof"/. "$evidence"/ || cleanup_rc=1; fi
  rm -rf -- "$job"
  if ((rc)); then exit "$rc"; fi
  exit "$cleanup_rc"
}
trap cleanup EXIT
apt-get update -qq
# Bootstrap only the interpreter needed for a safe archive/read-only contents audit.
# Install visual-test tools *after* exercising runtime imports, plugins and the
# bundled signaling executable so they cannot mask missing package dependencies.
apt-get install -y --no-install-recommends python3
/usr/bin/python3 -B "$audit" deb "$deb"
version=$(dpkg-deb -f "$deb" Version)
archive="$(dirname -- "$deb")/screen-share_${version}_linux-x86_64-user.tar.gz"
[[ -f $archive ]] || { echo "Missing user archive derived from this .deb: $archive" >&2; exit 1; }
dpkg-deb -I "$deb" > "$proof/package-info.txt"
dpkg-deb -c "$deb" > "$proof/package-files.txt"
sha256sum "$deb" "$archive" > "$proof/package-sha256.txt"
# The official Ubuntu container excludes /usr/share/doc/* by default.
# Retain this package's docs for the integrity check only; do not edit dpkg config.
apt-get -o 'DPkg::Options::=--path-include=/usr/share/doc/screen-share/*' \
  install -y --no-install-recommends "$deb"
purge_requested=1
[[ $(dpkg-query -W -f='${db:Status-Status}' screen-share) == installed ]]
[[ $(readlink -f /usr/bin/screen-share) == "$app/screen-share" && -x /usr/bin/screen-share && -x "$app/screen-share-signal" ]]
[[ -s "$icon" && -r "$menu" ]]
dpkg --verify screen-share > "$proof/installed-verify.txt"
if [[ -s "$proof/installed-verify.txt" ]]; then
  cat "$proof/installed-verify.txt" >&2
  exit 1
fi
for exe in "$app/screen-share" "$app/screen-share-signal"; do
  ldd "$exe" > "$proof/ldd-${exe##*/}.txt"
  if grep -q 'not found' "$proof/ldd-${exe##*/}.txt"; then cat "$proof/ldd-${exe##*/}.txt" >&2; exit 1; fi
done
useradd --create-home --home-dir "$home" --user-group --shell /bin/bash "$qa"
install -d -m 0755 -o "$qa" -g "$qa" "$proof/desktop" "$proof/desktop-user"
as_desktop_user() {
  (cd "$home" && runuser -u "$qa" -- env -i HOME="$home" USER="$qa" LOGNAME="$qa" LANG=C.UTF-8 \
    PATH=/usr/bin:/bin PYTHONDONTWRITEBYTECODE=1 "$@")
}
as_desktop_user /usr/bin/python3 -B "$app/linux_host/publisher.py" --help >/dev/null
as_desktop_user /usr/bin/python3 -B "$app/linux_host/launcher.py" --help >/dev/null
as_desktop_user /usr/bin/python3 -B - "$app" "$menu" <<'PY'
import configparser
from pathlib import Path
import sys

sys.path.insert(0, str(Path(sys.argv[1]) / "linux_host"))
import aiohttp, aiortc, av, cryptography, dbus_next, gi, numpy
import capture, consent, desktop_bridge, exchange, portal, publisher, trust_access, trusted
from gi.repository import Gst
Gst.init(None)
required = ("pipewiresrc", "queue", "videoconvert", "videoscale", "appsink")
missing = [n for n in required if Gst.ElementFactory.find(n) is None]
if missing:
    raise SystemExit(f"Missing native GStreamer elements: {missing}")
d = configparser.ConfigParser(interpolation=None)
d.read(sys.argv[2])
e = d["Desktop Entry"]
if (e.get("Type"), e.get("Name"), e.get("Exec"), e.get("TryExec"), e.get("Icon"),
    e.getboolean("Terminal")) != ("Application", "Screen Share", "screen-share", "screen-share", "screen-share", False):
    raise SystemExit("Installed .desktop file does not launch the native GUI directly")
print("PASS: installed native publisher/bridge imports, PipeWire/GStreamer elements and application menu metadata")
PY
as_desktop_user /usr/bin/python3 -B "$root/scripts/smoke-signal.py" "$app/screen-share-signal" | tee "$proof/signal-smoke.txt"
# Test-only compositor, capture backend, synthetic input, screenshot/OCR tools;
# none are host privileges or dependencies forced onto an existing user's desktop.
apt-get install -y --no-install-recommends \
  sway grim fuzzel wlrctl wl-clipboard dbus-daemon libglib2.0-bin desktop-file-utils \
  mesa-vulkan-drivers libgl1-mesa-dri fonts-dejavu-core tesseract-ocr tesseract-ocr-eng python3-pil \
  xdg-desktop-portal-wlr pipewire-bin wireplumber wtype procps \
  ca-certificates curl patch gcc libc6-dev pkg-config meson ninja-build libwayland-dev wayland-protocols \
  libpipewire-0.3-dev libinih-dev libgbm-dev libdrm-dev libsystemd-dev
# Check real-pixel OCR regressions under the same Tesseract as the live driver.
as_desktop_user /usr/bin/python3 -B -m unittest discover -s "$root/tests/linux-desktop" \
  -p 'test_harness.py' -v > "$proof/harness-tests.log" 2>&1 || {
  cat "$proof/harness-tests.log" >&2; exit 1;
}
# Ubuntu Noble's stock xdpw rejects Sway's device-free pixman output after chooser approval.
# Build only the isolated test backend; do not replace the distro's portal or package it.
bash "$root/scripts/build-ci-wlr-portal.sh" "$job/test-portal" > "$proof/test-portal-build.log" 2>&1 || {
  cat "$proof/test-portal-build.log" >&2; exit 1;
}
qa_portal="$job/test-portal/xdg-desktop-portal-wlr"
sha256sum "$qa_portal" > "$proof/test-portal-sha256.txt"
desktop-file-validate "$menu"
as_desktop_user bash "$root/scripts/smoke-linux-desktop.sh" "$proof/desktop" "$qa_portal"
# The no-sudo package must carry the *same bytes*, not another build.
(cd "$app" && sha256sum screen-share screen-share-signal linux_host/*.py) > "$proof/deb-app-sha256.txt"
user_icon_sha=$(sha256sum "$icon" | cut -d' ' -f1)
purge_deb

# Install the user artifact as the nonroot desktop user, with the .deb absent
# and its dependencies still available. A space in the installation path
# catches Exec quoting and applications that accidentally depend on PATH.
install -d -m 0700 -o "$qa" -g "$qa" "$home/extract"
install -m 0644 "$archive" "$job/user-bundle.tar.gz"
as_desktop_user /usr/bin/python3 -B - "$job/user-bundle.tar.gz" "$home/extract" <<'PYARCH'
from pathlib import Path, PurePosixPath
import sys, tarfile
with tarfile.open(sys.argv[1], "r:gz") as t:
    for m in t.getmembers():
        n = PurePosixPath(m.name)
        if (not n.parts or n.parts[0] != "screen-share-user" or ".." in n.parts or
                not (m.isfile() or m.isdir())):
            raise SystemExit(f"Unexpected portable archive member: {m.name}")
    t.extractall(Path(sys.argv[2]), filter="data")
PYARCH
bundle="$home/extract/screen-share-user"; xdg="$home/Desktop data"
user_root="$xdg/screen-share"; user_menu="$xdg/applications/screen-share.desktop"
as_desktop_user env XDG_DATA_HOME="$xdg" "$bundle/install.sh" --check | tee "$proof/user-preflight.log"
as_desktop_user env XDG_DATA_HOME="$xdg" "$bundle/install.sh" | tee "$proof/user-install.log"
(cd "$user_root" && sha256sum -c "$proof/deb-app-sha256.txt") > "$proof/user-payload-compare.txt"
[[ $(sha256sum "$user_root/screen-share.svg" | cut -d' ' -f1) == "$user_icon_sha" ]]
desktop-file-validate "$user_menu"
as_desktop_user bash "$root/scripts/smoke-linux-desktop.sh" "$proof/desktop-user" "$qa_portal" "$user_menu" "$user_root/screen-share"
as_desktop_user touch "$xdg/applications/unrelated-desktop-entry"
as_desktop_user env XDG_DATA_HOME="$xdg" "$user_root/uninstall" | tee "$proof/user-uninstall.log"
[[ ! -e "$user_root" && ! -e "$user_menu" && -f "$xdg/applications/unrelated-desktop-entry" ]]
echo 'PASS: exact user payload installed, launched from the menu, and uninstalled without touching unrelated entries.'
