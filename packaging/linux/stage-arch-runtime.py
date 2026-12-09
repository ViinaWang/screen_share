"""Build the optional offline CPython 3.14 capsule from pinned upstream wheels."""
import argparse
from hashlib import sha256
import io
import json
from pathlib import Path, PurePosixPath
import re
import stat
import sys
from urllib.parse import urlsplit
from urllib.request import urlopen
import zipfile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1] / "linux_host"))
from arch_runtime import ABI, CAPSULE, MANIFEST, MODULES, allowed_member, verify_arch_runtime


HOST = "files.pythonhosted.org"
MAX_WHEEL = 8 * 1024 * 1024
MAX_UNPACKED = 24 * 1024 * 1024


def wheel_bytes(item, cache):
    filename, digest, url = item["filename"], item["sha256"], item["url"]
    if (not re.fullmatch(r"[A-Za-z0-9_.-]+\.whl", filename) or not re.fullmatch(r"[a-f0-9]{64}", digest)
            or urlsplit(url).scheme != "https" or urlsplit(url).netloc != HOST
            or not urlsplit(url).path.endswith("/" + filename)):
        raise ValueError("Invalid pinned wheel source")
    if cache is None:
        with urlopen(url, timeout=35) as response:
            final = urlsplit(response.geturl())
            if final.scheme != "https" or final.netloc != HOST:
                raise ValueError("Wheel download redirected away from the pinned host")
            data = response.read(MAX_WHEEL + 1)
    else:
        with (cache / filename).open("rb") as source:
            data = source.read(MAX_WHEEL + 1)
    if len(data) > MAX_WHEEL or sha256(data).hexdigest() != digest:
        raise ValueError(f"Wheel SHA256 or size mismatch: {filename}")
    return data


def stage(app, cache=None):
    pins = json.loads((HERE / "arch-python-wheels.json").read_text())
    if len(pins) != len(MODULES) or {p["name"].replace("-", "_") for p in pins} != MODULES:
        raise ValueError("Wrong locked runtime package set")
    target = app / CAPSULE
    target.mkdir(mode=0o755)
    found = {}
    size = 0
    for item in pins:
        with zipfile.ZipFile(io.BytesIO(wheel_bytes(item, cache))) as wheel:
            module = item["name"].replace("-", "_")
            tops = {module, f"{module}-{item['version']}.dist-info"}
            if module == "google_crc32c":
                tops.add("google_crc32c.libs")
            for member in wheel.infolist():
                name = member.filename
                # Upstream wheels contain explicit directory entries and ordinary files.
                kind = stat.S_IFMT(member.external_attr >> 16)
                if member.is_dir() and kind in (0, stat.S_IFDIR):
                    continue  # derive directories only from accepted regular files
                if (kind not in (0, stat.S_IFREG) or not allowed_member(name) or name in found
                        or PurePosixPath(name).parts[0] not in tops):
                    raise ValueError(f"Unexpected wheel entry: {item['filename']}:{name}")
                size += member.file_size
                if size > MAX_UNPACKED:
                    raise ValueError("Archived runtime is unexpectedly large")
                contents = wheel.read(member)
                dest = target / name
                dest.parent.mkdir(parents=True, exist_ok=True)
                with dest.open("xb") as sink:
                    sink.write(contents)
                dest.chmod(0o644)
                found[name] = sha256(contents).hexdigest()
    with (app / MANIFEST).open("x") as handle:
        json.dump({"abi": ABI, "files": found}, handle, sort_keys=True, separators=(",", ":"))
        handle.write("\n")
    verify_arch_runtime(app)
    print(f"PASS: staged {len(found)} pinned wheel files, {size} bytes, isolated from system Python.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", type=Path)
    parser.add_argument("--wheel-cache", type=Path, help="offline build cache; hashes are still checked")
    args = parser.parse_args()
    stage(args.app, args.wheel_cache)
