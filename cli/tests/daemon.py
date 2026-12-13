"""Black-box daemon checks. All SSH targets are local fixtures with an empty HOME."""
import json
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile
import time
import unittest

BINARY = os.path.abspath(sys.argv.pop(1))
FAKE = """#!/bin/sh
set -eu
while [ "$#" -gt 2 ]; do shift; done
case "$1" in
  builder|replacement|legacy) ;;
  *) exit 20 ;;
esac
export HOME="$HOME/$1"
case "$2" in
  *"python3 -u -c"*)
    echo stream >> "$HOME/calls"
    if [ "$1" = legacy ] || [ -f "$HOME/broken" ]; then
        echo 'invalid JSON'
        exit 1
    fi ;;
  *) echo direct >> "$HOME/calls" ;;
esac
exec sh -c "$2"
"""


class Daemon(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(dir="/tmp", prefix="fleet-")
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.catalog = self.root / "catalog.json"
        self.catalog.write_text('[{"name":"build","ssh":"builder"}]')
        for host in ("builder", "replacement", "legacy"):
            (self.root / host / ".local/state/fleet/jobs").mkdir(parents=True)
        self.worker = self.root / "builder/.local/state/fleet"
        self.ssh = self.root / "ssh-test"
        self.ssh.write_text(FAKE)
        self.ssh.chmod(0o700)
        self.env = dict(HOME=str(self.root), FLEET_CONFIG=str(self.catalog),
                        FLEET_SSH=str(self.ssh), FLEET_STATE_DIR=str(self.root / "state"),
                        PATH=os.environ["PATH"], DOCKER_HOST="unix:///nonexistent-fleet-test.sock")
        self.addCleanup(self.cli, "daemon", "stop")

    def cli(self, *args, code=0):
        proc = subprocess.run([BINARY, *args, "--json"], env=self.env, cwd=self.root,
                              capture_output=True, text=True, timeout=12)
        self.assertEqual(proc.returncode, code, proc.stdout + proc.stderr)
        return json.loads(proc.stdout)

    def eventually(self, condition):
        until = time.monotonic() + 10
        while time.monotonic() < until:
            row = self.cli("daemon", "status")
            if condition(row):
                return row
            time.sleep(0.1)
        self.fail(f"Daemon did not reach expected state: {row}")

    def online(self):
        return self.eventually(lambda d: d["workers"] and d["workers"][0]["connected"])

    def test_shared_snapshot_and_fresh_reads(self):
        history = self.worker / "history.jsonl"
        history.write_text("".join(json.dumps({"id":str(i),"extra":True})+"\n" for i in range(14)))
        self.assertFalse(self.cli("daemon", "status")["running"])
        first = self.cli("daemon", "start")
        self.assertEqual(first["pid"], self.cli("daemon", "start")["pid"])
        self.assertFalse(self.cli("daemon", "serve", code=1)["ok"])
        self.online()
        self.assertEqual((self.root / "state/daemon").stat().st_mode & 0o777, 0o700)
        self.assertEqual(self.cli("status")["hosts"][0]["history"], [])
        row = self.cli("status", "--history", "2")["hosts"][0]
        self.assertEqual(row["transport"], "daemon")
        self.assertEqual([j["id"] for j in row["history"]], ["12", "13"])
        self.assertTrue(row["history"][-1]["extra"])
        calls = self.root / "builder/calls"
        self.assertEqual(calls.read_text().splitlines(), ["stream"])
        for args in [("--direct",), ("--history","13"), ("--timeout","3")]:
            self.assertEqual(self.cli("status", *args)["hosts"][0]["transport"], "ssh")
        self.assertEqual(calls.read_text().splitlines().count("direct"), 3)
        self.assertFalse(self.cli("daemon", "stop")["running"])
        self.assertEqual(self.cli("status")["hosts"][0]["transport"], "ssh")

    def test_reconnect_mixed_workers_and_catalog_replacement(self):
        self.catalog.write_text('[{"name":"build","ssh":"builder"},{"name":"old","ssh":"legacy"}]')
        marker = self.root / "builder/broken"
        marker.touch()
        self.cli("daemon", "start")
        self.eventually(lambda d: all(w["retries"] for w in d["workers"]))
        marker.unlink()
        self.online()
        self.assertEqual([r["transport"] for r in self.cli("status")["hosts"]], ["daemon","ssh"])
        other = self.root / "other.json"
        other.write_bytes(self.catalog.read_bytes())
        self.assertFalse(self.cli("daemon", "status", "--config", str(other))["running"])
        self.catalog.write_text('[{"name":"build","ssh":"replacement"}]')
        # Neither the old target nor removed entries may be served for the new configuration.
        result = self.cli("status")["hosts"]
        self.assertEqual([r["ssh"] for r in result], ["replacement"])
        self.eventually(lambda d: len(d["workers"]) == 1 and d["workers"][0]["connected"])
        self.assertEqual(self.cli("status")["hosts"][0]["transport"], "daemon")
        self.assertEqual((self.root / "replacement/calls").read_text().count("stream"), 1)
        self.catalog.write_text("invalid")
        self.eventually(lambda d: d["catalog_error"] and not d["workers"])

    def test_job_events_and_stop_leave_jobs_intact(self):
        self.cli("daemon", "start")
        self.online()
        events = subprocess.Popen([BINARY, "daemon", "events","--json"],env=self.env,
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE, bufsize=0)
        def expect(kind):
            until = time.monotonic()+8
            while time.monotonic()<until and select.select([events.stdout],[],[],8)[0]:
                item = json.loads(events.stdout.readline())
                if item["kind"] == kind:
                    return item["host"]
            self.fail(f"Missing event {kind}")
        try:
            self.assertIsNone(expect("ready"))
            path = self.worker / "jobs/active.json"
            path.write_text(json.dumps({"id":"active","pid":os.getpid(),"label":"fixture"}))
            self.assertEqual(expect("jobs"), "build")
            self.assertEqual(self.cli("status")["hosts"][0]["jobs"][0]["id"], "active")
            path.unlink()
            (self.worker / "history.jsonl").write_text('{"id":"active","exit_code":0}\n')
            self.assertEqual(expect("jobs"), "build")
            self.assertEqual(self.cli("status","--history","1")["hosts"][0]["history"][0]["id"], "active")
            path.write_text(json.dumps({"id":"next","pid":os.getpid()}))
            self.cli("daemon", "stop")
            self.assertTrue(path.exists())
            events.wait(timeout=3)
        finally:
            events.terminate()
            events.communicate(timeout=3)


if __name__ == "__main__":
    unittest.main()
