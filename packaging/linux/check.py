"""Fail closed on incomplete native binaries or unexpected Debian package contents."""
import argparse
from html.parser import HTMLParser
import mmap
from pathlib import Path, PurePosixPath
import re
import struct
import subprocess
import tarfile


HERE = Path(__file__).resolve().parent
APP = "usr/lib/screen-share"
GUI = f"{APP}/screen-share"
SIGNAL = f"{APP}/screen-share-signal"
LINK = "usr/bin/screen-share"


def require(ok, message):
    if not ok:
        raise SystemExit(message)


def payload():
    names = (HERE / "host-modules.list").read_text().splitlines()
    require(names and len(names) == len(set(names)) and
            all(re.fullmatch(r"(?!test_)[a-z][a-z0-9_]*\.py", n) for n in names),
            "Invalid native host allowlist")
    return {
        GUI: 0o755, SIGNAL: 0o755, LINK: "../lib/screen-share/screen-share",
        "usr/share/applications/screen-share.desktop": 0o644,
        "usr/share/icons/hicolor/scalable/apps/screen-share.svg": 0o644,
        "usr/share/doc/screen-share/README.Debian": 0o644,
        "usr/share/doc/screen-share/copyright": 0o644,
        "usr/share/doc/screen-share/LICENSE-LUCIDE": 0o644,
        **{f"{APP}/linux_host/{name}": 0o644 for name in names},
    }


class EntryAssets(HTMLParser):
    def __init__(self):
        super().__init__()
        self.files = []

    def handle_starttag(self, tag, attrs):
        attr = dict(attrs)
        if tag == "script" and attr.get("type") == "module":
            self.add(attr.get("src", ""), "js")
        if tag == "link" and attr.get("rel") in ("stylesheet", "modulepreload"):
            self.add(attr.get("href", ""), "css" if attr["rel"] == "stylesheet" else "js")

    def add(self, url, extension):
        match = re.fullmatch(r"(?:\./|/)?(assets/[A-Za-z0-9_.-]+\." + extension + r")", url)
        require(match is not None, f"Unexpected built asset URL: {url!r}")
        self.files.append(match[1])


def binaries(root, bindir):
    dist = root / "frontend/dist"
    entries = [dist / f"{name}.html" for name in ("index", "host", "clock")]
    require(all(f.is_file() and not f.is_symlink() for f in entries),
            "Build the complete matching frontend/dist before compiling the Rust binaries")
    index = entries[0].read_text(encoding="utf-8")
    require('id="device-dialog"' in index, "Missing production Viewer (placeholder index)")
    refs = EntryAssets()
    refs.feed(index)
    require(all(any(n.endswith("." + ext) for n in refs.files) for ext in ("js", "css")),
            "Production Viewer must reference a built module and stylesheet")
    # Test every shipping JS/CSS asset, including code loaded only after a click.
    assets = sorted((dist / "assets").glob("*.js")) + sorted((dist / "assets").glob("*.css"))
    require(all((dist / ref) in assets for ref in refs.files), "An entry asset is missing")
    for binary in ("screen-share", "screen-share-signal"):
        path = bindir / binary
        require(path.is_file() and not path.is_symlink(), f"Missing compiled Rust binary: {path}")
        with path.open("rb") as fp:
            header = fp.read(64)
            require(len(header) == 64 and header[:6] == b"\x7fELF\x02\x01" and
                    struct.unpack_from("<H", header, 16)[0] in (2, 3) and
                    struct.unpack_from("<H", header, 18)[0] == 62,
                    f"{path} is not a native x86-64 Linux ELF executable")
            require(b"INTERP" in subprocess.check_output(["readelf", "-lW", str(path)]),
                    f"{path} is missing the ELF program interpreter")
            with mmap.mmap(fp.fileno(), 0, access=mmap.ACCESS_READ) as image:
                if binary == "screen-share":
                    asset = (root / "crates/ss-app/assets/icons/sun.svg").read_bytes()
                    require(asset and image.find(asset) >= 0,
                            "GUI does not contain the shared desktop AppAssets; refusing a CLI substitute")
                for f in entries + assets:
                    require(f.is_file() and not f.is_symlink(), f"Invalid Viewer asset {f}")
                    data = f.read_bytes()
                    require(data and image.find(data) >= 0,
                            f"{binary} does not embed the exact built {f.relative_to(dist)}; "
                            "build frontend first, then rebuild with embedded assets")
    print(f"PASS: amd64 GUI + signal contain all {len(entries) + len(assets)} built HTML/JS/CSS assets")


def archive(deb, switch, files):
    dirs = {str(d) for file in files for d in PurePosixPath(file).parents}
    seen = set()
    with subprocess.Popen(["dpkg-deb", switch, str(deb)], stdout=subprocess.PIPE) as child:
        with tarfile.open(fileobj=child.stdout, mode="r|") as stream:
            for item in stream:
                name = str(PurePosixPath(item.name))
                require(name not in seen and not name.startswith("/") and
                        ".." not in PurePosixPath(name).parts, f"Unsafe/duplicate archive path: {name}")
                seen.add(name)
                require(item.uid == item.gid == 0, f"Unexpected non-root ownership: {name}")
                if item.isdir():
                    require(name in dirs and item.mode == 0o755, f"Unexpected directory: {name}")
                    continue
                require(name in files, f"Unexpected archive member (not installed): {name}")
                spec = files[name]
                if isinstance(spec, str):
                    require(item.issym() and item.linkname == spec, f"Wrong desktop link: {name}")
                else:
                    require(item.isfile() and item.mode == spec and item.size > 0,
                            f"Wrong type/mode or empty file: {name}")
                    if name in (GUI, SIGNAL):
                        elf = stream.extractfile(item).read(20)
                        require(len(elf) == 20 and elf[:6] == b"\x7fELF\x02\x01" and
                                struct.unpack_from("<H", elf, 18)[0] == 62, f"Not an amd64 ELF: {name}")
        # Drain the producer even if tar's end-of-archive occurred before EOF.
        while child.stdout.read(64 * 1024):
            pass
        require(child.wait() == 0, "dpkg-deb failed to read archive")
    require(set(files) <= seen, f"Missing archive members: {sorted(set(files) - seen)}")


def audit(deb):
    require(subprocess.check_output(["dpkg-deb", "-f", str(deb), "Package"]).strip() == b"screen-share" and
            subprocess.check_output(["dpkg-deb", "-f", str(deb), "Architecture"]).strip() == b"amd64",
            "Wrong package name or architecture")
    files = payload()
    archive(deb, "--ctrl-tarfile", {"control": 0o644, "md5sums": 0o644})
    archive(deb, "--fsys-tarfile", files)
    print(f"PASS: exactly {len(files)} allowed payload files/links and no maintainer scripts")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="mode", required=True)
    p = sub.add_parser("binaries")
    p.add_argument("root", type=Path)
    p.add_argument("bindir", type=Path)
    p = sub.add_parser("deb")
    p.add_argument("archive", type=Path)
    args = parser.parse_args()
    if args.mode == "deb":
        audit(args.archive)
    else:
        binaries(args.root, args.bindir)
