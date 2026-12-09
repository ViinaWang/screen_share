"""Activate the verified, private Arch CPython 3.14 dependency capsule."""
import hashlib
from importlib import metadata
import json
import os
from pathlib import Path, PurePosixPath
import re
import stat
import sys
import sysconfig


CAPSULE = "arch-runtime-cp314"
MANIFEST = CAPSULE + ".json"
MODULES = frozenset(("aiortc", "aioice", "pylibsrtp", "google_crc32c"))
ABI = "cp314-x86_64"
_active = False


class CapsuleError(RuntimeError):
    """Damaged or unsafe application-owned files."""


class CapsuleDependencyError(RuntimeError):
    """An unsupported system interpreter or system dependency."""


def allowed_member(name):
    parts = PurePosixPath(name).parts
    if (len(parts) < 2 or "/".join(parts) != name or
            not all(re.fullmatch(r"[A-Za-z0-9_][A-Za-z0-9_.+-]*", x) and not x.endswith(".pth") for x in parts)):
        return False
    top = parts[0]
    return (top in MODULES or top == "google_crc32c.libs" or
            any(re.fullmatch(re.escape(m) + r"-[0-9]+(?:\.[0-9]+)+\.dist-info", top) for m in MODULES))


def _owned(path, kind):
    st = path.lstat()
    if (stat.S_IFMT(st.st_mode) != kind or st.st_uid != os.geteuid() or
            st.st_mode & (stat.S_IWGRP | stat.S_IWOTH) or (kind == stat.S_IFREG and st.st_nlink != 1)):
        raise ValueError("unexpected file type, ownership or permissions")


def verify_arch_runtime(app):
    """Return a validated absolute import path, or None for the ordinary packages."""
    root, marker = app / CAPSULE, app / MANIFEST
    if not (os.path.lexists(root) or os.path.lexists(marker)):
        return None
    try:
        _owned(app, stat.S_IFDIR)
        _owned(marker, stat.S_IFREG)
        _owned(root, stat.S_IFDIR)
        def unique(pairs):
            fields = {}
            for key, value in pairs:
                if key in fields:
                    raise ValueError("duplicate manifest field")
                fields[key] = value
            return fields
        manifest = json.loads(marker.read_text(), object_pairs_hook=unique)
        if not isinstance(manifest, dict) or set(manifest) != {"abi", "files"} or manifest["abi"] != ABI:
            raise ValueError("invalid runtime manifest")
        files = manifest["files"]
        if (not isinstance(files, dict) or
                not all(allowed_member(n) and isinstance(d, str) and re.fullmatch(r"[a-f0-9]{64}", d)
                        for n, d in files.items()) or
                not all(f"{name}/__init__.py" in files for name in MODULES)):
            raise ValueError("unexpected runtime inventory")
        directories = {str(d) for f in files for d in PurePosixPath(f).parents} - {"."}
        seen = set()
        pending = [root]
        while pending:
            for path in pending.pop().iterdir():
                name = path.relative_to(root).as_posix()
                if name in directories:
                    _owned(path, stat.S_IFDIR)
                    pending.append(path)
                else:
                    _owned(path, stat.S_IFREG)
                    with path.open("rb") as src:
                        if name not in files or hashlib.file_digest(src, "sha256").hexdigest() != files[name]:
                            raise ValueError("runtime bytes do not match the manifest")
                    seen.add(name)
        if seen != files.keys():
            raise ValueError("missing runtime files")
    except (OSError, ValueError) as error:
        raise CapsuleError("The private Arch runtime is missing, modified or unsafe. Re-extract or reinstall the matching archive.") from error
    return root


def enable_arch_runtime():
    """Use only the application capsule; never consult a CWD or Python environment variable."""
    global _active
    if _active:
        return
    root = verify_arch_runtime(Path(__file__).resolve().parent.parent)
    if root is None:
        return
    if (sys.implementation.name != "cpython" or sys.version_info[:2] != (3, 14) or
            os.uname().machine != "x86_64" or sysconfig.get_config_var("Py_GIL_DISABLED")):
        raise CapsuleDependencyError("The Arch archive requires standard x86_64 CPython 3.14. Use a matching Screen Share build; do not downgrade system Python.")
    if not (sys.flags.ignore_environment and sys.flags.no_user_site):
        raise CapsuleDependencyError("Launch the installed desktop app or use system Python with -E -s; the Arch runtime does not use user-site packages.")
    if not (sys.flags.safe_path or
            sys.path and Path(sys.path[0]).resolve() == root.parent / "linux_host"):
        raise CapsuleDependencyError("Launch the installed desktop app; the Arch runtime will not load through an implicit working directory.")
    try:
        av_version = metadata.version("av")
        av_major = int(av_version.split(".")[0])
    except (metadata.PackageNotFoundError, ValueError):
        raise CapsuleDependencyError("Install the supported system PyAV package (python-av on Arch).") from None
    if not 14 <= av_major < 20:
        raise CapsuleDependencyError(f"The Arch archive requires system PyAV 14–19 (found {av_version}). Use a matching Screen Share build.")
    # This validated directory has exactly four permitted import namespaces.
    # Everything else, including av, gi and native plugins, remains system-owned.
    sys.dont_write_bytecode = True
    sys.path.insert(0, str(root))
    _active = True
