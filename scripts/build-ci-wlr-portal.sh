#!/usr/bin/env bash
# Build a test-only portal outside the package. Never install a service/backend.
set -euo pipefail
[[ $# == 1 && "$1" =~ ^/tmp/screen-share-install\.[[:alnum:]]+/test-portal$ ]] || {
  echo 'Run only from the disposable desktop package verifier.' >&2; exit 2;
}
dest=$1
script_dir=$(cd -- "$(dirname -- "$0")" && pwd)
install -d -m 0755 -- "$dest"
tmp=$(mktemp -d "$dest/.source.XXXXXXXX")
trap 'rm -rf -- "$tmp"' EXIT
version=0.7.1
source_url="https://codeload.github.com/emersion/xdg-desktop-portal-wlr/tar.gz/refs/tags/v$version"
sha=4bddc236aa9d1a2b33e7f0bef09a8712ded51e8bc335a2b6c8cd1d088863e676
curl --proto '=https' --fail --silent --show-error --location --retry 2 --max-time 60 "$source_url" -o "$tmp/upstream.tar.gz"
printf '%s  %s\n' "$sha" "$tmp/upstream.tar.gz" | sha256sum --check --strict
tar --extract --gzip --file "$tmp/upstream.tar.gz" --directory "$tmp" --no-same-owner
src="$tmp/xdg-desktop-portal-wlr-$version"
patch --directory "$src" -p1 --batch --forward --fuzz=0 < "$script_dir/xdg-desktop-portal-wlr-0.7.1-shm.patch"
meson setup "$tmp/build" "$src" --wrap-mode=nodownload -Dbuildtype=release \
  -Dman-pages=disabled -Dsystemd=disabled -Dsd-bus-provider=libsystemd
meson compile -C "$tmp/build"
install -m 0755 "$tmp/build/xdg-desktop-portal-wlr" "$dest/xdg-desktop-portal-wlr"
