#!/usr/bin/env bash
# Assemble the native desktop package on the Debian/Ubuntu target ABI. Does not
# install anything, require root, read user settings, or download dependencies.
set -euo pipefail
umask 022
export LC_ALL=C
if [[ $# != 2 ]]; then
  echo "Usage: $0 DIRECTORY_WITH_BOTH_RUST_BINARIES OUTPUT_DIRECTORY" >&2; exit 2
fi
repo=$(cd -- "$(dirname -- "$0")/.." && pwd)
bin=$(realpath -e -- "$1")
mkdir -p -- "$2"; out=$(realpath -e -- "$2")
meta="$repo/packaging/linux"
[[ $(dpkg --print-architecture) = amd64 ]] || { echo "Use a native Debian/Ubuntu amd64 builder." >&2; exit 2; }
export SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-$(git -C "$repo" log -1 --format=%ct)}"
base=$(python3 -c 'import sys,tomllib; print(tomllib.load(open(sys.argv[1],"rb"))["workspace"]["package"]["version"])' "$repo/Cargo.toml")
version="${SCREEN_SHARE_DEB_VERSION:-$base~rc.$SOURCE_DATE_EPOCH+g$(git -C "$repo" rev-parse --short=10 HEAD)}"
[[ $version =~ ^[0-9][a-zA-Z0-9.+~-]*$ ]] && dpkg --validate-version "$version" || { echo 'Invalid package version.' >&2; exit 2; }
tmp=$(mktemp -d); trap 'rm -rf -- "$tmp"' EXIT
pkg="$tmp/debian/screen-share"; app="$pkg/usr/lib/screen-share"; doc="$pkg/usr/share/doc/screen-share"
mkdir -p "$tmp/debian" "$pkg/DEBIAN" "$app/linux_host" "$pkg/usr/bin" "$doc"
install -m 0644 "$meta/debian.control" "$tmp/debian/control"
cat > "$tmp/debian/changelog" <<EOF
screen-share ($version) unstable; urgency=medium

  * Native desktop release candidate.

 -- $(sed -n 's/^Maintainer: //p' "$tmp/debian/control")  $(date -Ru -d "@$SOURCE_DATE_EPOCH")
EOF
for name in screen-share screen-share-signal; do
  [[ -f "$bin/$name" && ! -L "$bin/$name" ]] || { echo "Missing compiled $name" >&2; exit 1; }
  install -m 0755 "$bin/$name" "$app/$name"
  strip --strip-unneeded "$app/$name"
done
python3 -B "$meta/check.py" binaries "$repo" "$app"
ln -s ../lib/screen-share/screen-share "$pkg/usr/bin/screen-share"
# An explicit allowlist: no tests, caches, local launch settings or secrets.
while IFS= read -r file; do
  [[ $file =~ ^[a-z][a-z0-9_]*\.py$ && $file != test_* && -f "$repo/linux_host/$file" && ! -L "$repo/linux_host/$file" ]] || {
    echo "Invalid or missing allowed host module: $file" >&2; exit 1;
  }
  install -m 0644 "$repo/linux_host/$file" "$app/linux_host/$file"
done < "$meta/host-modules.list"
desktop-file-validate "$meta/screen-share.desktop"
install -Dm0644 "$meta/screen-share.desktop" "$pkg/usr/share/applications/screen-share.desktop"
install -Dm0644 "$repo/crates/ss-app/assets/icon/app.svg" "$pkg/usr/share/icons/hicolor/scalable/apps/screen-share.svg"
install -m 0644 "$meta/README.Debian" "$meta/copyright" "$repo/crates/ss-app/assets/icons/LICENSE-LUCIDE" "$doc/"
(
  cd "$tmp"
  dpkg-shlibdeps -e"$app/screen-share" -e"$app/screen-share-signal"
  dpkg-gencontrol -pscreen-share -P"$pkg"
)
(cd "$pkg" && find usr -type f -print0 | sort -z | xargs -0 md5sum > DEBIAN/md5sums)
deb="screen-share_${version}_amd64.deb"
dpkg-deb --root-owner-group -Zxz -z3 --build "$pkg" "$tmp/$deb"
python3 -B "$meta/check.py" deb "$tmp/$deb"
# Never expose a partially written file under its final artifact name.
install -m 0644 "$tmp/$deb" "$out/.$deb.$$"
mv -f -- "$out/.$deb.$$" "$out/$deb"
printf 'Built %s\n' "$out/$deb"
