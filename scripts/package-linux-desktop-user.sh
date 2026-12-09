#!/usr/bin/env bash
# Derive the no-sudo distribution from *the audited .deb payload*, never
# from loose scripts or a second build of the app.
set -euo pipefail
umask 022
variant=standard
if [[ ${1:-} == --arch-cp314 ]]; then variant=arch-cp314; shift; fi
[[ $# == 2 ]] || { echo "Usage: $0 [--arch-cp314] AUDITED_PACKAGE.deb OUTPUT_DIRECTORY" >&2; exit 2; }
root=$(cd -- "$(dirname -- "$0")/.." && pwd)
deb=$(realpath -e -- "$1"); mkdir -p -- "$2"; out=$(realpath -e -- "$2")
meta="$root/packaging/linux"
python3 -B "$meta/check.py" deb "$deb"
tmp=$(mktemp -d); trap 'rm -rf -- "$tmp"' EXIT
dpkg-deb -x "$deb" "$tmp/deb"
app="$tmp/deb/usr/lib/screen-share"
python3 -B "$meta/check.py" binaries "$root" "$app"
stage="$tmp/screen-share-user"; mkdir "$stage"
cp -a "$app" "$stage/app"
install -m 0644 "$tmp/deb/usr/share/applications/screen-share.desktop" "$stage/screen-share.desktop"
install -m 0644 "$tmp/deb/usr/share/icons/hicolor/scalable/apps/screen-share.svg" "$stage/screen-share.svg"
install -m 0644 "$tmp/deb"/usr/share/doc/screen-share/{copyright,LICENSE-LUCIDE} "$stage"
if [[ $variant == arch-cp314 ]]; then
  wheel_cache=()
  if [[ -n ${SCREEN_SHARE_ARCH_WHEEL_DIR:-} ]]; then wheel_cache=(--wheel-cache "$SCREEN_SHARE_ARCH_WHEEL_DIR"); fi
  python3 -E -s -P -B "$meta/stage-arch-runtime.py" "$stage/app" "${wheel_cache[@]}"
  install -m 0644 "$meta/user-readme-arch.txt" "$stage/README.txt"
else
  install -m 0644 "$meta/user-readme.txt" "$stage/README.txt"
fi
install -m 0644 "$meta/user-install.py" "$stage/user-install.py"
cat > "$stage/install.sh" <<'EOF'
#!/bin/sh
set -eu
exec /usr/bin/python3 -E -s -P -B "$(dirname -- "$0")/user-install.py" "$@"
EOF
chmod 0755 "$stage/install.sh"
ver=$(dpkg-deb -f "$deb" Version)
[[ $ver =~ ^[0-9][a-zA-Z0-9.+~-]*$ ]] || exit 2
printf '%s\n' "$ver" > "$stage/VERSION"
(cd "$stage" && find . -type f ! -name SHA256SUMS -printf '%P\0' | LC_ALL=C sort -z | xargs -0 sha256sum > SHA256SUMS)
name="screen-share_${ver}_linux-x86_64-user.tar.gz"
if [[ $variant == arch-cp314 ]]; then name="screen-share_${ver}_linux-x86_64-user-arch-cp314.tar.gz"; fi
epoch=${SOURCE_DATE_EPOCH:-$(git -C "$root" log -1 --format=%ct)}
tar --sort=name --mtime="@$epoch" --owner=0 --group=0 --numeric-owner -C "$tmp" -czf "$tmp/$name" screen-share-user
install -m 0644 "$tmp/$name" "$out/.$name.$$"; mv -f -- "$out/.$name.$$" "$out/$name"
printf 'Built %s\n' "$out/$name"
