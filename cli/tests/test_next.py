"""End-to-end simulation tests. No real workers, user settings or Docker daemon."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

NEXT = Path(__file__).resolve().parents[1] / "fleet-next"
COMMAND = [sys.executable, str(NEXT)]


class NextTests(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name).resolve()
        self.state = self.root / ".config" / "fleet-next"
        self.trap = self.root / "must-not-run"
        self.trap.write_text('#!/bin/sh\ntouch "$HOME/escaped"\nexit 99\n')
        self.trap.chmod(0o755)
        self.catalog = self.root / "production.json"
        self.catalog.write_text('[{"name":"PRODUCTION"}]')
        self.env = dict(os.environ, HOME=str(self.root), FLEET_CONFIG=str(self.catalog),
                        FLEET_STATE_DIR=str(self.root / "production"), FLEET_SSH=str(self.trap),
                        FLEET_RSYNC=str(self.trap))
        for tool in ("ssh", "docker", "mutagen", "rex", "rsync", "fleet"):
            (self.root / tool).symlink_to(self.trap)
        self.env["PATH"] = str(self.root) + os.pathsep + os.environ["PATH"]

    def tearDown(self):
        self.assertFalse((self.root / "escaped").exists())
        self.assertFalse((self.root / "production").exists())
        self.assertEqual(self.catalog.read_text(), '[{"name":"PRODUCTION"}]')

    def request(self, *args, error=False):
        result = subprocess.run([*COMMAND, *args], env=self.env, cwd=self.root,
                                capture_output=True, text=True, timeout=5)
        self.assertEqual(result.returncode == 0, not error, result.stderr + result.stdout)
        return result.stdout

    def test_internal_catalog_and_stream(self):
        lines = self.request("status", "--json", "--rex", "--stream").splitlines()
        events = [json.loads(line) for line in lines]
        self.assertEqual([x["type"] for x in events], ["host"] * 3 + ["done"])
        self.assertEqual(sorted(x["index"] for x in events[:-1]), [0, 1, 2])
        for x in events[:-1]:
            self.assertTrue(x["host"]["name"].startswith("demo-"))
            self.assertEqual(x["host"]["transport"], "simulation")
        audit = json.loads(self.request("clean", "--mutagen-only", "--json"))
        self.assertEqual(audit, {"ok": True, "mutagen_issues": []})

    def test_job_lifecycle_never_executes_input(self):
        self.request("exec", "--host", "demo-mac", "--", str(self.trap), error=True)
        self.request("sync", str(self.root), "demo-mac:copy", "--json")
        payload = json.loads(self.request("run", "--host", "demo-mac", "--bg", "--json", "--", str(self.trap)))
        self.assertTrue(payload["simulated"])
        key = payload["host"], payload["job_id"]
        self.assertIn("[simulation]", self.request("logs", *key))
        self.request("kill", *key, "--json")
        self.assertIn("[simulation] stopped", self.request("logs", *key, "-f"))
        status = json.loads(self.request("status", "demo-mac", "--history", "12", "--json"))
        self.assertEqual(status["hosts"][0]["history"][0]["exit_code"], 130)

    def test_stop_and_remove_require_matching_current_ids(self):
        status = json.loads(self.request("status", "demo-linux", "--json"))
        db, temp, stale = [item["id"] for item in status["hosts"][0]["containers"]]
        for verb, cid in (("stop", db), ("remove", db), ("remove", temp), ("stop", stale),
                          ("stop", "f" * 64), ("remove", "demo-old")):
            self.request("container", verb, "demo-linux", cid, "--confirm", "--json", error=True)
        self.request("container", "remove", "demo-linux", stale, "--json", error=True)
        self.request("container", "stop", "demo-linux", temp, "--json")
        self.request("container", "remove", "demo-linux", stale, "--confirm", "--json")
        self.request("container", "stop", "demo-linux", temp, "--json", error=True)
        state = json.loads((self.state / "simulation.json").read_text())
        self.assertEqual(state["containers"], {temp: "stopped", stale: "removed"})

    def test_no_fallback_to_linked_catalog(self):
        self.state.mkdir(parents=True)
        (self.state / "hosts.json").symlink_to(self.catalog)
        self.request("status", "--json", error=True)

    def test_internal_driver_does_not_discover_real_defaults(self):
        env = self.env.copy()
        del env["FLEET_SSH"]
        result = subprocess.run([sys.executable, str(NEXT.with_name("reference.py")), "status", "--json"],
                                env=env, cwd=self.root, capture_output=True, text=True, timeout=5)
        self.assertEqual(result.returncode, 2)
        self.assertIn("fleet-next", json.loads(result.stdout)["error"])


if __name__ == "__main__":
    if sys.argv[1:2] == ["--native"]:
        COMMAND = [str(Path(sys.argv[2]).resolve(strict=True))]
        del sys.argv[1:3]
    unittest.main()
