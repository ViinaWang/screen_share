#!/usr/bin/env bash
# Only a hosted or disposable CI session. The chooser displays actual names
# supplied by XDG Desktop Portal and is driven with ordinary Wayland key events.
set -euo pipefail
die() { printf '%s\n' "$*" >&2; exit 1; }

if [[ ${1:-} != --private-session ]]; then
  [[ $# = 3 && $EUID != 0 ]] || die "usage (nonroot): $0 RELEASE_PROBE TEST_PORTAL EMPTY_EVIDENCE"
  [[ -f /.dockerenv || -f /run/.containerenv ||
     ( ${GITHUB_ACTIONS:-} = true && ${RUNNER_ENVIRONMENT:-} = github-hosted ) ]] ||
       die "This test needs a disposable container or hosted GitHub Actions."
  probe=$(realpath -e -- "$1"); backend=$(realpath -e -- "$2")
  [[ -x $probe && -x $backend ]] || die "Probe and test portal must be built executables."
  [[ $backend =~ ^/tmp/screen-share-install\.[[:alnum:]]+/test-portal/xdg-desktop-portal-wlr$ ]] ||
    die "Use the repository's isolated scripts/build-ci-wlr-portal.sh output."
  mkdir -p -- "$3"
  out=$(realpath -e -- "$3")
  [[ -z $(ls -A -- "$out") ]] || die "Use an empty evidence directory."
  work=$(mktemp -d /tmp/ss-direct-portal.XXXXXXXX)
  cleanup_outer() {
    local rc=$? doc="$work/run/doc" fs i
    trap - EXIT
    # The private Documents portal may leave its FUSE mount until the session
    # bus teardown finishes. Never traverse the mount with rm, and never act
    # on the runner's original XDG_RUNTIME_DIR.
    for i in {1..6}; do
      fs=$(findmnt -rn --mountpoint "$doc" -o FSTYPE) || break
      if [[ $fs = fuse.portal ]] && command -v fusermount3 >/dev/null; then
        timeout 1s fusermount3 -u -- "$doc" 2>/dev/null || true
      fi
      sleep .1
    done
    if findmnt -rn --mountpoint "$doc" >/dev/null; then
      printf 'Private document mount did not detach: %s\n' "$doc" >&2
      ((rc)) || rc=1
    elif ! rm -rf --one-file-system -- "$work"; then
      ((rc)) || rc=1
    fi
    exit "$rc"
  }
  trap cleanup_outer EXIT
  umask 077
  mkdir -p -- "$work"/{home,run,config,cache,data,state}
  script=$(realpath -e -- "$0")
  cd -- "$work/home"
  env -i PATH=/usr/bin:/bin HOME="$work/home" XDG_RUNTIME_DIR="$work/run"     XDG_CONFIG_HOME="$work/config" XDG_CACHE_HOME="$work/cache"     XDG_DATA_HOME="$work/data" XDG_STATE_HOME="$work/state"     XDG_DATA_DIRS=/usr/share XDG_CURRENT_DESKTOP=sway XDG_SESSION_TYPE=wayland     WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman     WLR_LIBINPUT_NO_DEVICES=1 LANG=C.UTF-8 OMP_THREAD_LIMIT=1     timeout --signal=TERM --kill-after=5s 4m dbus-run-session --     bash "$script" --private-session "$probe" "$backend" "$out"
  exit
fi

[[ $# = 4 && $EUID != 0 && $XDG_RUNTIME_DIR =~ ^/tmp/ss-direct-portal\.[[:alnum:]]+/run$ &&
   ${WLR_BACKENDS:-} = headless && -z ${DISPLAY+x}${WAYLAND_DISPLAY+x}${SWAYSOCK+x} &&
   ${DBUS_SESSION_BUS_ADDRESS:-} = unix:* ]] ||
     die "Do not inherit a desktop's session or display."
probe=$2 backend=$3 out=$4
for tool in sway swaymsg swaybg grim wtype fuzzel pipewire wireplumber pw-dump gdbus     dbus-update-activation-environment dbus-monitor tesseract jq; do
  command -v "$tool" >/dev/null || die "Missing CI test dependency: $tool"
done

pids=()
cleanup() {
  rc=$?
  trap - EXIT
  for pid in "${pids[@]}"; do kill "$pid" 2>/dev/null || true; done
  for pid in "${pids[@]}"; do wait "$pid" 2>/dev/null || true; done
  exit "$rc"
}
trap cleanup EXIT
start() {
  log=$1; shift
  "$@" >"$out/$log.log" 2>&1 &
  started=$!
  pids+=("$started")
}
retry() {
  local name=$1; shift
  for i in {1..80}; do
    if "$@"; then return; fi
    sleep .15
  done
  die "Timed out: $name"
}
is_socket() { [[ -S $1 ]]; }
is_file() { [[ -s $1 ]]; }

mkdir -p "$XDG_CONFIG_HOME"/{xdg-desktop-portal,xdg-desktop-portal-wlr}
printf '[preferred]\ndefault=wlr\n' > "$XDG_CONFIG_HOME/xdg-desktop-portal/portals.conf"
cat > "$XDG_RUNTIME_DIR/chooser" <<'PICKER'
#!/bin/sh
printf '%s\n' "$$" >>"$XDG_RUNTIME_DIR/chooser-pids"
exec /usr/bin/fuzzel --dmenu --no-exit-on-keyboard-focus-loss \
  --prompt='Share output: ' --lines=5 --font='DejaVu Sans:size=20'
PICKER
chmod 0700 "$XDG_RUNTIME_DIR/chooser"
cfg="$XDG_CONFIG_HOME/xdg-desktop-portal-wlr/config"
printf '[screencast]\nchooser_type=dmenu\nchooser_cmd=%s/chooser\nmax_fps=15\n' "$XDG_RUNTIME_DIR" > "$cfg"
cat >"$XDG_RUNTIME_DIR/sway.conf" <<'SWAY'
output HEADLESS-1 mode --custom 1280x720@60Hz
output HEADLESS-1 bg "#111111" solid_color
seat seat0 fallback true
xwayland disable
SWAY
start sway sway -d -c "$XDG_RUNTIME_DIR/sway.conf"
sway_pid=$started
find_sockets() {
  shopt -s nullglob
  local ipc=("$XDG_RUNTIME_DIR"/sway-ipc.*."$sway_pid".sock)
  local display=()
  for name in "$XDG_RUNTIME_DIR"/wayland-*; do [[ ! -S $name ]] || display+=("$name"); done
  if [[ ${#ipc[@]} = 1 && ${#display[@]} = 1 ]]; then
    export SWAYSOCK="${ipc[0]}" WAYLAND_DISPLAY="${display[0]##*/}"
    return
  fi
  return 1
}
retry 'a single private Sway/Wayland socket' find_sockets
swaymsg -r -t get_outputs >"$out/outputs.json"
jq -e 'length==1 and .[0].name=="HEADLESS-1" and .[0].active and .[0].rect.width==1280 and .[0].rect.height==720' "$out/outputs.json" >/dev/null
dbus-update-activation-environment WAYLAND_DISPLAY SWAYSOCK XDG_CURRENT_DESKTOP \
  XDG_RUNTIME_DIR XDG_SESSION_TYPE XDG_CONFIG_HOME XDG_DATA_DIRS
start keyboard-seat wtype -s 240000 -k Escape
start pipewire pipewire
retry 'private PipeWire socket' is_socket "$XDG_RUNTIME_DIR/pipewire-0"
start wireplumber wireplumber
start portal-backend "$backend" -l DEBUG --config "$cfg"
backend_pid=$started
bus_pid() {
  gdbus call --session --timeout 2 --dest org.freedesktop.DBus \
    --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.GetConnectionUnixProcessID "$1" |
    grep -q "uint32 $2,"
}
retry 'isolated wlr backend owns its bus name' bus_pid org.freedesktop.impl.portal.desktop.wlr "$backend_pid"
# Ubuntu packages this as an absolute D-Bus executable. Never evaluate arbitrary service text.
front=$(sed -n 's/^Exec=//p' /usr/share/dbus-1/services/org.freedesktop.portal.Desktop.service)
[[ $front = /usr/libexec/xdg-desktop-portal && -x $front ]] || die "Unexpected portal frontend executable: $front"
start portal-front "$front"
front_pid=$started
retry 'real portal frontend owns the private bus name' bus_pid org.freedesktop.portal.Desktop "$front_pid"
ready() {
  gdbus call --session --timeout 2 --dest org.freedesktop.portal.Desktop \
    --object-path /org/freedesktop/portal/desktop --method org.freedesktop.DBus.Properties.Get \
    org.freedesktop.portal.ScreenCast AvailableSourceTypes | grep -q 'uint32 1'
}
retry 'portal advertises monitor capture' ready
start dbus stdbuf -oL dbus-monitor --session \
  "type='method_call',interface='org.freedesktop.portal.ScreenCast'" \
  "type='method_call',interface='org.freedesktop.portal.Session'" \
  "type='method_call',interface='org.freedesktop.portal.Request'" \
  "type='signal',interface='org.freedesktop.portal.Request',member='Response'" \
  "type='signal',interface='org.freedesktop.portal.Session',member='Closed'"
retry 'private D-Bus monitor subscribed' is_file "$out/dbus.log"

is_backend_descendant() {
  local pid=$1 parent step
  # The real wlr backend invokes /bin/sh -c <chooser>; Fuzzel need not
  # be a direct child. Follow only this observed PID's bounded ancestry.
  for step in {1..8}; do
    parent=$(awk '$1 == "PPid:" { print $2 }' "/proc/$pid/status" 2>/dev/null) || return 1
    [[ $parent =~ ^[0-9]+$ && $parent -gt 1 && $parent != "$pid" ]] || return 1
    if [[ $parent = "$backend_pid" ]]; then
      [[ $(readlink -f -- "/proc/$parent/exe") = "$backend" ]]
      return
    fi
    pid=$parent
  done
  return 1
}

chooser_ocr_matches() {
  # Require both rows, in order. Tesseract may also see the input caret after
  # the prompt. Never accept the label elsewhere or an unrecognised choice.
  awk '
    { gsub(/^[[:space:]]+|[[:space:]]+$/, ""); if ($0 == "") next; }
    ++row == 1 && /^Share[[:space:]]+output:[[:space:]]*[|]?$/ { prompt = 1; }
    row == 2 && /^HEADLESS[[:space:]]*-[[:space:]]*1$/ { target = 1; }
    END { exit !(row == 2 && prompt && target); }
  ' "$1"
}

picker() {
  local index=$1 before=$2
  candidate() {
    pick=$(sed -n "${index}p" "$XDG_RUNTIME_DIR/chooser-pids" 2>/dev/null) || return 1
    [[ $pick =~ ^[0-9]+$ ]] || return 1
    [[ $(readlink -f -- "/proc/$pick/exe") = /usr/bin/fuzzel ]] || return 1
    is_backend_descendant "$pick"
  }
  retry "real portal chooser $index" candidate
  visible() {
    # The sole 1280x720 test output and 20pt centered chooser are fixed above.
    # Keep the complete real screenshot as evidence; OCR only the two chooser
    # rows. Sparse full-screen OCR can return nothing even when they are visible.
    kill -0 "$pick" 2>/dev/null &&
      grim -o HEADLESS-1 "$out/picker-$index.png" &&
      grim -g '235,262 265x75' -s 2 "$out/picker-$index-choice.png" &&
      tesseract "$out/picker-$index-choice.png" "$out/picker-$index" -l eng --psm 6 --dpi 180 \
        2>"$out/picker-$index-ocr.log" &&
      chooser_ocr_matches "$out/picker-$index.txt"
  }
  retry "real output name drawn in chooser $index" visible
  # This pinned wlr backend shows the chooser during SelectSources, not Start.
  [[ $(grep -c 'member=Start$' "$out/dbus.log" || true) = "$before" &&
     $(grep -c 'member=OpenPipeWireRemote' "$out/dbus.log" || true) = "$before" ]] ||
    die "Start or media FD before this explicit portal approval."
}

dialog_key() {
  kill -0 "$pick" 2>/dev/null || die 'Portal chooser is no longer visible.'
  start "key-$1-$pick" wtype -k "$1" -s 1800
}
probe_start() {
  start "$1" "$probe" "$1" "$out"
  capture_pid=$started
}
probe_finish() {
  local mode=$1
  # Termination only counts when the actual adapter proved the expected reason.
  # If it already rejected the expected result, report that instead of timing out.
  probe_finished() {
    is_file "$out/$mode.ended" && return
    if ! kill -0 "$capture_pid" 2>/dev/null; then
      cat "$out/$mode.log" >&2
      die "Adapter exited before reporting $mode."
    fi
    return 1
  }
  retry "adapter reported $mode exit" probe_finished
  wait "$capture_pid"
}
graph_has_capture() {
  dump=$(timeout 2s pw-dump) || return 1
  grep -q '"node.name": "screen-share-portal-capture"' <<<"$dump"
}
graph_released() {
  dump=$(timeout 2s pw-dump) || return 1
  ! grep -q '"node.name": "screen-share-portal-capture"' <<<"$dump"
}
no_picker() { ! kill -0 "$pick" 2>/dev/null; }
paint() { swaymsg -r output HEADLESS-1 bg "$1" solid_color | jq -e '.[0].success' >/dev/null; }

probe_start picker-cancel
picker 1 0
dialog_key Escape
probe_finish picker-cancel
[[ $(grep -Ec 'member=(Start|OpenPipeWireRemote)$' "$out/dbus.log" || true) = 0 ]] ||
  die 'Cancellation unexpectedly proceeded to Start or media.'

probe_start stop-picker
picker 2 0
request_closes=$(grep -c 'interface=org.freedesktop.portal.Request; member=Close' "$out/dbus.log" || true)
session_closes=$(grep -c 'interface=org.freedesktop.portal.Session; member=Close' "$out/dbus.log" || true)
kill -INT "$capture_pid"
probe_finish stop-picker
[[ $(grep -c 'interface=org.freedesktop.portal.Request; member=Close' "$out/dbus.log" || true) -eq $((request_closes+1)) &&
   $(grep -c 'interface=org.freedesktop.portal.Session; member=Close' "$out/dbus.log" || true) -eq $((session_closes+1)) ]] ||
  die 'Local Stop must close the pending request and its portal session.'
[[ $(grep -Ec 'member=(Start|OpenPipeWireRemote)$' "$out/dbus.log" || true) = 0 ]] ||
  die 'Stopping the picker unexpectedly proceeded to Start or media.'
for _ in {1..20}; do
  no_picker && break
  sleep .1
done
if ! no_picker; then
  # xdpw 0.7.1 is synchronously waiting for its external chooser child.
  # The stopped app no longer holds a grant, but cannot dismiss that old UI.
  # Record the limit and press real Escape to free the fixture for the next test.
  printf '%s\n' 'Stopped client and closed its request/session before approval. Legacy wlr picker remained visible; dismissed with Escape for test cleanup.' |
    tee "$out/stop-picker-ui-note.txt"
  dialog_key Escape
fi
retry 'stopped or explicitly dismissed legacy picker closed' no_picker

for pair in 'stop 3' 'portal-gone 4'; do
  read -r mode index <<<"$pair"
  paint '#111111'
  probe_start "$mode"
  picker "$index" "$((index-3))"
  dialog_key Return
  retry 'selected dark capture frame' is_file "$out/$mode.dark"
  retry 'direct PipeWire graph node exists' graph_has_capture
  [[ $(grep -c 'member=OpenPipeWireRemote' "$out/dbus.log" || true) = "$((index-2))" ]] ||
    die 'Expected exactly one new restricted portal FD.'
  paint '#eeeeee'
  retry 'visibly changed captured color' is_file "$out/$mode.light"
  if [[ $mode = portal-gone ]]; then
    kill -TERM "$front_pid"
  fi
  probe_finish "$mode"
  retry 'direct PipeWire graph node released' graph_released
done
[[ $(grep -c 'interface=org.freedesktop.portal.Session; member=Close' "$out/dbus.log" || true) -ge 2 ]] ||
  die 'Expected explicit portal session cleanup.'
printf '%s\n' 'PASS: genuine chooser deny/stop and approved changing Wayland frames through restricted PipeWire; stop/portal loss released capture.'
