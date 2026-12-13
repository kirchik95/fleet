"""Read-only, connection-scoped observer. Fleet embeds the same PROBE as direct SSH."""
import json
import os
import select
import signal
import subprocess
import sys
import time

root = os.path.expanduser("~/.local/state/fleet")


def stamp(name):
    try:
        info = os.stat(os.path.join(root, name))
        return info.st_ino, info.st_mtime_ns, info.st_size
    except FileNotFoundError:
        return None


def sample():
    proc = subprocess.Popen(
        ["/bin/sh"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL, start_new_session=True,
    )
    try:
        output = proc.communicate(PROBE.encode(), timeout=8)[0]
    except subprocess.TimeoutExpired:
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        proc.wait()
        raise
    if proc.returncode:
        raise SystemExit(1)
    return output.decode("utf-8", "replace")


def watch():
    previous = None
    refresh = 0
    expires = time.monotonic() + 40
    while time.monotonic() < expires:
        state = (stamp("jobs"), stamp("history.jsonl"), stamp("exclusive.lock"))
        if state != previous or time.monotonic() >= refresh:
            previous = state
            data = sample()
            print(json.dumps(data, ensure_ascii=False), flush=True)
            active = "\nJOB=" in data or "\nSTARTING_COUNT=0\n" not in data
            refresh = time.monotonic() + (3 if active else 15)
        if select.select([sys.stdin], [], [], 0.5)[0]:
            if os.read(0, 64) != b"\n":
                return
            expires = time.monotonic() + 40


watch()
