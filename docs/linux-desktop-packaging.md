# Native Linux desktop distribution (release candidate)

**Ubuntu/Debian amd64:** use the matching distro build. In the directory
containing the downloaded file, `sudo apt install ./screen-share_*_amd64.deb`
resolves the declared dependencies. Open **Screen Share** in the application
menu, not a terminal. Remove with `sudo apt purge screen-share`. The package
does not remove personal settings, install a service, grant portal permissions
or add a certificate. A working graphics driver, PipeWire and your desktop's
own ScreenCast backend must already be configured. The output of
`dpkg-deb -f FILE.deb Depends` gives the actual ELF ABI floor; do not assume an
Ubuntu 24.04 build will run on Debian 12 or another older system.

**CachyOS/Arch and other glibc x86_64 desktops:** **do not install the .deb**.
Use `screen-share_*_linux-x86_64-user.tar.gz`. Verify the release checksum,
extract it and run `./install.sh --check` inside `screen-share-user/`. If it
passes, run `./install.sh` once, **without sudo**. Open **Screen Share** from
the application menu. Remove it with `./install.sh --uninstall` or the
installed `~/.local/share/screen-share/uninstall` (under `$XDG_DATA_HOME` if
set). No PATH edit, network download, AUR helper, system pip or OS permission
change is required by the installer. It refuses conflicting entries and
preserves unrelated or edited files. Remove an existing user install first
when updating. The archive's README lists the required Python, multimedia
and graphics libraries. Missing system components are a failed preflight,
not an invitation to run the GUI as root.

Both distributions contain the **same** native Rust GPUI desktop binary with
its built-in browser Viewer, the same Rust standalone signaling binary for
advanced CLI use, and the Python portal/media bridge next to them. Sharing
still needs an actual portal grant and explicit admission at the desktop. A
generic Sway CI pass is not a physical CachyOS/Hyprland, GNOME or KDE test.

## Build the two artifacts

Use a native Ubuntu 24.04 amd64 or Debian target build environment. Alongside
the project's Rust and frontend build dependencies, install `binutils dpkg-dev
desktop-file-utils python3` (Python 3.11+ for the builder). Example:

```sh
pnpm -C frontend install --frozen-lockfile
pnpm -C frontend build
cargo build --locked --release -p ss-app -p ss-signal --features ss-signal/bundle-viewer
bash scripts/package-linux-desktop.sh target/release release
bash scripts/package-linux-desktop-user.sh release/*.deb release
(cd release && sha256sum *.deb *_linux-x86_64-user.tar.gz > SHA256SUMS)
```

Use a fresh output directory per version. `SCREEN_SHARE_DEB_VERSION` overrides
the default workspace version plus RC commit timestamp and revision.
`SOURCE_DATE_EPOCH` controls archive timestamps. The builder strips only a
staging copy and uses `dpkg-shlibdeps` on the actual executables. It rejects
an unrelated ELF/CLI in place of the GUI, a missing bridge, a placeholder
Viewer and binaries without the exact built HTML/JS/CSS embedded. Both Rust
executables are independently checked. Nothing is installed while packaging.

## Verify, including installation through the user's entry point

```sh
python3 -B -m unittest discover -s packaging/linux -p 'test_*.py' -v
bash scripts/verify-linux-desktop-package.sh --contents release/*.deb
mkdir -p evidence  # use a fresh, empty directory
docker run --rm --shm-size=512m \
  -v "$PWD/scripts:/qa/scripts:ro" \
  -v "$PWD/tests/linux-desktop:/qa/tests/linux-desktop:ro" \
  -v "$PWD/packaging/linux:/qa/packaging/linux:ro" \
  -v "$PWD/release:/pkg:ro" -v "$PWD/evidence:/evidence" \
  ubuntu:24.04 bash -c 'bash /qa/scripts/verify-linux-desktop-package.sh --disposable /pkg/*.deb /evidence'
```

Only the harness and final artifacts are mounted: no `target/`, `frontend/dist`,
host graphical session, GPU/input devices or credentials. Do not run the
destructive install/purge check on a real workstation. It verifies the
allowlisted root-owned package inventory, tests runtime dependencies *before*
installing the compositor test tools, then opens the installed application
menu entry as a different, unprivileged user. See the smoke suite for what it
actually observes. It purges the .deb, compares the user archive's installed
binaries/modules/icon against it, exercises that menu entry under a path with
a space and removes the user installation without deleting an unrelated entry.
Only a passing run of the actual packages counts as clean-install acceptance.
