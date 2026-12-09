"""CI-only Fuzzel launch prefix. Observe the command the installed menu entry supplied."""
import json
import os
import re
import threading
from pathlib import Path
import shutil
import subprocess
import sys


def startup_stderr(pipe, console, mapped, secrets):
    # Only capture startup (before any share); never record stdout, environment or command line.
    # Limit disk/log volume; keep draining so a verbose application cannot block on stderr.
    budget = 48 * 1024
    def redact(line):
        for value in secrets:
            line = line.replace(value, b"[redacted]")
        return re.sub(rb"(?i)\b(bearer\s+|(?:token|secret|key|password)\s*[=:]\s*)[^\s,;]+",
                      rb"\1[redacted]", line)
    for line in pipe:
        if budget and not mapped.exists():
            data = redact(line)[:budget]
            console.write(data)
            budget -= len(data)


def observe(argv, output, expected, env):
    marker = output / "02-menu-exec.json"
    def record(**state):
        temp = marker.with_suffix(".part")
        temp.write_text(json.dumps(state) + "\n")
        temp.replace(marker)

    # Fuzzel sets the freedesktop entry ID when (and only when) using --launch-prefix.
    # Never substitute expected for argv: a broken path/name/entry must still fail.
    menu_id = env.pop("FUZZEL_DESKTOP_FILE_ID", "")
    record(stage="selected", desktop=menu_id)
    command = shutil.which(argv[0], path=env.get("PATH")) if len(argv) == 1 else None
    if menu_id != "screen-share.desktop" or not command or not expected.samefile(command):
        record(stage="rejected", reason="entry ID, executable or argument mismatch")
        return 1
    try:
        with (output / "02-gpui-stderr.log").open("ab", buffering=0) as console:
            secrets = [v.encode() for k, v in env.items() if v and
                       (k in ("XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID") or
                        any(tag in k.upper() for tag in ("TOKEN", "SECRET", "PASSWORD")))]
            proc = subprocess.Popen(argv, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, env=env)
            record(stage="executed", desktop=menu_id, command=command, pid=proc.pid)
            with proc.stderr:
                reader = threading.Thread(target=startup_stderr, daemon=True,
                                          args=(proc.stderr, console, output / "02-toplevel.json", secrets))
                reader.start()
                code = proc.wait()
                reader.join()
            record(stage="exited", desktop=menu_id, command=command, pid=proc.pid, code=code)
            return code
    except OSError as exc:
        record(stage="exec-error", desktop=menu_id, command=command, error=str(exc))
        return 1


if __name__ == "__main__":
    env = os.environ.copy()
    output = Path(env.pop("SS_MENU_EVIDENCE"))
    expected = Path(env.pop("SS_MENU_EXPECT_ELF"))
    # No compositor trace or harness variables in the product's regular launch environment.
    env.pop("WAYLAND_DEBUG", None)
    if not env.get("XDG_RUNTIME_DIR", "").startswith("/tmp/screen-share-qa.") or env.get("WLR_BACKENDS") != "headless":
        raise SystemExit("This observer only runs in the private GUI acceptance session")
    sys.exit(observe(sys.argv[1:], output, expected, env))
