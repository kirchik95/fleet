"""Measure the first usable status and request count at startup, without a network."""
import json
from pathlib import Path
from statistics import median
import subprocess
import sys
import tempfile
from time import perf_counter

ROOT = Path(__file__).resolve().parents[2]
TRIALS = 5
# Every simulated round trip has the same cost on a given worker.
FAKE_SSH = """#!/bin/sh
echo "$7" >> "$HOME/calls"
case "$7" in
  slow) sleep 0.35 ;;
  *) sleep 0.02 ;;
esac
case "$8" in
  *HIST_N=*) echo '===META===
CORES=8
LOAD=0.1 0.1 0.1
CPU_SUM=5
MemTotal: 16777216 kB
MemAvailable: 10500000 kB
DISK=524288000 209715200 314572800 40%
===JOBS===
STARTING_COUNT=0
===HIST===
===DOCKER===
===PROCS===' ;;
esac
"""


def measure(root, driver, stream):
    calls = root / "calls"
    calls.write_text("")
    env = {"HOME": str(root), "PATH": "/usr/bin:/bin", "FLEET_CONFIG": str(root / "hosts.json"),
           "FLEET_SSH": str(root / "fake-ssh"), "FLEET_STATE_DIR": str(root / "state")}
    cmd = [sys.executable, str(driver)]
    status = cmd + ["status", "--json", "--history", "12"]
    audit = cmd + ["clean", "--json"]
    if stream:
        status.append("--stream")
        audit.append("--mutagen-only")
    start = perf_counter()
    with subprocess.Popen(status, stdout=subprocess.PIPE, env=env) as poll, \
            subprocess.Popen(audit, stdout=subprocess.PIPE, env=env) as clean:
        if stream:
            first = json.loads(poll.stdout.readline())
            assert first["type"] == "host" and first["host"]["reachable"]
            ready = perf_counter()
            events = [first] + [json.loads(line) for line in poll.stdout]
            assert events[-1]["type"] == "done" and events[-1]["count"] == 4
            hosts = [event["host"] for event in events[:-1]]
        else:
            hosts = json.load(poll.stdout)["hosts"]
            ready = perf_counter()
        assert len(hosts) == 4 and all(h["reachable"] for h in hosts)
        assert json.load(clean.stdout)["ok"]
        assert poll.wait() == clean.wait() == 0
    return (ready - start) * 1000, (perf_counter() - start) * 1000, len(calls.read_text().splitlines())


def main():
    with tempfile.TemporaryDirectory() as t:
        root = Path(t)
        before = root / "before"
        before.write_bytes(subprocess.check_output(["git", "show", "next-baseline:cli/fleet"], cwd=ROOT))
        hosts = [{"name": h, "docker": "native"} for h in ("slow", "fast1", "fast2", "fast3")]
        (root / "hosts.json").write_text(json.dumps(hosts))
        shim = root / "fake-ssh"
        shim.write_text(FAKE_SSH)
        shim.chmod(0o700)
        results = {"baseline": [], "next": []}
        for trial in range(TRIALS):
            for name in (list(results) if trial % 2 == 0 else reversed(results)):
                new = name == "next"
                results[name].append(measure(root, ROOT / "cli/reference.py" if new else before, new))
        print(f"Medians of {TRIALS} trials, 3 x 20 ms, 1 x 350 ms")
        for name, trials in results.items():
            first, total, calls = map(median, zip(*trials))
            print(f"{name}: first={first:.1f} ms total={total:.1f} ms requests={calls}")


if __name__ == "__main__":
    main()
