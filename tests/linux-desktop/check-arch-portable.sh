#!/usr/bin/env bash
# Real archive preflight/install/import/uninstall as a nonroot user in a disposable Arch root.
set -euo pipefail
[[ $EUID != 0 && ( $# == 1 || $# == 2 ) ]] || { echo "Usage (nonroot Arch): $0 ARCH_CP314.tar.gz [STANDARD.tar.gz]" >&2; exit 2; }
[[ $(. /etc/os-release && echo "$ID") == arch ]] || { echo "Use the isolated Arch packaging gate." >&2; exit 2; }
/usr/bin/python3 -E -s -P -B - <<'PY'
import importlib.util, site, sys
assert sys.version_info[:2] == (3, 14) and sys.flags.ignore_environment and not site.ENABLE_USER_SITE
assert importlib.util.find_spec("aiortc") is None, "System aiortc would mask a broken private runtime"
PY
archive=$(realpath -e -- "$1")
standard=""
if [[ $# == 2 ]]; then standard=$(realpath -e -- "$2"); fi
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
export HOME="$work/home" XDG_DATA_HOME="$work/Desktop data" XDG_CONFIG_HOME="$work/config" XDG_CACHE_HOME="$work/cache"
mkdir -p "$HOME" "$XDG_CONFIG_HOME/screen-share" "$XDG_CACHE_HOME" "$work/foreign cwd" "$work/arch" "$work/standard"
unset DISPLAY WAYLAND_DISPLAY DBUS_SESSION_BUS_ADDRESS XDG_RUNTIME_DIR
extract() {
  /usr/bin/python3 -E -s -P -B - "$1" "$2" <<'PY'
from pathlib import PurePosixPath
import sys, tarfile
with tarfile.open(sys.argv[1],"r:gz") as tar:
    names = set()
    for m in tar.getmembers():
        p = PurePosixPath(m.name)
        if (p in names or not p.parts or p.parts[0] != "screen-share-user"
                or ".." in p.parts or not (m.isfile() or m.isdir())):
            raise SystemExit(f"Unexpected archive entry {m.name}")
        names.add(p)
    tar.extractall(sys.argv[2], filter="data")
PY
}
extract "$archive" "$work/arch"
bundle="$work/arch/screen-share-user"
if [[ -n $standard ]]; then
  extract "$standard" "$work/standard"
  if "$work/standard/screen-share-user/install.sh" --check >"$work/standard.log" 2>&1; then
    echo 'The ordinary archive should still require system aiortc.' >&2; exit 1
  fi
  grep -q "No module named 'aiortc'" "$work/standard.log"
  echo 'PASS: ordinary package retains the system Python dependency route.'
fi

cd "$work/foreign cwd"
for module in av gi arch_runtime json; do
  printf 'raise AssertionError("unsafe working-directory import")\n' >"$module.py"
done
export PYTHONPATH="$PWD"
"$bundle/install.sh" --check
[[ ! -e $XDG_DATA_HOME ]]
"$bundle/install.sh"
app="$XDG_DATA_HOME/screen-share"
menu="$XDG_DATA_HOME/applications/screen-share.desktop"
[[ -r $menu ]]
for name in screen-share screen-share-signal; do
  [[ $(sha256sum <"$bundle/app/$name") == "$(sha256sum <"$app/$name")" ]]
done
"$app/screen-share-signal" --help >/dev/null
/usr/bin/python3 -E -s -u "$app/linux_host/publisher.py" --help >/dev/null
/usr/bin/python3 -E -s -P -B - "$app" "$menu" <<'PY'
from pathlib import Path
import shlex, sys
app = Path(sys.argv[1])
sys.path.insert(0, str(app / "linux_host"))
import capture, desktop_bridge, publisher, aiortc, av, gi
from gi.repository import Gio
assert Path(aiortc.__file__).is_relative_to(app / "arch-runtime-cp314")
for module in (av, gi):
    assert Path(module.__file__).is_relative_to("/usr/lib/python3.14")
entry = Gio.DesktopAppInfo.new("screen-share.desktop")
assert entry and entry.should_show() and Path(entry.get_filename()).samefile(sys.argv[2])
assert shlex.split(entry.get_commandline()) == [str(app / "screen-share")]
print(f"PASS: installed publisher imports app-owned aiortc {aiortc.__version__} and system PyAV {av.__version__}.")
PY

owned="$app/arch-runtime-cp314/aiortc/__init__.py"
printf '\n# fixture modification\n' >> "$owned"
if /usr/bin/python3 -E -s -u "$app/linux_host/publisher.py" --help >"$work/tamper.log" 2>&1; then
  echo 'Changed application runtime unexpectedly ran.' >&2; exit 1
fi
grep -q 'The private Arch runtime is missing, modified or unsafe' "$work/tamper.log"
if "$app/uninstall" >"$work/uninstall-tamper.log" 2>&1; then
  echo 'Uninstaller removed changed files.' >&2; exit 1
fi
grep -q 'Modified or untracked files left untouched' "$work/uninstall-tamper.log"
cp "$bundle/app/arch-runtime-cp314/aiortc/__init__.py" "$owned"
touch "$XDG_DATA_HOME/applications/unrelated-desktop-entry" "$XDG_CONFIG_HOME/screen-share/unrelated-config"
"$app/uninstall"
[[ ! -e $app && ! -e $menu && -f $XDG_DATA_HOME/applications/unrelated-desktop-entry && -f $XDG_CONFIG_HOME/screen-share/unrelated-config ]]
echo 'PASS: Arch portable preflight, installs, runtime provenance, tamper refusal, and complete safe uninstall. No GUI or compositor test.'
