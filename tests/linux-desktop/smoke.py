"""Installed-package graphical acceptance. All input and captured pixels belong to private Sway."""
import csv
import io
import json
import os
import re
import shutil
import signal
import shlex
import configparser
import subprocess as sp
import sys
import threading
import time
import urllib.request
from pathlib import Path

from gi.repository import Gio
from PIL import Image, ImageChops, ImageFilter, ImageOps
from pointer import keep_pointer


PORT = 7800
SIZE = (1440, 960)
# The outer private D-Bus session has an eight-minute hard timeout. Keep the last active
# virtual device (and therefore a usable keymap on the seat) until explicit test teardown.
SEAT_HOLD_MS = "600000"


def wait(label, fn, seconds=18):
    deadline = time.monotonic() + seconds
    while True:
        value = fn()
        if value:
            return value
        if time.monotonic() >= deadline:
            raise RuntimeError(f"Timed out: {label}")
        time.sleep(.12)


def run(*cmd, **kw):
    return sp.run(cmd, check=True, timeout=kw.pop("timeout", 12), capture_output=True, **kw).stdout


def pid_alive(pid):
    try:
        return Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].strip().split()[0] != "Z"
    except (FileNotFoundError, ProcessLookupError):
        return False


def children(pid):
    kids = set()
    for thread in Path(f"/proc/{pid}/task").glob("*/children"):
        try:
            kids.update(map(int, thread.read_text().split()))
        except (FileNotFoundError, ProcessLookupError):
            pass
    return kids.union(*(children(k) for k in kids))


def listeners():
    found = []
    for table in (Path("/proc/net/tcp"), Path("/proc/net/tcp6")):
        if table.exists():
            for line in table.read_text().splitlines()[1:]:
                fields = line.split()
                addr, port = fields[1].split(":")
                if fields[3] == "0A" and int(port, 16) == PORT:
                    found.append(addr)
    return found


def words(img, *, local=False, psm=11):
    """Read real pixels. Scale small GPUI labels; map Tesseract boxes back to seat coordinates."""
    grey = ImageOps.grayscale(img)
    if local:
        # A light primary button can sit on a nearly black pane. Estimate the local fill:
        # both dark-on-light and light-on-dark letters then become ink on a white page.
        fill = grey.filter(ImageFilter.MedianFilter(5))
        grey = ImageChops.difference(grey, fill).point(lambda d: 255 - min(255, max(0, d-5)*5))
    else:
        if grey.resize((1, 1)).getpixel((0, 0)) < 128:
            grey = ImageOps.invert(grey)
        grey = ImageOps.autocontrast(grey, cutoff=0)
    grey = grey.resize((grey.width * 2, grey.height * 2), Image.Resampling.LANCZOS)
    buf = io.BytesIO()
    grey.save(buf, format="PNG")
    tsv = run("tesseract", "stdin", "stdout", "-l", "eng", "--psm", str(psm), "tsv",
              input=buf.getvalue(), timeout=25).decode("utf-8", errors="replace")
    found = []
    for r in csv.DictReader(tsv.splitlines(), delimiter="\t", quoting=csv.QUOTE_NONE):
        if r.get("level") != "5" or not r.get("text"):
            continue
        text = re.sub(r"[^a-z0-9]", "", r["text"].lower())
        if text:
            x, y, w, h = (int(r[k]) / 2 for k in ("left", "top", "width", "height"))
            found.append((text, x, y, x + w, y + h))
    return found


def matching_text(rows, phrase):
    tokens = phrase.lower().split()
    for pos in range(len(rows) - len(tokens) + 1):
        group = rows[pos:pos + len(tokens)]
        if [w[0] for w in group] != tokens:
            continue
        x0, y0 = min(w[1] for w in group), min(w[2] for w in group)
        x1, y1 = max(w[3] for w in group), max(w[4] for w in group)
        if y1-y0 <= max(w[4]-w[2] for w in group)*1.9:
            yield x0, y0, x1, y1


def center(box):
    x, y, r, b = box
    return (x+r)/2, (y+b)/2


def label(rows, phrase, region=None):
    for box in matching_text(rows, phrase):
        cx, cy = center(box)
        # Do not click a copy of this phrase in an explanatory paragraph on another line.
        if not region or region[0] <= cx < region[2] and region[1] <= cy < region[3]:
            return round(cx), round(cy)
    return None


def rendered_label(img, phrase, region=None, *, footer=False):
    """Return the OCR box in compositor coordinates. Never click an assumed button center."""
    x, y, right, bottom = map(int, region or (0, 0, img.width, img.height))
    crop = img.crop((x, y, right, bottom))
    attempts = []
    # The fixed private 1440x960 fixture has one action in its bottom-left source footer.
    # Read that control as a single line, not sparse text in the whole mixed-polarity pane.
    # Other panels, e.g. the Admit button, can also mix light and dark surfaces.
    for local, psm in ((False, 7 if footer else 11), (True, 11)):
        rows = words(crop, local=local, psm=psm)
        tokens = [w[0] for w in rows]
        attempts.append(" ".join(tokens))
        if footer and tokens != phrase.lower().split():
            continue  # "Apply settings to start" or longer explanatory text isn't this action
        point = label(rows, phrase)
        if point is not None:
            return (point[0]+x, point[1]+y), attempts
    return None, attempts


def viewer_pane(img):
    x, y = round(img.width*.28), round(img.height*.145)
    return x, y, img.crop((x, y, img.width, round(img.height*.82)))


def same_viewer_row(peer, field):
    return field[0] > peer[2] and abs(center(field)[1]-center(peer)[1]) <= max(4, (peer[3]-peer[1])*.55)


def viewer_states(rows, viewer_id, status):
    if not re.fullmatch(r"v[0-9]+", viewer_id):
        raise ValueError("Test requires a real viewer ID")
    return [(peer, state)
            for peer in matching_text(rows, f"viewer id {viewer_id}")
            for state in matching_text(rows, status)
            if same_viewer_row(peer, state)]


def rendered_viewer_waiting(img, viewer_id):
    # Observe actual readmission state. No control is clicked, so a pointer
    # covering an unrelated button label must not block this assertion.
    _, _, pane = viewer_pane(img)
    rows = words(pane)
    return len(viewer_states(rows, viewer_id, "waiting for admission")) == 1, " ".join(w[0] for w in rows)


def rendered_viewer_action(img, viewer_id, action):
    """Find the visible decision on this peer's row in the private fixture."""
    if action not in ("admit", "remove"):
        raise ValueError("Test requires a known action")
    x, y, pane = viewer_pane(img)
    rows = words(pane)
    attempts = [" ".join(w[0] for w in rows)]
    status = "waiting for admission" if action == "admit" else "admitted"
    peer_rows = [(state, remove)
                 for peer, state in viewer_states(rows, viewer_id, status)
                 for remove in matching_text(rows, "remove")
                 if remove[0] > state[2] and same_viewer_row(peer, remove)]
    if len(peer_rows) != 1:
        return None, attempts
    state, remove = peer_rows[0]
    if action == "remove":
        cx, cy = center(remove)
        return (round(x+cx), round(y+cy)), attempts

    # The primary button has the opposite polarity to the surrounding pane.
    # Find its actual fill, then require one exact OCR word inside it.
    cy = center(remove)[1]
    half_height = max(12, round((remove[3]-remove[1])*1.5))
    bx, by = round(state[2])+2, round(cy)-half_height
    br = round(remove[0])-2
    if br-bx < 26:
        return None, attempts
    band = pane.crop((bx, by, br, round(cy)+half_height))
    grey = ImageOps.grayscale(band)
    if ImageOps.grayscale(pane).resize((1, 1)).getpixel((0, 0)) >= 128:
        grey = ImageOps.invert(grey)
    fill = grey.point(lambda p: 255 if p >= 180 else 0)
    bounds = fill.getbbox()
    if not bounds:
        return None, attempts
    left, top, right, bottom = bounds
    w, h = right-left, bottom-top
    if w < 26 or h < 14 or not 1.4 <= w/h <= 4:
        return None, attempts
    if fill.crop(bounds).histogram()[255] < w*h*.6:
        return None, attempts
    # Exclude the rounded corners without clipping the printed Admit label.
    inset = 2
    button = band.crop((left+inset, top+inset, right-inset, bottom-inset))
    for psm in (8, 7, 13):
        ink = words(button, psm=psm)
        tokens = [r[0] for r in ink]
        attempts.append(f"primary button psm {psm}: " + " ".join(tokens))
        if tokens == ["admit"]:
            cx, cy = center(ink[0][1:])
            return (round(x+bx+left+inset+cx), round(y+by+top+inset+cy)), attempts
    return None, attempts


def source_footer(width, height):
    # This matches the visible source panel footer of the full-size test toplevel. The
    # caller still requires the exact text *and* its OCR glyph bounds, not a magic click.
    return 0, round(height*.90), round(width*.28), height


def filtered_menu_result(rows):
    """Require BOTH the search text and a separate application row, not the typed query twice."""
    prompt = label(rows, "applications screen share")
    if prompt is None:
        return None
    # Fuzzel draws results below the search box, even if the same string appears in both.
    return label([w for w in rows if w[2] > prompt[1]], "screen share")


def portal_choice_row(rows, source):
    """Require a real name underneath the chooser's prompt, not text anywhere on the host."""
    prompt = label(rows, "share output")
    if not prompt:
        return None
    options = [r for r in rows if prompt[1] < r[2] < prompt[1]+120
               and abs((r[1]+r[3])/2-prompt[0]) < 360]
    parts = re.findall(r"[a-z0-9]+", source.lower())
    # The hyphen in HEADLESS-1 can be included in one OCR word or separate two.
    return label(options, "".join(parts)) or label(options, " ".join(parts))


def install_private_chooser(runtime, config):
    # xdpw's official dmenu contract: it writes REAL output names to stdin and validates the
    # ONE line returned by the interactive chooser. Never echo a name, substitute the list, or
    # autoaccept a sole option. The helper only notes its PID on a separate file, then execs.
    chooser = runtime / "test-picker"
    chooser.write_text('#!/bin/sh\nprintf "%s\\n" "$$" >>"$XDG_RUNTIME_DIR/picker-pids"\n'
                       "exec /usr/bin/fuzzel --dmenu --no-exit-on-keyboard-focus-loss "
                       "--prompt='Share output: ' --lines=5 --font='DejaVu Sans:size=15'\n")
    chooser.chmod(0o700)
    config.write_text(f"[screencast]\nchooser_type=dmenu\nchooser_cmd={chooser}\nmax_fps=15\n")


def fuzzel_recorded_launch():
    # The session owns a fresh XDG_CACHE_HOME. Fuzzel 1.9.2 increments its popularity
    # cache only after actually executing a matched item. This is diagnostic, not a pass.
    path = Path(os.environ["XDG_CACHE_HOME"]) / "fuzzel"
    if not path.is_file():
        return False
    return any(re.fullmatch(r"Screen Share\|[1-9][0-9]*", line)
               for line in path.read_text(errors="replace").splitlines())


class Smoke:
    def __init__(self, out, desktop, app, portal):
        self.test_portal = portal.resolve(strict=True)
        self.out = out
        self.desktop, self.app = desktop, app
        self.runtime = Path(os.environ["XDG_RUNTIME_DIR"])
        self.procs = []
        self.monitor_members = []
        self.listener_observed = threading.Event()
        self.stop_watch = threading.Event()
        self.app_pid = None
        self.portal_backend_pid = None
        self.output_name = None
        self.owned_helpers = set()
        self.pointer = None
        self.markers = self.runtime / "picker-pids"

    def log(self, s):
        with (self.out / "steps.log").open("a") as fp:
            print(s, file=fp)
        print(s, flush=True)

    def start(self, name, args, *, extra_env=None, stdin=sp.DEVNULL):
        with (self.out / f"{name}.log").open("ab") as log:
            p = sp.Popen(args, stdout=log, stderr=log, stdin=stdin,
                         env={**os.environ, **(extra_env or {})})
        self.procs.append(p)
        return p

    def swipe(self, *args):
        return json.loads(run("swaymsg", "-r", *args))

    def tree(self):
        def walk(n):
            if (n.get("name") == "Screen Share" and n.get("app_id") == "screen-share"
                    and n.get("shell") == "xdg_shell"):
                return n
            for c in n.get("nodes", []) + n.get("floating_nodes", []):
                result = walk(c)
                if result:
                    return result
        return walk(self.swipe("-t", "get_tree"))

    def shot(self, name):
        path = self.out / (name + ".png")
        run("grim", "-o", "HEADLESS-1", str(path))
        return path

    def see(self, name, phrase, region=None, seconds=26, *, footer=False):
        def probe():
            file = self.shot(name)
            with Image.open(file) as im:
                point, attempts = rendered_label(im, phrase, source_footer(*im.size) if footer else region,
                                                 footer=footer)
            (self.out / f"{name}.txt").write_text("\n".join(attempts) + "\n")
            return point
        return wait("visible '" + phrase + "'", probe, seconds)

    def see_viewer_action(self, name, viewer_id, action):
        def probe():
            with Image.open(self.shot(name)) as im:
                point, attempts = rendered_viewer_action(im, viewer_id, action)
            (self.out / f"{name}.txt").write_text("\n".join(attempts) + "\n")
            return point
        return wait(f"visible {action} for viewer {viewer_id}", probe, 26)

    def see_viewer_waiting(self, name, viewer_id):
        def probe():
            with Image.open(self.shot(name)) as im:
                waiting, evidence = rendered_viewer_waiting(im, viewer_id)
            (self.out / f"{name}.txt").write_text(evidence + "\n")
            return waiting
        wait(f"viewer {viewer_id} visibly waiting for admission", probe, 26)

    def hover(self, xy):
        # This is a fresh private seat on a single synthetic output, never an external host.
        x, y = xy
        reply = self.swipe(f"seat seat0 cursor set {x} {y}")
        assert reply[0]["success"]
        run("wlrctl", "pointer", "move", "1", "0")  # dispatch enter at the warped position

    def click(self, xy):
        self.hover(xy)
        run("wlrctl", "pointer", "click")
        time.sleep(.18)

    def setup(self):
        if (os.geteuid() == 0 or "DISPLAY" in os.environ or "WAYLAND_DISPLAY" in os.environ
                or "SWAYSOCK" in os.environ or os.environ.get("WLR_BACKENDS") != "headless"
                or not str(self.runtime).startswith("/tmp/screen-share-qa.")):
            raise RuntimeError("Use smoke-linux-desktop.sh in a disposable, unprivileged installation")
        for command in ("sway", "swaymsg", "grim", "wlrctl", "wtype", "fuzzel", "wl-paste",
                        "dbus-monitor", "dbus-update-activation-environment", "pipewire", "wireplumber",
                        "pw-dump", "gdbus", "tesseract"):
            if not shutil.which(command):
                raise RuntimeError(f"Missing test dependency: {command}")
        assert self.app.is_file() and os.access(self.app, os.X_OK)
        entry = Gio.DesktopAppInfo.new("screen-share.desktop")
        assert entry and Path(entry.get_filename()).samefile(self.desktop) and entry.should_show()
        assert entry.get_name() == "Screen Share" and not entry.get_boolean("Terminal")
        assert not listeners(), "Port 7800 is already occupied in the test environment"

        # This config is private to the disposable test session, not a system/user portal override.
        config = Path(os.environ["XDG_CONFIG_HOME"])
        for sub in ("xdg-desktop-portal", "xdg-desktop-portal-wlr"):
            (config / sub).mkdir()
        (config / "xdg-desktop-portal/portals.conf").write_text("[preferred]\ndefault=wlr\n")
        wlr_config = config / "xdg-desktop-portal-wlr/config"
        install_private_chooser(self.runtime, wlr_config)
        conf = self.runtime / "sway.conf"
        conf.write_text(f"output HEADLESS-1 mode --custom {SIZE[0]}x{SIZE[1]}@60Hz\n"
                        "default_border none\ndefault_floating_border none\nseat seat0 fallback true\n"
                        "xwayland disable\nfocus_follows_mouse no\nbindsym Mod1+F4 kill\n")
        sway = self.start("sway", ["sway", "-d", "-c", str(conf)])
        s = wait("private sway IPC", lambda: next(self.runtime.glob(f"sway-ipc.*.{sway.pid}.sock"), None))
        os.environ["SWAYSOCK"] = str(s)
        d = wait("private Wayland socket", lambda: next((p for p in self.runtime.glob("wayland-*")
                                                         if p.is_socket()), None))
        os.environ["WAYLAND_DISPLAY"] = d.name
        outputs = self.swipe("-t", "get_outputs")
        assert len(outputs) == 1 and outputs[0]["name"] == "HEADLESS-1" and outputs[0]["active"]
        assert (outputs[0]["rect"]["width"], outputs[0]["rect"]["height"]) == SIZE
        self.output_name = outputs[0]["name"]
        self.pointer = keep_pointer(d)
        (self.out / "headless-output.json").write_text(json.dumps(outputs, indent=2))
        run("dbus-update-activation-environment", "WAYLAND_DISPLAY", "SWAYSOCK", "XDG_CURRENT_DESKTOP",
            "XDG_RUNTIME_DIR", "XDG_SESSION_TYPE", "XDG_CONFIG_HOME", "XDG_DATA_DIRS")
        self.start("keyboard", ["wtype", "-s", SEAT_HOLD_MS, "-k", "Escape"])
        self.start("pipewire", ["pipewire"])
        wait("private PipeWire socket", lambda: (self.runtime / "pipewire-0").is_socket())
        self.start("wireplumber", ["wireplumber"])
        backend_name = "org.freedesktop.impl.portal.desktop.wlr"
        backend = self.start("xdg-desktop-portal-wlr",
                             [str(self.test_portal), "-l", "DEBUG", "--config", str(wlr_config)])

        def owns_backend():
            reply = sp.run(["gdbus", "call", "--session", "--timeout", "2",
                            "--dest", "org.freedesktop.DBus",
                            "--object-path", "/org/freedesktop/DBus",
                            "--method", "org.freedesktop.DBus.GetConnectionUnixProcessID",
                            backend_name], capture_output=True, timeout=5)
            match = re.search(rb"uint32 (\d+)", reply.stdout)
            return reply.returncode == 0 and match and int(match[1]) == backend.pid

        # Do not let D-Bus activate the packaged/default backend before ours owns the name.
        wait("test portal owns its private bus name", owns_backend, 18)
        self.portal_backend_pid = backend.pid
        assert Path(f"/proc/{backend.pid}/exe").resolve() == self.test_portal
        unit = configparser.ConfigParser(interpolation=None)
        unit.read("/usr/share/dbus-1/services/org.freedesktop.portal.Desktop.service")
        self.start("xdg-desktop-portal", shlex.split(unit["D-BUS Service"]["Exec"]))
        def portal_ready():
            p = sp.run(["gdbus", "call", "--session", "--timeout", "2", "--dest",
                        "org.freedesktop.portal.Desktop", "--object-path", "/org/freedesktop/portal/desktop",
                        "--method", "org.freedesktop.DBus.Properties.Get",
                        "org.freedesktop.portal.ScreenCast", "AvailableSourceTypes"], capture_output=True, timeout=5)
            m = re.search(rb"uint32 (\d+)", p.stdout)
            return p.returncode == 0 and m and int(m[1]) & 1
        wait("real ScreenCast monitor support", portal_ready, 25)
        assert owns_backend(), "private portal backend changed during startup"
        self.begin_observation()

    def begin_observation(self):
        ready = threading.Event()
        rules = [f"type='method_call',interface='org.freedesktop.portal.{i}'" for i in
                 ("ScreenCast", "RemoteDesktop", "Session")]
        monitor = sp.Popen(["stdbuf", "-oL", "dbus-monitor", "--session", *rules], stdout=sp.PIPE,
                           stderr=sp.DEVNULL, text=True)
        self.procs.append(monitor)
        def trace():
            with (self.out / "portal-methods.log").open("w", buffering=1) as log:
                for line in monitor.stdout:
                    if "org.freedesktop.DBus; member=NameAcquired" in line:
                        ready.set()
                    m = re.search(r"interface=org\.freedesktop\.portal\.(\w+); member=(\w+)", line)
                    if line.startswith("method call ") and m:
                        pair = ".".join(m.groups())
                        self.monitor_members.append(pair)
                        print(pair, file=log)  # no D-Bus payloads, tokens, or opaque session handles
        threading.Thread(target=trace, daemon=True).start()
        assert ready.wait(5), "D-Bus observer did not start"
        def poll():
            while not self.stop_watch.is_set():
                if listeners():
                    self.listener_observed.set()
                self.stop_watch.wait(.04)
        threading.Thread(target=poll, daemon=True).start()

    def pick(self, i):
        def pid():
            if not self.markers.exists():
                return None
            entries = self.markers.read_text().splitlines()
            if len(entries) < i:
                return None
            p = int(entries[i-1])
            if not pid_alive(p):
                raise RuntimeError(f"Portal chooser #{i} exited before a decision; see the portal logs")
            try:
                exe = Path(f"/proc/{p}/exe")
                argv = Path(f"/proc/{p}/cmdline").read_bytes().split(b"\x00")
                if (exe.samefile("/usr/bin/fuzzel") and b"--dmenu" in argv
                        and p in children(self.portal_backend_pid)):
                    return p
            except (FileNotFoundError, ProcessLookupError):
                return None
        picker = wait(f"interactive xdpw-owned output chooser #{i}", pid, 28)
        def offered():
            if not pid_alive(picker):
                raise RuntimeError("Portal chooser exited without a user decision")
            frame = self.shot(f"picker-{i}")
            with Image.open(frame) as im:
                for local in (False, True):
                    rows = words(im, local=local)
                    (self.out / f"picker-{i}.txt").write_text(" ".join(r[0] for r in rows)+"\n")
                    if portal_choice_row(rows, self.output_name):
                        return True
        wait(f"visible portal-supplied {self.output_name} in chooser #{i}", offered)
        assert self.monitor_members.count("ScreenCast.OpenPipeWireRemote") == (1 if i == 3 else 0)
        self.log(f"PASS: portal PID {self.portal_backend_pid} owns interactive chooser {picker}; "
                 f"{self.output_name} is visible, no new capture grant before this decision.")
        return picker

    def decide_picker(self, i, picker, key):
        if key not in ("Escape", "Return") or not pid_alive(picker):
            raise RuntimeError("The portal chooser must still be open for a user decision")
        # A real key press/release to the focused picker; its stdout, not this test, supplies
        # the choice to the backend. Do not drop the active keyboard/keymap out of a live seat.
        self.start(f"picker-{i}-key", ["wtype", "-k", key, "-s", SEAT_HOLD_MS])
        wait(f"portal chooser #{i} closed after {key}", lambda: not pid_alive(picker))

    def presses_start(self, name):
        self.click(self.see(name, "start sharing", footer=True))

    def helpers(self):
        expected = os.fsencode(self.app.parent / "linux_host/desktop_bridge.py")
        found = set()
        for pid in children(self.app_pid):
            try:
                if expected in Path(f"/proc/{pid}/cmdline").read_bytes().split(b"\x00"):
                    found.add(pid)
            except (FileNotFoundError, ProcessLookupError):
                pass
        self.owned_helpers.update(found)
        return found

    def video_nodes(self):
        # Other nodes such as the dummy clock driver survive; only track this private test's video sources.
        return {str(obj["info"]["props"].get("object.serial", obj["id"]))
                for obj in json.loads(run("pw-dump"))
                if obj.get("type") == "PipeWire:Interface:Node"
                and obj.get("info", {}).get("props", {}).get("media.class", "").startswith("Video/Source")}

    def reopened_share(self, baseline):
        """Observe the authenticated second share, not a button we won't click."""
        if self.monitor_members.count("ScreenCast.OpenPipeWireRemote") != 2 or listeners() != ["0100007F"]:
            return None
        window = self.tree()
        if not window or window.get("pid") != self.app_pid:
            return None
        workers = self.helpers()
        nodes = self.video_nodes() - baseline
        if not workers or not nodes:
            return None
        try:
            with urllib.request.urlopen(f"http://127.0.0.1:{PORT}/api/info", timeout=2) as response:
                info = json.load(response)
        except (OSError, ValueError):
            return None
        if info.get("publisherConnected") is not True or info.get("share", {}).get("state") != "live":
            return None
        return window["id"], workers, nodes

    def no_share(self, workers, nodes=None, closed_before=None):
        wait("listener closed + all prior capture workers exited",
             lambda: not listeners() and not any(pid_alive(p) for p in workers), 15)
        if nodes:
            wait("private PipeWire source removed", lambda: not (nodes & self.video_nodes()))
        elif closed_before is not None:
            wait("portal session closed", lambda: self.monitor_members.count("Session.Close") > closed_before)

    def confirm_filtered_menu(self, launcher):
        # Keep one input device and one keymap from search through confirmation. Replacing
        # wtype between those stages can make Sway clear/refocus its active keyboard; Noble
        # Fuzzel normally exits successfully on that leave *without executing the entry*.
        # wtype 0.4 processes "-" in order: an empty, open stdin pauses after typing and
        # EOF continues to Return. No sleeps guess whether the menu has finished filtering.
        keys = self.start("menu-input", ["wtype", "-d", "45", "Screen Share", "-", "-k", "Return",
                                         "-s", SEAT_HOLD_MS], stdin=sp.PIPE)
        def selected():
            if launcher.poll() is not None or keys.poll() is not None:
                raise RuntimeError("The menu or its single keyboard exited before confirmation")
            image = self.shot("01-menu-selection")
            with Image.open(image) as im:
                rows = words(im)
            (self.out / "01-menu-selection.txt").write_text(" ".join(row[0] for row in rows) + "\n")
            return filtered_menu_result(rows)
        wait("visible filtered application row beneath the query", selected, 26)
        keys.stdin.close()  # the SAME keyboard now sends Return with the original search focus

    def exercise(self):
        # Fuzzel's normal mode enumerates installed desktop entries. Do not pass Exec, the binary,
        # a desktop file path or dmenu items. Fuzzel 1.9.2 sends the selected program's stdio to
        # /dev/null. Its official launch prefix lets us observe which *menu-supplied* command really
        # executed, its own stderr, and its exit status; it cannot replace or fix a broken entry.
        # Avoid quoting fragile checkout/evidence paths in Fuzzel's launch-prefix parser.
        observe = self.runtime / "observe-selected.py"
        observe.symlink_to(Path(__file__).with_name("observe_launch.py").resolve())
        launcher = self.start("menu", ["fuzzel", "--prompt=Applications: ", "--lines=5",
                                  "--font=DejaVu Sans:size=15", "--no-exit-on-keyboard-focus-loss",
                                  f"--launch-prefix=/usr/bin/python3 -B {observe}"],
                              extra_env={"SS_MENU_EVIDENCE": str(self.out), "SS_MENU_EXPECT_ELF": str(self.app),
                                         "RUST_BACKTRACE": "1"})
        self.see("00-app-menu", "applications")
        self.confirm_filtered_menu(launcher)
        marker = self.out / "02-menu-exec.json"
        def mapped():
            if marker.exists():
                launch = json.loads(marker.read_text())
                if "pid" in launch:
                    self.app_pid = launch["pid"]
                if launch["stage"] not in ("selected", "executed"):
                    raise RuntimeError(f"Menu launch {launch}; see 02-gpui-stderr.log")
            if launcher.poll() not in (None, 0):
                raise RuntimeError(f"Fuzzel exited {launcher.returncode}; see menu.log and 02-menu-exec.json")
            if self.app_pid:
                node = self.tree()
                if node and node["pid"] == self.app_pid:
                    return node
            return None
        try:
            window = wait("menu-selected package ELF mapped its native Screen Share toplevel", mapped, 40)
            status = launcher.wait(timeout=6)
            (self.out / "02-menu-status.json").write_text(json.dumps(
                {"pid": launcher.pid, "status": status, "entry": self.desktop.name}))
            assert status == 0, f"Fuzzel exited with status {status}"
        except Exception:
            (self.out / "02-launch-failure.json").write_text(json.dumps(
                {"fuzzel_pid": launcher.pid, "fuzzel_status": launcher.poll(),
                 "fuzzel_recorded_launch": fuzzel_recorded_launch(),
                 "selected_command_observed": marker.exists(),
                 "tree": self.swipe("-t", "get_tree")}, indent=2))
            self.shot("02-launch-failure")
            console = self.out / "02-gpui-stderr.log"
            if console.exists():
                print(console.read_text(errors="replace")[-4000:], file=sys.stderr, flush=True)
            raise
        assert Path(f"/proc/{self.app_pid}/exe").samefile(self.app), "Wrong application executable"
        (self.out / "02-toplevel.json").write_text(json.dumps(
            {k: window[k] for k in ("name", "app_id", "shell", "pid", "rect")}, indent=2))
        self.see("02-idle", "not sharing")
        self.see("02-sources", "choose a screen", (0, 0, SIZE[0]*.36, SIZE[1]/2))
        # Changing source tabs alone must not launch the picker or capture/serve.
        self.click(self.see("02-windows-tab", "windows", (0, 0, SIZE[0]*.36, SIZE[1]/2)))
        self.see("02-window-source", "choose a window")
        self.click(self.see("02-screens-tab", "screens", (0, 0, SIZE[0]*.36, SIZE[1]/2)))
        self.see("02-screen-source", "choose a screen", (0, 0, SIZE[0]*.36, SIZE[1]/2))
        assert not self.listener_observed.is_set() and not self.markers.exists()
        assert not self.helpers() and "ScreenCast.CreateSession" not in self.monitor_members
        self.stop_watch.set()
        self.log("PASS: graphical application menu → installed package ELF → native xdg_shell window; idle and source selection opened neither listener nor capture.")

        # wlroots on the CI image advertises only monitor capture. A window choice must not
        # silently widen to a whole-screen grant. Retry on Screens through the same UI.
        self.click(self.see("02-window-only-tab", "windows", (0, 0, SIZE[0]*.36, SIZE[1]/2)))
        self.presses_start("02-start-window")
        self.see("02-denied-window", "does not advertise window sharing")
        self.no_share(set())
        assert not self.markers.exists() and "ScreenCast.CreateSession" not in self.monitor_members
        self.click(self.see("02-use-screens", "screens", (0, 0, SIZE[0]*.36, SIZE[1]/2)))
        self.log("PASS: unavailable window mode failed closed without falling back to a monitor.")

        baseline = self.video_nodes()
        self.presses_start("03-start")
        picker = self.pick(1)
        self.shot("03-real-picker")
        if listeners():
            with urllib.request.urlopen("http://127.0.0.1:7800/api/info", timeout=4) as response:
                assert json.load(response)["share"]["state"] == "offline"
        workers = self.helpers()
        assert workers
        self.decide_picker(1, picker, "Escape")
        self.no_share(workers)
        self.see("04-denied-idle", "not sharing")
        self.see("04-denied-error", "declined")
        assert "ScreenCast.OpenPipeWireRemote" not in self.monitor_members
        self.log("PASS: OS picker declined; visible error, no PipeWire grant, child/listener removed.")

        self.presses_start("05-retry")
        picker = self.pick(2)
        self.decide_picker(2, picker, "Return")
        self.see("06-live", "stop sharing", footer=True)
        self.click(self.see("06-link", "copy", (SIZE[0]*.3, 0, SIZE[0], SIZE[1]/2)))
        uri = run("wl-paste", "--no-newline", timeout=5).decode()
        assert uri == "http://127.0.0.1:7800/", "Clipboard did not contain actual loopback viewer URL"
        assert listeners() == ["0100007F"], "Expected exactly one IPv4 loopback listener"
        assert "ScreenCast.Start" in self.monitor_members and "ScreenCast.OpenPipeWireRemote" in self.monitor_members
        with urllib.request.urlopen(uri, timeout=5) as reply:
            assert reply.status == 200 and b'id="device-dialog"' in reply.read(), "Packaged Viewer missing"
        self.log("PASS: real picker grant → native publisher → URL copied via Wayland clipboard → packaged Viewer HTML.")
        receiver = self.start("receiver", [sys.executable, "-B", str(Path(__file__).with_name("receiver.py")),
                                           str(self.out)])
        def wait_receiver(name, filename, seconds=26, *, refresh=()):
            path = self.out / filename
            phase = 0
            tick = 0
            deadline = time.monotonic()+seconds
            def probe():
                nonlocal phase, tick
                if receiver.poll() is not None:
                    log = (self.out / "receiver.log").read_text(errors="replace")
                    raise RuntimeError(f"Viewer exited before {name}: {log[-2000:]}")
                if path.exists():
                    return path
                if refresh and tick <= time.monotonic() < deadline:
                    self.hover(refresh[phase % len(refresh)])
                    phase += 1
                    tick = time.monotonic()+.4
            return wait(name, probe, seconds)

        def visible_hover_targets(theme):
            # wlroots captures on damage; aiortc needs subsequent RTP timestamps to
            # release frames. Passive hover redraws two *visible* GPUI controls without
            # opening a link or pressing Stop. An idle desktop isn't a stalled peer.
            return (self.see(f"07-{theme}-hover-qr", "qr", (SIZE[0]*.75, SIZE[1]*.12, SIZE[0], SIZE[1]*.29)),
                    self.see(f"07-{theme}-hover-stop", "stop sharing", footer=True))

        def check_theme_frame(path, theme):
            with Image.open(path) as im:
                assert label(words(im), "viewer link"), "Remote frame did not contain the desktop app"
                bar = (im.width*.85, 0, im.width, im.height/30)
                assert rendered_label(im, theme, bar)[0], f"Decoded frame did not show the {theme} theme"

        viewer_id = wait_receiver("viewer welcomed", "viewer-waiting").read_text().strip()
        self.see_viewer_action("07-pending-viewer", viewer_id, "admit")
        time.sleep(3)  # keep the viewer waiting while the peer is actively requesting an offer
        # Re-read the same pending row before clicking, never a position from an old image.
        admit = self.see_viewer_action("07-pending-viewer", viewer_id, "admit")
        assert receiver.poll() is None and not (self.out / "viewer-offered").exists()
        assert not (self.out / "received-frame.png").exists()
        self.click(admit)
        dark = wait_receiver("decoded video after clicking Admit", "received-frame.png", 40,
                             refresh=visible_hover_targets("dark"))
        check_theme_frame(dark, "dark")
        self.log("PASS: waiting viewer got no offer; admitted via desktop UI; decoded WebRTC video contained the GPUI Viewer link label.")

        # A real, visible compositor change. A poster, cached frame, or repeating black
        # video cannot satisfy both captures. No receiver command injects video or input.
        titlebar = (SIZE[0]*.85, 0, SIZE[0], 32)
        self.click(self.see("07-dark-theme", "dark", titlebar))
        self.see("07-light-theme", "light", titlebar)
        info_file = wait_receiver("decoded changed desktop after switching themes", "receiver.json", 28,
                                  refresh=visible_hover_targets("light"))
        before, after = json.loads(info_file.read_text())["frames"]
        assert (before["width"], before["height"]) == (after["width"], after["height"])
        assert after["pts"] > before["pts"] and after["luma"] - before["luma"] > 100
        check_theme_frame(self.out / "received-light-frame.png", "light")
        self.log("PASS: switching the real GPUI theme changed the decoded compositor image at a later video timestamp.")

        # Keep the displayed theme. Cosmetic restoration isn't part of revoking a viewer.
        remove = self.see_viewer_action("07-admitted-viewer", viewer_id, "remove")
        assert receiver.poll() is None and not (self.out / "viewer-ended").exists()
        (self.out / "viewer-removing").touch()
        self.click(remove)
        self.see("07-removed-viewer", "no viewers yet")
        wait_receiver("remote video ended after clicking Remove", "viewer-ended", 22)
        assert listeners() == ["0100007F"], "Removing a viewer must leave the share running"
        # Ask again over the existing signaling connection: the same peer must be waiting,
        # not silently readmitted. Leave this unadmitted peer connected for the Stop check.
        (self.out / "viewer-request-again").touch()
        wait_receiver("removed peer requested a new offer", "viewer-retrying")
        self.see_viewer_waiting("07-viewer-needs-fresh-admit", viewer_id)
        time.sleep(3)
        assert receiver.poll() is None and not (self.out / "viewer-reoffered").exists()
        self.log("PASS: Remove ended the remote media, and the same peer needed fresh admission without stopping the share.")
        workers = self.helpers()
        assert workers
        nodes = self.video_nodes() - baseline
        closed_before = self.monitor_members.count("Session.Close")
        stop = self.see("08-stop", "stop sharing", footer=True)
        assert receiver.poll() is None, "Waiting viewer left before Stop"
        (self.out / "viewer-stopping").touch()
        self.click(stop)
        self.no_share(workers, nodes, closed_before)
        self.see("09-stopped", "not sharing")
        assert self.tree(), "Stop must not close the window"
        # Abrupt WS close until Stop is expected; media end after Remove was checked separately.
        if receiver.poll() is None:
            receiver.terminate(); receiver.wait(4)
        self.log("PASS: Stop removed listener and worker while keeping the desktop window open.")

        # Most important combined case: close an *active* share, not just an idle window.
        self.presses_start("10-restart")
        picker = self.pick(3)
        self.decide_picker(3, picker, "Return")
        con_id, workers, nodes = wait("second portal grant, fresh video source and live loopback publisher",
                                      lambda: self.reopened_share(baseline), 26)
        self.shot("10-live-again")
        (self.out / "10-live-again.json").write_text(json.dumps({
            "publisherConnected": True, "state": "live", "portalGrants": 2, "container": con_id,
            "workerPids": sorted(workers), "videoNodeSerials": sorted(nodes),
        }) + "\n")
        self.log("PASS: restarting through the picker opened a fresh PipeWire source and live native publisher.")
        closed_before = self.monitor_members.count("Session.Close")
        assert type(con_id) is int and con_id > 0
        # Sway's window close command sends xdg_toplevel.close to this identified
        # app (the same action as its Alt+F4 binding); it does not signal the process.
        reply = self.swipe(f"[con_id={con_id}] kill")
        assert reply == [{"success": True}], reply
        def closed():
            if pid_alive(self.app_pid) or self.tree() is not None:
                return False
            status = json.loads(marker.read_text())
            if status.get("stage") != "exited":
                return False
            assert (status["pid"], status["code"]) == (self.app_pid, 0), status
            return True
        wait("installed app exited cleanly after native window close", closed, 15)
        self.no_share(workers, nodes, closed_before)
        assert self.monitor_members.count("ScreenCast.OpenPipeWireRemote") == 2
        assert not any(x.startswith("RemoteDesktop.") for x in self.monitor_members)
        self.log("PASS: closing a live window removed the app, capture worker and listener. No RemoteDesktop requests.")
        self.log("Scope: real software-rendered private Sway, XDG portal and PipeWire; no physical screen, GPU, LAN, Hyprland, KDE, or GNOME claim.")

    def close(self):
        self.stop_watch.set()
        # Failed assertion must not leave the program it launched running. Only touch our own ELF/PID.
        if self.app_pid and pid_alive(self.app_pid):
            try:
                if Path(f"/proc/{self.app_pid}/exe").samefile(self.app):
                    os.kill(self.app_pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
        for pid in self.owned_helpers:
            try:
                if (pid_alive(pid) and os.fsencode(self.app.parent / "linux_host/desktop_bridge.py")
                        in Path(f"/proc/{pid}/cmdline").read_bytes().split(b"\x00")):
                    os.kill(pid, signal.SIGTERM)
            except (FileNotFoundError, ProcessLookupError):
                pass
        for p in reversed(self.procs):
            if p.poll() is None:
                p.terminate()
        for p in reversed(self.procs):
            try:
                p.wait(2)
            except sp.TimeoutExpired:
                p.kill()
                p.wait(2)
            # Close only after termination: EOF is the confirmation trigger for the menu keyboard.
            if p.stdin and not p.stdin.closed:
                p.stdin.close()
        if self.pointer:
            self.pointer.close()


if __name__ == "__main__":
    smoke = Smoke(*map(Path, sys.argv[1:]))
    try:
        smoke.setup()
        smoke.exercise()
    finally:
        smoke.close()
