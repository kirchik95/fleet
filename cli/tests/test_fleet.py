#!/usr/bin/env python3
"""Offline unit tests for cli/fleet (CI-safe, no SSH required)."""

import hashlib
import importlib.machinery
import importlib.util
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

CLI_PATH = Path(__file__).resolve().parents[1] / "fleet"


def load_fleet_module():
    loader = importlib.machinery.SourceFileLoader("fleet_cli_test", str(CLI_PATH))
    spec = importlib.util.spec_from_loader("fleet_cli_test", loader)
    assert spec is not None
    mod = importlib.util.module_from_spec(spec)
    loader.exec_module(mod)
    return mod


class FleetUnitTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mod = load_fleet_module()

    def test_validate_job_id(self):
        self.assertEqual(self.mod.validate_job_id("120000-rspec-a1b2"), "120000-rspec-a1b2")
        for bad in ["", "../etc/passwd", "a/b", "a b", ";rm -rf /", "-leading"]:
            with self.assertRaises(SystemExit):
                self.mod.validate_job_id(bad)

    def test_derive_label_from_cmd(self):
        self.assertEqual(self.mod.derive_label_from_cmd("bundle exec rspec spec/models"), "rspec-spec")
        self.assertEqual(self.mod.derive_label_from_cmd("FOO=1 uv run pytest tests/"), "pytest-tests")
        self.assertEqual(self.mod.derive_label_from_cmd("cargo test --workspace"), "cargo-test")

    def test_parse_container_age_hours_prefers_status(self):
        self.assertLess(self.mod.parse_container_age_hours("Up 20 minutes", "3 weeks ago"), 1.0)
        self.assertLess(self.mod.parse_container_age_hours("Up Less than a second", "2 months ago"), 0.1)
        self.assertAlmostEqual(self.mod.parse_container_age_hours("Up About an hour (healthy)", "5 days ago"), 1.0)
        self.assertGreaterEqual(self.mod.parse_container_age_hours("Up 3 days", "3 days ago"), 72.0)

    def test_probe_script_is_read_only(self):
        self.assertNotIn("rm -rf", self.mod.PROBE_SCRIPT)
        self.assertNotIn("rm -f", self.mod.PROBE_SCRIPT)
        self.assertIn("STARTING_COUNT=", self.mod.PROBE_SCRIPT)

    def test_sync_excludes_worktree_git_file_and_secrets(self):
        self.assertIn(".git", self.mod.DEFAULT_SYNC_EXCLUDES)
        self.assertNotIn(".git/", self.mod.DEFAULT_SYNC_EXCLUDES)
        for secret in (".env", ".env.*", "*.pem", "*.key", "*.p12"):
            self.assertIn(secret, self.mod.DEFAULT_SYNC_EXCLUDES)

    def test_broad_remote_path_guard(self):
        for broad in ["/", "~", "$HOME", "~/fleet-work", "/home/alice", "/Users/alice/fleet-work"]:
            self.assertTrue(self.mod._is_broad_remote_path(broad), broad)
        for safe in ["~/fleet-work/my-app", "/home/alice/fleet-work/demo-1234"]:
            self.assertFalse(self.mod._is_broad_remote_path(safe), safe)

    def test_init_and_load_hosts_via_env(self):
        with tempfile.TemporaryDirectory() as td:
            cfg = Path(td) / "hosts.json"
            env = {**os.environ, "FLEET_CONFIG": str(cfg)}
            r = subprocess.run([sys.executable, str(CLI_PATH), "init", "--json"], env=env, capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr)
            payload = json.loads(r.stdout)
            self.assertTrue(payload["ok"])
            self.assertTrue(cfg.is_file())
            hosts = json.loads(cfg.read_text(encoding="utf-8"))
            self.assertGreaterEqual(len(hosts), 2)

            # Second init without --force must fail cleanly
            r2 = subprocess.run([sys.executable, str(CLI_PATH), "init", "--json"], env=env, capture_output=True, text=True)
            self.assertNotEqual(r2.returncode, 0)

    def test_pick_best_host_respects_primary_slots_and_caps(self):
        hosts = self.mod.EXAMPLE_HOSTS
        mock_probes = [
            {
                "name": "linux-box",
                "reachable": True,
                "state": "idle",
                "jobs": [],
                "starting_jobs": 0,
                "max_jobs": 4,
                "min_free_disk_gb": 15.0,
                "disk_free_gb": 80.0,
                "ram_avail_gb": 32.0,
                "cores": 16,
                "load": [0.2, 0.2, 0.2],
                "active_procs": [],
            },
            {
                "name": "mac-worker",
                "reachable": True,
                "state": "idle",
                "jobs": [],
                "starting_jobs": 0,
                "max_jobs": 2,
                "min_free_disk_gb": 15.0,
                "disk_free_gb": 100.0,
                "ram_avail_gb": 10.0,
                "cores": 10,
                "load": [0.2, 0.2, 0.2],
                "active_procs": [],
            },
        ]
        with mock.patch.object(self.mod, "probe_all", return_value=mock_probes):
            winner_default, _, _ = self.mod.pick_best_host(hosts, needs=[], prefer_fast_single=False)
            self.assertEqual(winner_default["name"], "linux-box")

            winner_fast, _, _ = self.mod.pick_best_host(hosts, needs=[], prefer_fast_single=True)
            self.assertEqual(winner_fast["name"], "mac-worker")

            winner_heavy, _, _ = self.mod.pick_best_host(hosts, needs=["heavy-ram"], prefer_fast_single=True)
            self.assertEqual(winner_heavy["name"], "linux-box")

    def test_verify_pull_dir_sha256_and_symlink_rejection(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            f = root / "report.txt"
            content = b"verified-content\n"
            f.write_bytes(content)
            sha = hashlib.sha256(content).hexdigest()
            arts = [{"path": "report.txt", "size": len(content), "sha256": sha}]

            ok, reason = self.mod._verify_pull_dir(root, arts)
            self.assertTrue(ok, reason)

            f.write_bytes(b"tampered\n")
            ok2, _ = self.mod._verify_pull_dir(root, arts)
            self.assertFalse(ok2)

            f.unlink()
            f.symlink_to("/etc/hosts")
            ok3, _ = self.mod._verify_pull_dir(root, arts)
            self.assertFalse(ok3)


if __name__ == "__main__":
    unittest.main()
