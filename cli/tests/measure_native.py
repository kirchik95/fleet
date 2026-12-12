"""Compare Python and Rust command startup and streaming on the same simulated transports."""
import json
from pathlib import Path
from statistics import median
import subprocess
import sys
import tempfile
from time import perf_counter

from measure_poll import FAKE_SSH, ROOT

TRIALS = 7


def measure(cmd, args, env):
    start = perf_counter()
    with subprocess.Popen([*cmd, *args], env=env, stdout=subprocess.PIPE) as child:
        if "--stream" in args:
            first = json.loads(child.stdout.readline())
            ready = perf_counter()
            events = [first] + [json.loads(line) for line in child.stdout]
            if events[-1]["count"] != 4 or len(events) != 5 or not all(
                e["host"]["reachable"] for e in events[:-1]
            ):
                raise ValueError(events)
        else:
            result = json.load(child.stdout)
            ready = perf_counter()
            if not result["ok"]:
                raise ValueError(result)
        if child.wait() != 0:
            raise RuntimeError(cmd)
    return (ready - start) * 1000, (perf_counter() - start) * 1000


def main(binary):
    with tempfile.TemporaryDirectory() as home:
        root = Path(home)
        cfg, ssh = root / "hosts.json", root / "fake-ssh"
        cfg.write_text(json.dumps([{"name": name} for name in ("slow", "fast1", "fast2", "fast3")]))
        env = dict(HOME=home, PATH="/usr/bin:/bin", FLEET_CONFIG=str(cfg),
                   FLEET_SSH=str(ssh), FLEET_STATE_DIR=str(root / "state"))
        commands = {"Python": [sys.executable, "-B", str(ROOT / "cli/reference.py")],
                    "Rust": [str(binary), "--config", str(cfg), "--ssh", str(ssh)]}
        instant = FAKE_SSH.replace("sleep 0.02", ":").replace("sleep 0.35", ":")
        stream = ["status", "--json", "--stream", "--history", "12"]
        print(f"Medians of {TRIALS} trials, Python {sys.version.split()[0]}, {binary}", flush=True)
        for label, args, shim in [
            ("catalog", ["hosts", "--json"], instant),
            ("pick", ["pick", "--json"], instant),
            ("status (no sleep)", stream, instant),
            ("status (3 x 20 ms, 1 x 350 ms)", stream, FAKE_SSH),
        ]:
            ssh.write_text(shim)
            ssh.chmod(0o700)
            timings = {name: [] for name in commands}
            for trial in range(TRIALS):
                for name in (list(commands) if trial % 2 == 0 else reversed(commands)):
                    timings[name].append(measure(commands[name], args, env))
            for name, pairs in timings.items():
                ready, total = map(median, zip(*pairs))
                print(f"{label} {name}: ready={ready:.1f} ms total={total:.1f} ms", flush=True)


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve())
