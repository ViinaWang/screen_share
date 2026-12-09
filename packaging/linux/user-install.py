#!/usr/bin/python3 -I
"""Install a verified, prebuilt Linux desktop app for the current user. No package manager or network."""
import argparse
import ctypes
from hashlib import sha256
import json
import os
from pathlib import Path, PurePosixPath
import re
import shutil
import subprocess
import sys
import tempfile


HERE = Path(__file__).resolve().parent
STAMP = ".screen-share-user-install.json"
DOCS = {"README.txt", "copyright", "LICENSE-LUCIDE"}
ARCH_RUNTIME = "arch-runtime-cp314"
ARCH_MANIFEST = ARCH_RUNTIME + ".json"
META = {"screen-share.desktop", "screen-share.svg", "install.sh", "user-install.py", "VERSION"} | DOCS


def fail(message):
    raise SystemExit(message)


def digest(path):
    h = sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def app_file(name):
    if name in ("screen-share", "screen-share-signal", ARCH_MANIFEST):
        return True
    if re.fullmatch(r"linux_host/(?!test_)[a-z][a-z0-9_]*\.py", name):
        return True
    parts = PurePosixPath(name).parts
    return (len(parts) >= 3 and parts[0] == ARCH_RUNTIME and "/".join(parts) == name and
            all(re.fullmatch(r"[A-Za-z0-9_][A-Za-z0-9_.+-]*", x) and not x.endswith(".pth") for x in parts))


def parent_dirs(names):
    return {str(d) for n in names for d in PurePosixPath(n).parents} - {"."}


def check_hashes():
    manifest = HERE / "SHA256SUMS"
    if manifest.is_symlink():
        fail("Invalid archive checksum file.")
    names = set()
    for line in manifest.read_text().splitlines():
        m = re.fullmatch(r"([a-f0-9]{64})  (.+)", line)
        if not m:
            fail("Invalid archive checksum line.")
        expected, name = m.groups()
        if name in names or not (name in META or name.startswith("app/") and app_file(name[4:])):
            fail(f"Unexpected archive entry: {name}")
        names.add(name)
        f = HERE / name
        if f.is_symlink() or any(p.is_symlink() for p in f.parents if p != HERE and HERE in p.parents):
            fail(f"Unexpected symlink in payload: {name}")
        if not f.is_file() or digest(f) != expected:
            fail(f"Corrupt or missing file: {name}. Re-download the archive.")
    if not (META | {"app/screen-share", "app/screen-share-signal", "app/linux_host/desktop_bridge.py",
                     "app/linux_host/publisher.py", "app/linux_host/arch_runtime.py"}) <= names:
        fail("Incomplete application payload.")
    root = HERE / "app" / ARCH_RUNTIME
    marker = HERE / "app" / ARCH_MANIFEST
    if os.path.lexists(root) or os.path.lexists(marker):
        prefix = f"app/{ARCH_RUNTIME}/"
        listed = {n for n in names if n.startswith(prefix)}
        if f"app/{ARCH_MANIFEST}" not in names or not listed or root.is_symlink():
            fail("Incomplete Arch runtime. Re-download the archive.")
        found = {p.relative_to(HERE).as_posix() for p in root.rglob("*") if not p.is_dir() or p.is_symlink()}
        if listed != found:
            fail("Unexpected Arch runtime contents. Re-extract the verified archive.")
    return names


def runtime():
    if sys.platform != "linux" or os.uname().machine != "x86_64":
        fail("This build needs x86_64 Linux with glibc.")
    for exe in ("screen-share", "screen-share-signal"):
        r = subprocess.run(["/usr/bin/ldd", str(HERE / "app" / exe)], text=True,
                           capture_output=True, env={**os.environ, "LC_ALL": "C"})
        if r.returncode or "not found" in r.stdout + r.stderr:
            fail(f"Cannot load {exe}:\n{r.stdout}{r.stderr}")
    for lib in ("libvulkan.so.1", "libwayland-client.so.0", "libwayland-cursor.so.0",
                "libfontconfig.so.1", "libxkbcommon.so.0"):
        try:
            ctypes.CDLL(lib)
        except OSError as error:
            fail(f"Missing graphics runtime: {error}. Install your distro's library/driver first.")
    script = """import sys
sys.path.insert(0, sys.argv[1])
from arch_runtime import CapsuleDependencyError, CapsuleError, enable_arch_runtime
try:
    enable_arch_runtime()
except (CapsuleError, CapsuleDependencyError) as error:
    print(str(error), file=sys.stderr)
    raise SystemExit(42)
import capture, desktop_bridge, portal, publisher
from gi.repository import Gst
Gst.init(None)
for element in ('pipewiresrc', 'queue', 'videoconvert', 'videoscale', 'appsink'):
    if not Gst.ElementFactory.find(element): raise RuntimeError('GStreamer plugin missing: ' + element)
"""
    r = subprocess.run(["/usr/bin/python3", "-E", "-s", "-P", "-B", "-c", script,
                        str(HERE / "app/linux_host")], text=True, capture_output=True)
    if r.returncode:
        detail = (r.stderr.strip().splitlines() or ["Dependency check failed."])[-1]
        context = "" if r.returncode == 42 else "Native capture dependencies are missing from /usr/bin/python3 or GStreamer.\n"
        fail(context + detail + "\nSee README.txt. No files installed; no system packages were changed.")



def roots():
    if os.geteuid() == 0:
        fail("Run this installer as your desktop user, without sudo.")
    base = Path(os.environ.get("XDG_DATA_HOME") or Path.home() / ".local/share")
    if not base.is_absolute() or any(ord(c) < 32 for c in str(base)):
        fail("XDG_DATA_HOME must be an absolute path without control characters.")
    return base, base / "screen-share", base / "applications/screen-share.desktop"


def entry(template, target):
    # Two layers of escaping: .desktop string values, then the quoted Exec
    # argument. A path is never evaluated as a shell command or via PATH.
    exe = str(target / "screen-share")
    key = lambda s: s.replace("\\", "\\\\")
    quoted = "".join(("\\" + c) if c in '\\"$`' else c for c in exe.replace("%", "%%"))
    mapping = {"Exec": '"' + key(quoted) + '"', "TryExec": key(exe), "Icon": key(str(target / "screen-share.svg"))}
    return ("\n".join(line.split("=", 1)[0] + "=" + mapping[line.split("=", 1)[0]]
                      if line.split("=", 1)[0] in mapping else line
                      for line in template.splitlines()) + "\nX-ScreenShare-UserInstall=true\n").encode()


def install():
    base, target, menu = roots()
    names = check_hashes()
    runtime()
    if os.path.lexists(target) or os.path.lexists(menu):
        fail("Existing installation or desktop entry left untouched. Remove the old version before installing.")
    base.mkdir(parents=True, exist_ok=True)
    menu.parent.mkdir(exist_ok=True)
    if menu.parent.is_symlink() or any(p.stat().st_uid != os.geteuid() for p in (base, menu.parent)):
        fail("Install location is not your private XDG data/applications directory.")
    rendered = entry((HERE / "screen-share.desktop").read_text(), target)
    # Only publish the menu entry after a complete installation. Neither mkdir nor
    # the hard-link operation overwrites an existing installation or .desktop file.
    target.mkdir(mode=0o700)
    created, directories = [], []
    try:
        app_dirs = parent_dirs(n.removeprefix("app/") for n in names if n.startswith("app/"))
        for dirname in sorted(app_dirs, key=lambda n: (n.count("/"), n)):
            directory = target / dirname
            directory.mkdir(mode=0o700)
            directories.append(directory)
        for name in sorted(names):
            if name.startswith("app/"):
                output = target / name.removeprefix("app/")
            elif name == "user-install.py":
                output = target / "uninstall"
            elif name in DOCS | {"screen-share.svg", "VERSION"}:
                output = target / name
            else:
                continue
            created.append(output)
            shutil.copyfile(HERE / name, output)
            output.chmod(0o755 if output.name in ("screen-share", "screen-share-signal", "uninstall") else 0o644)
        state = {"format": 1, "menu_sha256": sha256(rendered).hexdigest(),
                 "files": {str(p.relative_to(target)): digest(p) for p in created}}
        marker = target / STAMP
        created.append(marker)
        marker.write_text(json.dumps(state, sort_keys=True))
        with tempfile.NamedTemporaryFile(dir=menu.parent) as tmp:
            tmp.write(rendered)
            tmp.flush()
            os.chmod(tmp.name, 0o644)
            os.link(tmp.name, menu)
    except BaseException:
        for p in reversed(created):
            p.unlink(missing_ok=True)
        for directory in reversed(directories):
            directory.rmdir()
        target.rmdir()
        raise
    print(f"Installed Screen Share. Open it from the application menu.\nUninstall: {target / 'uninstall'}")


def uninstall():
    _, target, menu = roots()
    marker = target / STAMP
    if target.is_symlink() or marker.is_symlink() or not marker.is_file():
        fail("No matching user installation; nothing removed.")
    state = json.loads(marker.read_text())
    files = state["files"]
    if (state.get("format") != 1 or not isinstance(files, dict) or
            any(not (app_file(n) or n in DOCS | {"screen-share.svg", "uninstall", "VERSION"}) for n in files)):
        fail("Invalid installation record; nothing removed.")
    changed = []
    remove = []
    owned_dirs = parent_dirs(files) | {"linux_host/__pycache__"}
    known_modules = {Path(n).stem for n in files if n.startswith("linux_host/")}
    for p in target.rglob("*"):
        name = str(p.relative_to(target))
        if p.is_symlink():
            changed.append(name)
        elif p.is_dir() and name in owned_dirs:
            pass
        elif p.is_file() and name == STAMP:
            pass
        elif p.is_file() and name in files and digest(p) == files[name]:
            remove.append(p)
        elif (p.is_file() and p.parent == target / "linux_host/__pycache__" and
              (m := re.fullmatch(r"([a-z][a-z0-9_]*)\.cpython-\d+(?:\.opt-\d+)?\.pyc", p.name))
              and m[1] in known_modules):
            remove.append(p)
        else:
            changed.append(name)
    if menu.parent.is_symlink() or os.path.lexists(menu) and (
            menu.is_symlink() or not menu.is_file() or digest(menu) != state["menu_sha256"]):
        changed.append(str(menu))
    if changed:
        fail("Modified or untracked files left untouched; move them before uninstalling:\n" + "\n".join(changed))
    menu.unlink(missing_ok=True)
    for p in remove:
        p.unlink()
    marker.unlink()
    for dirname in sorted(owned_dirs, key=lambda n: (n.count("/"), n), reverse=True):
        p = target / dirname
        if p.exists():
            p.rmdir()
    target.rmdir()
    print("Removed the user application and its menu entry. Personal settings and unrelated files were preserved.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="check bundle and native runtime without installing")
    parser.add_argument("--uninstall", action="store_true", help="remove only the verified user installation")
    opts = parser.parse_args()
    if Path(__file__).name == "uninstall" or opts.uninstall:
        uninstall()
    elif opts.check:
        check_hashes()
        runtime()
        print("PASS: bundle and installed system libraries/Python/GStreamer. No files installed.")
    else:
        install()
