#!/usr/bin/env python3
"""Offline unit tests for the Python reference (CI-safe, no SSH required)."""

import hashlib
import importlib.machinery
import importlib.util
import json
import os
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest import mock

CLI_PATH = Path(__file__).resolve().parents[1] / "reference.py"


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

    def test_status_stream_flushes_fast_host_before_slow_host(self):
        # The slow worker cannot finish until the client has received the fast row.
        # This checks both delivery order and flushing without comparing durations.
        released = threading.Event()
        records = []

        def probe(host, script, timeout):
            if host["name"] == "linux-box" and not released.wait(timeout=2):
                raise TimeoutError("no early result")
            return 0, "===META===\nCORES=4\n===JOBS===\nSTARTING_COUNT=1\n", "", "ssh"

        def receive(line, *, flush):
            self.assertTrue(flush)
            records.append(json.loads(line))
            released.set()

        args = self.mod.build_parser().parse_args(["status", "--json", "--stream", "--history", "12"])
        with mock.patch.object(self.mod, "remote_exec", side_effect=probe) as remote, \
                mock.patch("builtins.print", side_effect=receive):
            self.assertEqual(self.mod.cmd_status(args, self.mod.EXAMPLE_HOSTS), 0)
        self.assertEqual(remote.call_count, 2)
        for call in remote.call_args_list:
            self.assertIn("HIST_N=12", call.args[1])
        self.assertEqual([r["type"] for r in records], ["host", "host", "done"])
        self.assertEqual([r["index"] for r in records[:-1]], [1, 0])
        self.assertEqual([r["host"]["name"] for r in records[:-1]], ["mac-worker", "linux-box"])
        for row in records[:-1]:
            self.assertTrue(row["host"]["reachable"])
            self.assertEqual(row["host"]["starting_jobs"], 1)
        self.assertEqual(records[-1]["count"], 2)
        self.assertIsInstance(records[-1]["timestamp"], int)
        self.assertTrue(records[-1]["ok"])

    def test_status_stream_only_defers_exact_offline_worker(self):
        workers = self.mod.EXAMPLE_HOSTS
        args = self.mod.build_parser().parse_args([
            "status", "--json", "--stream", "--defer-offline", workers[0]["name"], workers[0]["ssh"],
            "--defer-offline", workers[1]["name"], "old-alias",
        ])
        with mock.patch.object(self.mod, "remote_exec", return_value=(0, "===META===\nCORES=8", "", "ssh")) as probe, \
                mock.patch("builtins.print") as out:
            self.assertEqual(self.mod.cmd_status(args, workers), 0)
        probe.assert_called_once()
        self.assertEqual(probe.call_args.args[0], workers[1])
        first, second, done = [json.loads(c.args[0]) for c in out.call_args_list]
        self.assertEqual(first["host"]["transport"], "deferred")
        self.assertFalse(first["host"]["reachable"])
        self.assertEqual(second["index"], 1)
        self.assertTrue(second["host"]["reachable"])
        self.assertEqual(done["count"], 2)

    def test_status_stream_preserves_good_rows_after_a_malformed_probe(self):
        def probe(host, script, timeout):
            cores = "bad" if host["name"] == "linux-box" else "8"
            return 0, "===META===\nCORES=" + cores, "", "ssh"

        args = self.mod.build_parser().parse_args(["status", "--json", "--stream"])
        with mock.patch.object(self.mod, "remote_exec", side_effect=probe), mock.patch("builtins.print") as out:
            self.assertEqual(self.mod.cmd_status(args, self.mod.EXAMPLE_HOSTS), 0)
        records = [json.loads(c.args[0]) for c in out.call_args_list]
        rows = {r["index"]: r["host"] for r in records[:-1]}
        self.assertFalse(rows[0]["reachable"])
        self.assertEqual(rows[0]["name"], "linux-box")
        self.assertEqual(rows[0]["state"], "offline")
        self.assertIn("probe failed", rows[0]["error"])
        self.assertTrue(rows[1]["reachable"])
        self.assertEqual(rows[1]["cores"], 8)
        self.assertEqual(records[-1]["count"], 2)

    def test_status_default_json_keeps_order_and_supports_both_docker_formats(self):
        container_id = "ab" * 32
        response = (
            "===META===\nCORES=8\nNOW=100\nCPU_SUM=400\n"
            "===JOBS===\nJOB={\"id\":\"running\",\"started_at\":60}\n"
            "===HIST===\n{\"id\":\"finished\"}\n"
            "===DOCKER===\nlegacy|Up 1 hour|1 hour ago|app:old\n"
            f"old|Up 3 days|3 days ago|app:new|{container_id}\n"
        )
        args = self.mod.build_parser().parse_args(["status", "--json"])
        with mock.patch.object(self.mod, "remote_exec", return_value=(0, response, "", "ssh")), \
                mock.patch("builtins.print") as output:
            self.assertEqual(self.mod.cmd_status(args, self.mod.EXAMPLE_HOSTS), 0)
        output.assert_called_once()
        data = json.loads(output.call_args.args[0])
        self.assertEqual(set(data), {"ok", "hosts", "timestamp"})
        self.assertEqual([h["name"] for h in data["hosts"]], ["linux-box", "mac-worker"])
        host = data["hosts"][0]
        self.assertEqual(host["cpu_pct"], 50.0)
        self.assertEqual(host["jobs"][0]["elapsed_s"], 40)
        self.assertEqual(host["history"][0]["host"], "linux-box")
        self.assertEqual(host["containers"][0]["id"], "")
        self.assertEqual(host["containers"][0]["image"], "app:old")
        self.assertEqual(host["stale_containers"][0]["id"], container_id)
        self.assertIn("{{.ID}}", self.mod.PROBE_SCRIPT)
        self.assertIn("--no-trunc", self.mod.PROBE_SCRIPT)

    def test_mutagen_only_skips_ssh_and_host_catalog(self):
        healthy = {"name": "ok", "conflicts": 0, "connected": True}
        conflict = {"name": "review", "conflicts": 2, "connected": True}
        down = {"name": "offline", "conflicts": 0, "connected": False}
        with mock.patch.object(sys, "argv", ["fleet", "clean", "--json", "--mutagen-only"]), \
                mock.patch.object(self.mod, "load_hosts") as load, \
                mock.patch.object(self.mod, "remote_exec") as remote, \
                mock.patch.object(self.mod, "scan_mutagen", return_value=[healthy, conflict, down]) as scan, \
                mock.patch("builtins.print") as output:
            self.assertEqual(self.mod.main(), 0)
        load.assert_not_called()
        remote.assert_not_called()
        scan.assert_called_once()
        output.assert_called_once()
        self.assertEqual(json.loads(output.call_args.args[0]), {"ok": True, "mutagen_issues": [conflict, down]})

    def test_clean_default_preserves_remote_audit(self):
        args = self.mod.build_parser().parse_args(["clean", "--json"])
        with mock.patch.object(self.mod, "remote_exec", return_value=(0, "===META===\nCORES=2", "", "ssh")) as remote, \
                mock.patch.object(self.mod, "scan_mutagen", return_value=[]), mock.patch("builtins.print") as output:
            self.assertEqual(self.mod.cmd_clean(args, self.mod.EXAMPLE_HOSTS), 0)
        self.assertEqual(remote.call_count, 3 * len(self.mod.EXAMPLE_HOSTS))
        self.assertEqual(set(json.loads(output.call_args.args[0])), {
            "ok", "stale_containers", "disk_warnings", "mutagen_issues", "state_usage", "work_dirs", "docker_usage",
        })

    def test_run_reuses_copy_after_slot_rejection_and_records_only_admitted_job(self):
        args = self.mod.build_parser().parse_args([
            "run", "--host", "linux-box", "--sync", ".", "--ref", "HEAD", "--cwd", "sub",
            "--bg", "--no-rex", "--wait-lock", "60", "--json", "--", "build",
        ])
        profile = {"env": {"VAR": "val"}, "setup": "prepare", "sync": {"exclude": ["skip"]}}
        git = {"project": "test", "branch": "main", "toplevel": str(Path.cwd())}
        copy = {"mode": "ref", "remote": "/tmp/copy", "duration_s": 1, "ref_sha": "a" * 40}
        replies = [(75, "", "slots full", "ssh"), (0, "", "__FLEET__ STAGED /home/test", "ssh")]
        with mock.patch.object(self.mod, "_STAGE", ""), \
                mock.patch.object(self.mod, "detect_git_context", return_value=git), \
                mock.patch.object(self.mod, "load_profile", return_value=(profile, Path(".fleet.json"))), \
                mock.patch.object(self.mod, "sync_tree", return_value=copy) as sync, \
                mock.patch.object(self.mod, "remote_exec", side_effect=replies) as start, \
                mock.patch.object(self.mod, "index_record") as record, \
                mock.patch.object(self.mod, "build_remote_wrapper", return_value="stub") as wrapper, \
                mock.patch("time.sleep") as wait, mock.patch("builtins.print") as output:
            self.assertEqual(self.mod.cmd_run(args, self.mod.EXAMPLE_HOSTS), 0)
        sync.assert_called_once()
        self.assertEqual(sync.call_args.kwargs["exclude"], ["skip"])
        self.assertTrue(sync.call_args.kwargs["isolated"])
        self.assertFalse(sync.call_args.kwargs["dry_run"])
        wait.assert_called_once()
        self.assertEqual(start.call_count, 2)
        record.assert_called_once()
        self.assertEqual(wrapper.call_args.kwargs["setup_cmd"], "prepare")
        self.assertEqual(wrapper.call_args.kwargs["env_vars"], {"VAR": "val"})
        self.assertEqual(wrapper.call_args.kwargs["meta"]["commit"], copy["ref_sha"])
        self.assertTrue(wrapper.call_args.kwargs["rm_work_dir"])
        result = json.loads(output.call_args.args[0])
        self.assertEqual(result["cwd"], "/tmp/copy/sub")
        self.assertEqual(result["job_id"], record.call_args.args[0]["id"])
        self.assertTrue(result["log"].startswith("/home/test/"))

    def test_run_reconnects_at_last_offset_and_keeps_job_exit_code(self):
        args = self.mod.build_parser().parse_args([
            "run", "--host", "linux-box", "--no-profile", "--quiet", "--", "build",
        ])

        def start(host, script, *, stream, on_staged):
            self.assertTrue(stream)
            on_staged()
            return {"staged": True, "rc": 255, "status": "TRANSPORT", "bytes": 7}

        replies = [
            {"status": "TRANSPORT", "bytes": 3},
            {"status": "DONE", "meta": {"exit_code": 4}},
        ]
        git = {"project": "test", "branch": "main"}
        with mock.patch.object(self.mod, "_STAGE", ""), \
                mock.patch.object(self.mod, "detect_git_context", return_value=git), \
                mock.patch.object(self.mod, "index_record") as record, \
                mock.patch.object(self.mod, "run_watch_ssh", side_effect=start), \
                mock.patch.object(self.mod, "watch_job", side_effect=replies) as follow, \
                mock.patch("time.sleep"):
            self.assertEqual(self.mod.cmd_run(args, self.mod.EXAMPLE_HOSTS), 4)
        record.assert_called_once()
        self.assertEqual([call.kwargs["off"] for call in follow.call_args_list], [7, 10])

    def test_run_preview_uses_the_same_profile_and_copy_settings(self):
        args = self.mod.build_parser().parse_args([
            "run", "--host", "linux-box", "--sync", ".", "--dry-run", "--json", "--", "build",
        ])
        git = {"project": "test", "branch": "main", "toplevel": str(Path.cwd())}
        profile = {"env": {"VAR": "private-value"}, "setup": "prepare", "cwd": "sub"}
        copy = {"remote": "~/fleet-work/test", "mode": "git", "isolated": False}
        with mock.patch.object(self.mod, "_STAGE", ""), \
                mock.patch.object(self.mod, "detect_git_context", return_value=git), \
                mock.patch.object(self.mod, "load_profile", return_value=(profile, Path(".fleet.json"))), \
                mock.patch.object(self.mod, "detect_git_revision", return_value={"commit": "abc", "dirty": True}), \
                mock.patch.object(self.mod, "sync_tree", return_value=copy) as sync, \
                mock.patch.object(self.mod, "_start_run") as start, mock.patch("builtins.print") as output:
            self.assertEqual(self.mod.cmd_run(args, self.mod.EXAMPLE_HOSTS), 0)
        start.assert_not_called()
        sync.assert_called_once()
        self.assertTrue(sync.call_args.kwargs["dry_run"])
        self.assertTrue(sync.call_args.kwargs["git"])
        result = json.loads(output.call_args.args[0])
        self.assertEqual(result["cwd"], "~/fleet-work/test/sub")
        self.assertEqual(result["commit"], "abc")
        self.assertEqual(result["setup"], "prepare")
        self.assertEqual(result["env"], ["VAR"])
        self.assertNotIn("private-value", output.call_args.args[0])

    def test_sync_excludes_worktree_git_file_and_secrets(self):
        self.assertIn(".git", self.mod.DEFAULT_SYNC_EXCLUDES)
        self.assertNotIn(".git/", self.mod.DEFAULT_SYNC_EXCLUDES)
        for secret in (".env", ".env.*", "*.pem", "*.key", "*.p12"):
            self.assertIn(secret, self.mod.DEFAULT_SYNC_EXCLUDES)

    def test_kill_last_requires_a_matching_session(self):
        hosts = self.mod.EXAMPLE_HOSTS
        jobs = [{"host": hosts[0]["name"], "id": "mine", "session": "sess-A"},
                {"host": hosts[1]["name"], "id": "other", "session": "sess-B"}]
        parser = self.mod.build_parser()
        last = parser.parse_args(["kill", "--last", "--json"])
        explicit = parser.parse_args(["kill", "mine"])
        with mock.patch.dict(os.environ, {}, clear=True), \
                mock.patch.object(self.mod, "index_entries", return_value=jobs), \
                mock.patch.object(self.mod, "_kill_job_remote", return_value=(0, "ok", "")) as kill, \
                mock.patch("builtins.print") as output:
            with self.assertRaises(SystemExit) as exc:
                self.mod.cmd_kill(last, hosts)
            self.assertNotEqual(exc.exception.code, 0)
            self.assertIn("job_id", json.loads(output.call_args.args[0])["error"])
            kill.assert_not_called()
            # Read-only commands retain the last-job fallback in an ordinary shell.
            self.assertEqual(self.mod.resolve_job_ref(hosts, [], use_last=True)[1], "other")
            self.assertEqual(self.mod.cmd_kill(explicit, hosts), 0)
            kill.assert_called_once_with(hosts[0], "mine")
            kill.reset_mock()
            os.environ["FLEET_SESSION"] = "sess-C"
            with self.assertRaises(SystemExit):
                self.mod.cmd_kill(last, hosts)
            kill.assert_not_called()
            os.environ["FLEET_SESSION"] = "sess-A"
            self.assertEqual(self.mod.cmd_kill(last, hosts), 0)
            kill.assert_called_once_with(hosts[0], "mine")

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

    def test_pick_names_a_blocked_local_ssh_instead_of_offline(self):
        hosts = self.mod.EXAMPLE_HOSTS
        blocked = [
            {"name": h["name"], "reachable": False, "error": f"{self.mod.SSH_BLOCKED_NOTE}: retry outside sandbox"}
            for h in hosts
        ]
        with mock.patch.object(self.mod, "probe_all", return_value=blocked):
            winner, _, reason = self.mod.pick_best_host(hosts, needs=[])
        self.assertIsNone(winner)
        self.assertIn("sandbox", reason)
        self.assertIn("not offline", reason)

        mixed = [dict(blocked[0]), {"name": hosts[1]["name"], "reachable": False, "error": "timeout"}]
        with mock.patch.object(self.mod, "probe_all", return_value=mixed):
            _, _, reason2 = self.mod.pick_best_host(hosts, needs=[])
        self.assertIn("ssh blocked locally", reason2)
        self.assertIn("offline", reason2)

    def test_mac_path_pattern(self):
        hit = self.mod.MAC_PATH_RE.search
        self.assertTrue(hit("bash /Users/alice/fleet-work/x.sh"))
        self.assertTrue(hit("docker run -v /Users/alice/fleet-work:/fw alpine true"))
        self.assertTrue(hit('cat "/Users/alice/a/b.log"'))
        self.assertFalse(hit("ls ~/fleet-work && echo $HOME/Users/x/"))
        self.assertFalse(hit("grep -r /UsersGuide/ docs"))

    def test_unknown_args_message_suggests_the_closest_flag(self):
        parser = self.mod.build_parser()
        pull = parser.parse_known_args(["pull", "job"])[0]._subparsers["pull"]
        msg = self.mod.unknown_args_message(pull, ["--too", "dir"])
        self.assertIn("did you mean --to", msg)
        self.assertIn("usage: fleet pull", msg)

    def test_parse_docker_df(self):
        rows = self.mod.parse_docker_df(
            "Images\t26.81GB\t21.37GB (79%)\nBuild Cache\t20.89GB\t14.79GB\nContainers\t749.6kB\t16.38kB (2%)\n"
        )
        self.assertEqual([r["type"] for r in rows], ["Images", "Build Cache", "Containers"])
        self.assertAlmostEqual(rows[0]["reclaimable_gb"], 21.37)
        self.assertAlmostEqual(rows[1]["reclaimable_gb"], 14.79)
        self.assertLess(rows[2]["reclaimable_gb"], 0.01)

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

    def test_sync_dir_name_separates_worktrees_of_different_projects(self):
        name = self.mod.sync_dir_name
        main = {"project": "app", "worktree": "", "toplevel": "/src/app"}
        self.assertEqual(name(Path("/src/app"), main), "app")
        linked = {"project": "app", "worktree": "wt", "toplevel": "/tmp/wt"}
        self.assertEqual(name(Path("/tmp/wt"), linked), "app-wt")
        # A worktree already named after the project keeps its name.
        named = {"project": "app", "worktree": "app-fix", "toplevel": "/tmp/app-fix"}
        self.assertEqual(name(Path("/tmp/app-fix"), named), "app-fix")
        # A subdirectory is synced under its own name.
        self.assertEqual(name(Path("/tmp/wt/cli"), linked), "cli")
        self.assertEqual(name(Path("/data/plain"), {"project": "plain", "worktree": "", "toplevel": ""}), "plain")


FAKE_SSH = r"""#!/bin/sh
# Test double for ssh: runs the "remote" command locally with HOME set to a per-host directory.
while [ $# -gt 0 ]; do
  case "$1" in
    -o) shift 2 ;;
    -*) shift ;;
    *) break ;;
  esac
done
host="$1"
shift
root="${FLEET_FAKE_ROOT:?}/$host"
if [ ! -d "$root" ]; then
  echo "ssh: Could not resolve hostname $host" >&2
  exit 255
fi
export HOME="$root"
cd "$HOME" || exit 255
exec /bin/sh -c "$*"
"""


class FleetIntegrationTests(unittest.TestCase):
    """End-to-end CLI tests against local fake workers (no network, no real SSH)."""

    program = "fleet"

    def setUp(self):
        self._td = tempfile.TemporaryDirectory()
        self.root = Path(self._td.name).resolve()
        self.fake = self.root / "workers"
        for name in ("w1", "w2"):
            (self.fake / name).mkdir(parents=True)
        shim = self.root / "fake-ssh"
        shim.write_text(FAKE_SSH, encoding="utf-8")
        shim.chmod(0o755)
        cfg = self.root / "hosts.json"
        cfg.write_text(json.dumps([
            {"name": "w1", "ssh": "w1", "primary": True, "os": "linux", "arch": "x86_64",
             "capabilities": ["linux"], "max_jobs": 1, "busy_cpu_pct": 100000.0,
             "min_free_ram_gb": 0.0, "min_free_disk_gb": 0.0, "overflow_priority": 1},
            {"name": "w2", "ssh": "w2", "os": "linux", "arch": "x86_64",
             "capabilities": ["linux"], "max_jobs": 1, "busy_cpu_pct": 100000.0,
             "min_free_ram_gb": 0.0, "min_free_disk_gb": 0.0, "overflow_priority": 2},
        ]), encoding="utf-8")
        env = {k: v for k, v in os.environ.items() if not k.startswith(("CLAUDE", "CODEX_", "ANTIGRAVITY_"))}
        env.update({
            "FLEET_CONFIG": str(cfg),
            "FLEET_SSH": str(shim),
            "FLEET_FAKE_ROOT": str(self.fake),
            "FLEET_STATE_DIR": str(self.root / "client-state"),
            "FLEET_CALLER": "test",
            "FLEET_SESSION": "sess-A",
            "NO_COLOR": "1",
        })
        self.env = env

    def tearDown(self):
        for name in ("w1", "w2"):
            jobs_dir = self.fake / name / ".local/state/fleet/jobs"
            for jf in jobs_dir.glob("*.json") if jobs_dir.is_dir() else []:
                self.fleet("kill", name, jf.stem)
        self._td.cleanup()

    def fleet(self, *args, env=None, cwd=None, timeout=60):
        return subprocess.run(
            [sys.executable, str(CLI_PATH), *args],
            capture_output=True, text=True, env=env or self.env, cwd=cwd or str(self.root), timeout=timeout,
        )

    def state(self, host):
        return self.fake / host / ".local/state/fleet"

    def history(self, host):
        hist = self.state(host) / "history.jsonl"
        if not hist.is_file():
            return []
        return [json.loads(line) for line in hist.read_text().splitlines() if line.strip()]

    def start_bg(self, host, cmd, *extra):
        r = self.fleet("run", "--host", host, "--bg", "--json", *extra, "--", cmd)
        self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
        return json.loads(r.stdout)["job_id"]

    def make_repo(self):
        repo = self.root / "proj"
        repo.mkdir()
        git = ["git", "-C", str(repo), "-c", "user.email=t@example.com", "-c", "user.name=t"]
        subprocess.run(["git", "init", "-q", str(repo)], check=True)
        (repo / "a.txt").write_text("alpha\n")
        (repo / "b.txt").write_text("beta\n")
        (repo / ".env").write_text("SECRET=1\n")
        subprocess.run([*git, "add", "a.txt", "b.txt"], check=True)
        subprocess.run([*git, "commit", "-q", "-m", "init"], check=True)
        return repo

    def test_foreground_run_streams_output_and_returns_exit_code(self):
        r = self.fleet("run", "--host", "w1", "--", "echo hello; echo oops >&2; exit 3")
        self.assertEqual(r.returncode, 3, r.stderr)
        self.assertIn("hello", r.stdout)
        self.assertIn("oops", r.stdout)
        self.assertIn("exit=3", r.stderr)
        hist = self.history("w1")
        self.assertEqual(len(hist), 1)
        self.assertEqual(hist[0]["exit_code"], 3)
        self.assertEqual(hist[0]["caller"], "test")
        self.assertEqual(hist[0]["session"], "sess-A")
        self.assertEqual(list((self.state("w1") / "jobs").glob("*")), [])

    def test_foreground_json_and_tail_modes(self):
        r = self.fleet("run", "--host", "w1", "--json", "--", "echo a; echo b; echo c")
        self.assertEqual(r.returncode, 0, r.stderr)
        data = json.loads(r.stdout)
        self.assertEqual((data["status"], data["exit_code"], data["host"]), ("finished", 0, "w1"))
        self.assertEqual(data["tail"].splitlines(), ["a", "b", "c"])
        self.assertNotIn("artifacts", data["job"])

        r2 = self.fleet("run", "--host", "w1", "--tail", "1", "--", "echo first; echo last")
        self.assertEqual(r2.returncode, 0, r2.stderr)
        self.assertEqual(r2.stdout.strip(), "last")

    def test_default_host_is_auto(self):
        r = self.fleet("run", "--quiet", "--", "echo auto-ok")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("auto-ok", r.stdout)

    def test_background_run_and_wait_without_host(self):
        job_id = self.start_bg("w2", "sleep 1; echo finished-marker")
        r = self.fleet("wait", job_id, "--json")
        self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
        data = json.loads(r.stdout)
        self.assertEqual((data["status"], data["exit_code"], data["host"]), ("finished", 0, "w2"))
        self.assertIn("finished-marker", data["tail"])
        self.assertIn("duration_s", data)

        # A job launched elsewhere is located by scanning hosts when the local index has no record.
        other = dict(self.env, FLEET_STATE_DIR=str(self.root / "other-client"))
        r2 = self.fleet("wait", job_id, "--json", env=other)
        self.assertEqual(json.loads(r2.stdout)["host"], "w2")
        r3 = self.fleet("logs", "--last")
        self.assertIn("finished-marker", r3.stdout)

    def test_wait_timeout_reports_elapsed_and_tail_then_kill(self):
        job_id = self.start_bg("w1", "echo started; sleep 60")
        r = self.fleet("wait", job_id, "--timeout", "2", "--json")
        self.assertEqual(r.returncode, 124, r.stderr + r.stdout)
        data = json.loads(r.stdout)
        self.assertEqual(data["status"], "timeout")
        self.assertIsInstance(data["elapsed_s"], int)
        self.assertIn("started", data["tail"])

        k = self.fleet("kill", job_id, "--json")
        self.assertEqual(k.returncode, 0, k.stderr + k.stdout)
        done = self.fleet("wait", job_id, "--json")
        self.assertNotEqual(json.loads(done.stdout)["exit_code"], 0)
        self.assertEqual(list((self.state("w1") / "jobs").glob("*.json")), [])

    def test_killed_client_detaches_and_job_keeps_running(self):
        import signal as _signal
        proc = subprocess.Popen(
            [sys.executable, str(CLI_PATH), "run", "--host", "w1", "--", "echo early; sleep 3; echo late"],
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=self.env, cwd=str(self.root),
        )
        time.sleep(1.5)
        proc.send_signal(_signal.SIGTERM)
        out, err = proc.communicate(timeout=20)
        self.assertEqual(proc.returncode, 128 + _signal.SIGTERM, err)
        self.assertIn("detached", err)
        self.assertIn("early", out)
        self.assertNotIn("late", out)

        r = self.fleet("wait", "--last", "--json")
        data = json.loads(r.stdout)
        self.assertEqual((data["status"], data["exit_code"]), ("finished", 0))
        self.assertIn("late", data["tail"])

    def test_interrupt_stops_the_remote_job(self):
        import signal as _signal
        proc = subprocess.Popen(
            [sys.executable, str(CLI_PATH), "run", "--host", "w1", "--", "echo early; sleep 60"],
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=self.env, cwd=str(self.root),
        )
        time.sleep(1.5)
        proc.send_signal(_signal.SIGINT)
        _, err = proc.communicate(timeout=30)
        self.assertEqual(proc.returncode, 130, err)
        self.assertIn("killed", err)
        self.assertEqual(list((self.state("w1") / "jobs").glob("*.json")), [])
        self.assertNotEqual(self.history("w1")[-1]["exit_code"], 0)

    def test_exclusive_lock_blocks_other_jobs(self):
        job_id = self.start_bg("w1", "sleep 30", "--exclusive", "--force")
        r = self.fleet("run", "--host", "w1", "--json", "--", "echo nope")
        self.assertEqual(r.returncode, 75, r.stderr + r.stdout)
        self.assertEqual(json.loads(r.stdout)["status"], "busy")
        # With --host auto the run moves to the free host instead of failing.
        r2 = self.fleet("run", "--host", "auto", "--json", "--", "echo moved")
        self.assertEqual(r2.returncode, 0, r2.stderr + r2.stdout)
        self.assertEqual(json.loads(r2.stdout)["host"], "w2")
        self.fleet("kill", job_id)

    def test_auto_falls_back_when_admission_is_lost_in_a_race(self):
        cmd = [sys.executable, str(CLI_PATH), "run", "--host", "auto", "--json", "--", "sleep 3; echo raced"]
        procs = [
            subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                             env=self.env, cwd=str(self.root))
            for _ in range(2)
        ]
        results = [p.communicate(timeout=60) for p in procs]
        for p, (out, err) in zip(procs, results):
            self.assertEqual(p.returncode, 0, err + out)
        self.assertEqual(sorted(json.loads(out)["host"] for out, _ in results), ["w1", "w2"])

    def test_run_sync_copies_git_tree_and_prunes_deleted_files(self):
        repo = self.make_repo()
        r = self.fleet("run", "--host", "w1", "--sync", str(repo), "--quiet", "--",
                       "cat a.txt; ls -A | sort | tr '\\n' ' '; echo built > build.out")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("alpha", r.stdout)
        self.assertIn("a.txt b.txt", r.stdout)
        self.assertNotIn(".env", r.stdout)
        self.assertNotIn(".git", r.stdout)
        work = self.fake / "w1" / "fleet-work" / "proj"
        self.assertTrue((work / "build.out").is_file())

        (repo / "b.txt").unlink()
        (repo / "c.txt").write_text("gamma\n")
        r2 = self.fleet("run", "--host", "w1", "--sync", str(repo), "--quiet", "--", "ls | sort | tr '\\n' ' '")
        self.assertEqual(r2.returncode, 0, r2.stderr)
        self.assertEqual(r2.stdout.split(), ["a.txt", "build.out", "c.txt"])
        self.assertEqual(self.history("w1")[-1]["project"], "proj")

    def test_auto_prefers_host_with_warm_project_copy(self):
        repo = self.make_repo()
        first = self.fleet("run", "--host", "w2", "--sync", str(repo), "--json", "--", "true")
        self.assertEqual(first.returncode, 0, first.stderr + first.stdout)
        second = self.fleet("run", "--sync", str(repo), "--json", "--", "true")
        self.assertEqual(json.loads(second.stdout)["host"], "w2")

    def test_sync_env_opt_in_is_limited_to_dotenv_files(self):
        repo = self.make_repo()
        samples = (".env.local", ".envrc", ".env-dev", "private.key")
        for name in samples:
            (repo / name).write_text("dummy\n")
        # Ensure the test exercises fleet's filters even when Git ignores dotenv files globally.
        subprocess.run(["git", "-C", str(repo), "add", "-f", ".env", *samples], check=True)
        for include in (None, False, True):
            with self.subTest(include=include):
                expected = {"a.txt", "b.txt"}
                if include is not None:
                    (repo / ".fleet.json").write_text(json.dumps({"sync": {"include_env": include}}))
                    expected.add(".fleet.json")
                if include:
                    expected.update({".env", ".env.local"})
                r = self.fleet("run", "--host", "w1", "--sync", str(repo), "--dry-run", "--json", "--", "true")
                self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
                plan = json.loads(r.stdout)
                self.assertEqual(set(plan["sync"]["files"]), expected)
                if include is None:
                    self.assertFalse(plan["dirty"])
                # Direct sync uses rsync filters instead of the Git file list.
                flags = ["--include-env"] if include else []
                raw = self.fleet("sync", str(repo), "w1", "--dry-run", "--json", *flags)
                self.assertEqual(raw.returncode, 0, raw.stderr + raw.stdout)
                self.assertEqual(set(json.loads(raw.stdout)["files"]), expected)

    def test_profile_rejects_non_boolean_include_env_before_sync(self):
        repo = self.make_repo()
        for value in ("false", "true", 1, None):
            with self.subTest(value=value):
                (repo / ".fleet.json").write_text(json.dumps({"sync": {"include_env": value}}))
                r = self.fleet("run", "--host", "w1", "--sync", str(repo), "--dry-run", "--json", "--", "true")
                self.assertNotEqual(r.returncode, 0)
                error = json.loads(r.stdout)
                self.assertEqual(error["stage"], "validate")
                self.assertIn("sync.include_env", error["error"])

    def test_profile_env_setup_and_isolated_ref(self):
        repo = self.make_repo()
        (repo / ".fleet.json").write_text(json.dumps({
            "env": {"FOO": "bar baz"},
            "setup": "echo prepared > setup.marker",
            "cache": True,
        }))
        r = self.fleet("run", "--host", "w1", "--sync", str(repo), "--quiet", "--",
                       'echo "$FOO"; cat setup.marker; echo "$UV_CACHE_DIR"')
        self.assertEqual(r.returncode, 0, r.stderr)
        lines = r.stdout.splitlines()
        self.assertEqual(lines[:2], ["bar baz", "prepared"])
        self.assertTrue(lines[2].endswith("/fleet-cache/uv"), lines)

        (repo / "a.txt").write_text("uncommitted\n")
        r2 = self.fleet("run", "--host", "w1", "--sync", str(repo), "--ref", "HEAD", "--no-profile",
                        "--quiet", "--", "cat a.txt; pwd")
        self.assertEqual(r2.returncode, 0, r2.stderr)
        self.assertIn("alpha", r2.stdout)
        self.assertRegex(r2.stdout, r"fleet-work/proj-\d{6}-[0-9a-f]{4}")

    def test_pull_after_run_and_by_job_id(self):
        dest = self.root / "artifacts"
        r = self.fleet("run", "--host", "w1", "--json", "--pull", str(dest), "--",
                       'echo payload > "$FLEET_OUT/report.txt"')
        self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
        data = json.loads(r.stdout)
        self.assertEqual(data["artifacts_count"], 1)
        pulled = Path(data["pulled"])
        self.assertEqual((pulled / "report.txt").read_text(), "payload\n")

        r2 = self.fleet("pull", data["job_id"], str(dest), "--json")
        self.assertEqual(r2.returncode, 0, r2.stderr + r2.stdout)
        self.assertTrue(json.loads(r2.stdout)["reused"])

    def test_exec_is_untracked_and_times_out(self):
        r = self.fleet("exec", "--host", "w1", "--", "echo light; exit 4")
        self.assertEqual(r.returncode, 4, r.stderr)
        self.assertEqual(r.stdout.strip(), "light")
        self.assertEqual(self.history("w1"), [])
        self.assertFalse((self.state("w1") / "logs").exists())

        t0 = time.monotonic()
        r2 = self.fleet("exec", "--host", "w1", "--timeout", "1", "--", "sleep 20")
        self.assertEqual(r2.returncode, 124, r2.stderr)
        self.assertLess(time.monotonic() - t0, 10)

        piped = subprocess.run(
            [sys.executable, str(CLI_PATH), "exec", "--host", "w1", "--stdin", "--", "cat"],
            input="from-stdin\n", capture_output=True, text=True, env=self.env, cwd=str(self.root), timeout=30,
        )
        self.assertEqual(piped.stdout, "from-stdin\n")

    def test_logs_grep_follow_and_status_history(self):
        r = self.fleet("run", "--host", "w1", "--json", "--", "echo PASS one; echo FAIL two; echo PASS three")
        job_id = json.loads(r.stdout)["job_id"]
        g = self.fleet("logs", job_id, "--grep", "^PASS")
        self.assertEqual(g.stdout.splitlines(), ["PASS one", "PASS three"])
        f = self.fleet("logs", "w1", job_id, "-f", "-n", "2")
        self.assertEqual(f.returncode, 0, f.stderr)
        self.assertEqual(f.stdout.splitlines(), ["FAIL two", "PASS three"])

        st = self.fleet("status", "--json", "--history", "5")
        hosts = {h["name"]: h for h in json.loads(st.stdout)["hosts"]}
        self.assertEqual([j["id"] for j in hosts["w1"]["history"]], [job_id])
        self.assertEqual(hosts["w1"]["history"][0]["host"], "w1")

        other = dict(self.env, FLEET_SESSION="sess-B")
        mine = json.loads(self.fleet("jobs", "--mine", "--history", "5", "--json").stdout)
        theirs = json.loads(self.fleet("jobs", "--mine", "--history", "5", "--json", env=other).stdout)
        self.assertEqual(len(mine["hosts"][0]["history"]), 1)
        self.assertEqual(len(theirs["hosts"][0]["history"]), 0)

    def test_gc_is_dry_run_by_default_and_spares_active_jobs(self):
        self.fleet("run", "--host", "w1", "--quiet", "--", 'echo x > "$FLEET_OUT/a.txt"')
        iso = self.fake / "w1" / "fleet-work" / "proj-120000-abcd"
        keep = self.fake / "w1" / "fleet-work" / "proj"
        iso.mkdir(parents=True)
        keep.mkdir(parents=True)
        active = self.start_bg("w1", "sleep 30", "--force")
        time.sleep(0.5)

        dry = self.fleet("gc", "w1", "--older-than", "0", "--json")
        row = json.loads(dry.stdout)["hosts"][0]
        self.assertGreaterEqual(row["logs"], 1)
        self.assertEqual([w["path"] for w in row["work_dirs"]], ["~/fleet-work/proj-120000-abcd"])
        self.assertTrue(iso.is_dir())

        applied = self.fleet("gc", "w1", "--older-than", "0", "--apply", "--json")
        self.assertEqual(applied.returncode, 0, applied.stderr)
        self.assertFalse(iso.exists())
        self.assertTrue(keep.is_dir())
        logs = sorted(p.name for p in (self.state("w1") / "logs").iterdir())
        self.assertEqual(logs, [f"{active}.log", f"{active}.run.sh"])
        self.fleet("kill", active)

    def test_job_command_gets_default_signal_handlers(self):
        # The detached runner ignores SIGINT; a job that signals itself must still be stopped by it.
        r = self.fleet("run", "--host", "w1", "--quiet", "--", "sh -c 'kill -INT $$; sleep 1; echo survived'")
        self.assertEqual(r.returncode, 130, r.stderr + r.stdout)
        self.assertNotIn("survived", r.stdout)

    def test_timeout_stops_the_job_with_exit_124(self):
        t0 = time.monotonic()
        r = self.fleet("run", "--host", "w1", "--timeout", "1", "--json", "--", "echo started; sleep 60; echo late")
        self.assertEqual(r.returncode, 124, r.stderr + r.stdout)
        self.assertLess(time.monotonic() - t0, 25)
        data = json.loads(r.stdout)
        self.assertTrue(data["timed_out"])
        self.assertEqual(data["job"]["timeout_s"], 1)
        self.assertIn("started", data["tail"])
        self.assertIn("timeout", data["tail"])
        self.assertNotIn("late", data["tail"])
        self.assertEqual(list((self.state("w1") / "jobs").glob("*")), [])

        ok = self.fleet("run", "--host", "w1", "--timeout", "30", "--json", "--", "echo quick")
        self.assertEqual(ok.returncode, 0, ok.stderr + ok.stdout)
        self.assertNotIn("timed_out", json.loads(ok.stdout))

    def test_profile_timeout_applies_and_flag_overrides_it(self):
        repo = self.make_repo()
        (repo / ".fleet.json").write_text(json.dumps({"timeout": 1}))
        r = self.fleet("run", "--host", "w1", "--sync", str(repo), "--json", "--", "sleep 60")
        self.assertEqual(r.returncode, 124, r.stderr + r.stdout)
        r2 = self.fleet("run", "--host", "w1", "--sync", str(repo), "--timeout", "0", "--json", "--", "sleep 2; echo done")
        self.assertEqual(r2.returncode, 0, r2.stderr + r2.stdout)

        (repo / ".fleet.json").write_text(json.dumps({"timeout": "soon"}))
        bad = self.fleet("run", "--host", "w1", "--sync", str(repo), "--json", "--", "true")
        self.assertEqual(bad.returncode, 1)
        self.assertIn("timeout", json.loads(bad.stdout)["error"])

    def test_isolated_copy_is_removed_after_success_and_kept_after_failure(self):
        repo = self.make_repo()
        work = self.fake / "w1" / "fleet-work"
        r = self.fleet("run", "--host", "w1", "--sync", str(repo), "--isolated", "--",
                       'pwd; echo "wd=$FLEET_WORK_DIR"')
        self.assertEqual(r.returncode, 0, r.stderr)
        cwd_line, wd_line = r.stdout.splitlines()[:2]
        self.assertTrue(cwd_line.startswith(str(work) + "/proj-"), cwd_line)
        self.assertEqual(wd_line, f"wd={cwd_line}")
        self.assertIn("one-off copy removed", r.stderr)
        for _ in range(40):
            if not list(work.glob("proj-*")):
                break
            time.sleep(0.1)
        self.assertEqual(list(work.glob("proj-*")), [])

        failed = self.fleet("run", "--host", "w1", "--sync", str(repo), "--isolated", "--", "exit 3")
        self.assertEqual(failed.returncode, 3, failed.stderr)
        self.assertIn("kept for inspection", failed.stderr)
        self.assertEqual(len(list(work.glob("proj-*"))), 1)

        kept = self.fleet("run", "--host", "w1", "--sync", str(repo), "--isolated", "--keep", "--quiet", "--", "true")
        self.assertEqual(kept.returncode, 0, kept.stderr)
        time.sleep(0.5)
        self.assertEqual(len(list(work.glob("proj-*"))), 2)

        shared = self.fleet("run", "--host", "w1", "--sync", str(repo), "--quiet", "--", "true")
        self.assertEqual(shared.returncode, 0, shared.stderr)
        time.sleep(0.5)
        self.assertTrue((work / "proj").is_dir())

    def test_json_reports_absolute_worker_paths(self):
        home = str(self.fake / "w1")
        bg = self.fleet("run", "--host", "w1", "--bg", "--json", "--", "true")
        data = json.loads(bg.stdout)
        for key in ("log", "out_dir", "result"):
            self.assertTrue(data[key].startswith(home + "/.local/state/fleet/"), data[key])
        self.fleet("wait", data["job_id"])

        repo = self.make_repo()
        sy = json.loads(self.fleet("sync", str(repo), "w1", "--json").stdout)
        self.assertEqual(sy["remote"], f"{home}/fleet-work/proj")
        run = json.loads(self.fleet("run", "--host", "w1", "--sync", str(repo), "--json", "--", "true").stdout)
        self.assertEqual(run["job"]["cwd"], f"{home}/fleet-work/proj")

    def test_mac_path_is_rejected_on_a_linux_host(self):
        r = self.fleet("run", "--host", "w1", "--json", "--", "echo /Users/alice/fleet-work/x.sh")
        self.assertEqual(r.returncode, 2, r.stderr + r.stdout)
        self.assertIn("macOS path", json.loads(r.stdout)["error"])
        self.assertEqual(self.history("w1"), [])
        ok = self.fleet("run", "--host", "w1", "--allow-mac-paths", "--quiet", "--", "echo /Users/alice/fleet-work/x.sh")
        self.assertEqual(ok.returncode, 0, ok.stderr)
        self.assertIn("/Users/alice/fleet-work/x.sh", ok.stdout)

    def test_flag_aliases_and_unknown_flag_hint(self):
        dest = self.root / "artifacts"
        r = self.fleet("run", "--host", "w1", "--json", "--", 'echo payload > "$FLEET_OUT/report.txt"')
        job_id = json.loads(r.stdout)["job_id"]
        for flag in ("--to", "--out"):
            p = self.fleet("pull", job_id, flag, str(dest), "--json")
            self.assertEqual(p.returncode, 0, p.stderr + p.stdout)
            self.assertTrue(json.loads(p.stdout)["dest"].startswith(str(dest)))

        jobs = self.fleet("jobs", "--host", "w1", "--limit", "5", "--json")
        self.assertEqual(jobs.returncode, 0, jobs.stderr)
        rows = json.loads(jobs.stdout)["hosts"]
        self.assertEqual([h["host"] for h in rows], ["w1"])
        self.assertEqual(len(rows[0]["history"]), 1)
        st = self.fleet("status", "--host", "w2", "--json")
        self.assertEqual([h["name"] for h in json.loads(st.stdout)["hosts"]], ["w2"])

        bad = self.fleet("pull", job_id, "--too", str(dest))
        self.assertEqual(bad.returncode, 2)
        self.assertIn("did you mean --to", bad.stderr)
        self.assertIn(f"usage: {self.program} pull", bad.stderr)

    def test_blocked_local_ssh_is_not_reported_as_offline(self):
        shim = self.root / "blocked-ssh"
        shim.write_text('#!/bin/sh\necho "ssh: connect to host x port 22: Operation not permitted" >&2\nexit 255\n')
        shim.chmod(0o755)
        env = dict(self.env, FLEET_SSH=str(shim))
        r = self.fleet("run", "--", "true", env=env)
        self.assertEqual(r.returncode, 1, r.stderr)
        self.assertIn("sandbox blocks ssh", r.stderr)
        self.assertNotIn("w1: offline", r.stderr)

    def test_closed_output_pipe_leaves_no_traceback(self):
        cmd = (
            f"{sys.executable} {CLI_PATH} run --host w1 --quiet -- "
            "'i=0; while [ $i -lt 3000 ]; do echo line-$i; i=$((i+1)); done; sleep 1; echo tail' | head -n 1"
        )
        r = subprocess.run(["/bin/sh", "-c", cmd], capture_output=True, text=True, env=self.env,
                           cwd=str(self.root), timeout=60)
        self.assertEqual(r.stdout.strip(), "line-0")
        self.assertNotIn("Traceback", r.stderr)
        self.assertNotIn("Exception ignored", r.stderr)

    def test_result_records_commit_and_uncommitted_state(self):
        repo = self.make_repo()
        head = subprocess.run(["git", "-C", str(repo), "rev-parse", "HEAD"],
                              capture_output=True, text=True, check=True).stdout.strip()
        # The untracked .env is a secret that sync does not copy: the copy still matches the commit.
        clean = json.loads(self.fleet("run", "--host", "w1", "--sync", str(repo), "--json", "--", "true").stdout)
        self.assertEqual((clean["commit"], clean["dirty"]), (head, False))
        self.assertEqual(self.history("w1")[-1]["commit"], head)

        (repo / "a.txt").write_text("edited\n")
        dirty = json.loads(self.fleet("run", "--host", "w1", "--sync", str(repo), "--json", "--", "true").stdout)
        self.assertEqual((dirty["commit"], dirty["dirty"]), (head, True))
        self.assertTrue(dirty["job"]["dirty"])

        ref = json.loads(self.fleet("run", "--host", "w1", "--sync", str(repo), "--ref", "HEAD",
                                    "--json", "--", "cat a.txt").stdout)
        self.assertEqual((ref["commit"], ref["dirty"]), (head, False))
        self.assertIn("alpha", ref["tail"])

        plain = json.loads(self.fleet("run", "--host", "w1", "--json", "--", "true").stdout)
        self.assertNotIn("commit", plain)

    def test_json_names_the_failed_stage(self):
        repo = self.make_repo()
        failed = self.fleet("run", "--host", "w1", "--sync", str(repo), "--json", "--", "exit 3")
        data = json.loads(failed.stdout)
        self.assertEqual((failed.returncode, data["stage"], data["status"]), (3, "run", "finished"))
        ok = json.loads(self.fleet("run", "--host", "w1", "--json", "--", "true").stdout)
        self.assertNotIn("stage", ok)

        (repo / ".fleet.json").write_text(json.dumps({"setup": "echo preparing; exit 7"}))
        setup = self.fleet("run", "--host", "w1", "--sync", str(repo), "--json", "--", "echo job-ran")
        data = json.loads(setup.stdout)
        self.assertEqual((setup.returncode, data["stage"]), (7, "setup"))
        self.assertNotIn("job-ran", data["tail"])
        self.assertEqual(self.history("w1")[-1]["failed_stage"], "setup")
        self.assertEqual(list((self.state("w1") / "jobs").glob("*.setupfail")), [])
        human = self.fleet("run", "--host", "w1", "--sync", str(repo), "--tail", "5", "--", "echo job-ran")
        self.assertIn("`setup` command failed", human.stderr)
        (repo / ".fleet.json").unlink()

        bad_rsync = self.root / "bad-rsync"
        bad_rsync.write_text("#!/bin/sh\necho 'rsync: connection unexpectedly closed' >&2\nexit 12\n")
        bad_rsync.chmod(0o755)
        sync = self.fleet("run", "--host", "w1", "--sync", str(repo), "--json", "--", "true",
                          env={**self.env, "FLEET_RSYNC": str(bad_rsync)})
        data = json.loads(sync.stdout)
        self.assertEqual((data["ok"], data["stage"], data["rsync_exit"]), (False, "sync", 12))

        (self.fake / "w1").rename(self.fake / "w1-off")
        (self.fake / "w2").rename(self.fake / "w2-off")
        try:
            sel = self.fleet("run", "--json", "--", "true")
            self.assertEqual(json.loads(sel.stdout)["stage"], "select")
        finally:
            (self.fake / "w1-off").rename(self.fake / "w1")
            (self.fake / "w2-off").rename(self.fake / "w2")
        val = self.fleet("run", "--host", "w1", "--json", "--ref", "HEAD", "--", "true")
        self.assertEqual(json.loads(val.stdout)["stage"], "validate")

    def test_run_dry_run_shows_the_plan_and_starts_nothing(self):
        repo = self.make_repo()
        (repo / ".fleet.json").write_text(json.dumps({"setup": "echo prep", "env": {"FOO": "secret-value"}}))
        r = self.fleet("run", "--host", "w1", "--sync", str(repo), "--dry-run", "--json", "--", "make test")
        self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
        plan = json.loads(r.stdout)
        self.assertTrue(plan["dry_run"])
        self.assertEqual((plan["host"], plan["cmd"], plan["setup"], plan["env"]), ("w1", "make test", "echo prep", ["FOO"]))
        self.assertNotIn("secret-value", r.stdout)
        self.assertEqual(plan["cwd"], "~/fleet-work/proj")
        self.assertFalse(plan["sync"]["remote_exists"])
        self.assertEqual(sorted(plan["sync"]["files"]), [".fleet.json", "a.txt", "b.txt"])
        self.assertEqual(len(plan["commit"]), 40)
        self.assertTrue(plan["dirty"])
        self.assertFalse((self.fake / "w1" / "fleet-work").exists())
        self.assertEqual(self.history("w1"), [])
        self.assertFalse((self.state("w1") / "jobs").exists())

        real = self.fleet("run", "--host", "w1", "--sync", str(repo), "--quiet", "--", "true")
        self.assertEqual(real.returncode, 0, real.stderr)
        (repo / "b.txt").write_text("changed\n")
        again = self.fleet("run", "--host", "w1", "--sync", str(repo), "--dry-run", "--", "make test")
        self.assertEqual(again.returncode, 0, again.stderr)
        self.assertIn("to copy:  1 file(s)", again.stdout)
        self.assertIn("b.txt", again.stdout)
        self.assertNotIn("a.txt", again.stdout)
        self.assertEqual((self.fake / "w1" / "fleet-work" / "proj" / "b.txt").read_text(), "beta\n")
        self.assertEqual(len(self.history("w1")), 1)

        auto = json.loads(self.fleet("run", "--dry-run", "--json", "--", "true").stdout)
        self.assertEqual((auto["host"], auto["sync"]), ("w1", None))

    def test_doctor_checks_the_local_rsync(self):
        ok = json.loads(self.fleet("doctor", "--json").stdout)
        self.assertTrue(ok["client"]["rsync"]["ok"], ok["client"])
        self.assertIn("rsync", ok["tools"])
        self.assertNotIn("rsync", ok["drift"])

        old_rsync = self.root / "old-rsync"
        old_rsync.write_text(
            "#!/bin/sh\n"
            'case "$*" in\n'
            '  --version) echo "rsync  version 2.0.0"; exit 0 ;;\n'
            '  *--from0*) echo "rsync: --from0: unknown option" >&2; exit 1 ;;\n'
            "esac\nexit 0\n"
        )
        old_rsync.chmod(0o755)
        bad = self.fleet("doctor", env={**self.env, "FLEET_RSYNC": str(old_rsync)})
        self.assertEqual(bad.returncode, 0, bad.stderr)
        self.assertIn("Local rsync: rsync version 2.0.0", bad.stdout)
        self.assertIn("FAILED", bad.stdout)
        self.assertIn("unknown option", bad.stdout)

    def test_toolchain_status_and_apply(self):
        tc = self.root / "mise.toml"
        tc.write_text('# Managed by `fleet toolchain`\n[tools]\nnode = "22.23.5"\njq = "1.8.1"\n')
        # A minimal PATH: a real mise on the machine that runs the tests must not leak into the fake workers.
        env = {**self.env, "FLEET_TOOLCHAIN": str(tc), "PATH": "/usr/bin:/bin:/usr/sbin:/sbin"}
        # A fake mise: `install` records the tools of the config, `ls --missing` lists the rest.
        fake_mise = (
            "#!/bin/sh\n"
            'CFG="$HOME/.config/mise/config.toml"; DONE="$HOME/.mise-installed"\n'
            'case "$1" in\n'
            '  --version) echo "2026.12.0 test" ;;\n'
            '  install) cp "$CFG" "$DONE" ;;\n'
            "  reshim) : ;;\n"
            "  ls)\n"
            '    grep " = " "$CFG" | tr -d \'"\' | while read -r name _ ver; do\n'
            '      if [ "$2" = "--missing" ]; then\n'
            '        grep -q "^$name = " "$DONE" 2>/dev/null || echo "$name $ver (missing)"\n'
            '      else echo "$name $ver"; fi\n'
            "    done ;;\n"
            "esac\n"
        )
        bin_dir = self.fake / "w1" / ".local/bin"
        bin_dir.mkdir(parents=True)
        (bin_dir / "mise").write_text(fake_mise)
        (bin_dir / "mise").chmod(0o755)

        st = self.fleet("toolchain", "status", "--json", env=env)
        self.assertEqual(st.returncode, 1, st.stderr + st.stdout)
        rows = {r["name"]: r for r in json.loads(st.stdout)["hosts"]}
        self.assertEqual((rows["w1"]["config"], rows["w1"]["in_sync"]), ("missing", False))
        self.assertIsNone(rows["w2"]["mise"])

        need_host = self.fleet("toolchain", "apply", env=env)
        self.assertEqual(need_host.returncode, 2)

        ap = self.fleet("toolchain", "apply", "w1", "--json", env=env)
        self.assertEqual(ap.returncode, 0, ap.stderr + ap.stdout)
        res = json.loads(ap.stdout)
        self.assertTrue(res["ok"])
        self.assertTrue(res["hosts"][0]["status"]["in_sync"])
        self.assertEqual((self.fake / "w1" / ".config/mise/config.toml").read_text(), tc.read_text())
        self.assertEqual(self.history("w1")[-1]["label"], "toolchain")

        tc.write_text(tc.read_text() + 'gh = "2.106.1"\n')
        drift = json.loads(self.fleet("toolchain", "status", "w1", "--json", env=env).stdout)["hosts"][0]
        self.assertEqual((drift["config"], drift["in_sync"]), ("outdated", False))
        human = self.fleet("toolchain", "status", "w1", env=env)
        self.assertIn("config outdated", human.stdout)

        cfg2 = self.fake / "w2" / ".config/mise"
        cfg2.mkdir(parents=True)
        (cfg2 / "config.toml").write_text('[tools]\nnode = "20"\n')
        foreign = self.fleet("toolchain", "apply", "w2", "--json", env=env)
        self.assertEqual(foreign.returncode, 1)
        self.assertIn("not written by fleet", json.loads(foreign.stdout)["error"])
        self.assertEqual((cfg2 / "config.toml").read_text(), '[tools]\nnode = "20"\n')

    def test_hosts_catalog_and_unknown_host(self):
        md = self.fleet("hosts", "--md")
        self.assertIn("| `w1` |", md.stdout)
        bad = self.fleet("wait", "nope", "123456-x-abcd", "--json")
        self.assertEqual(bad.returncode, 1)
        self.assertIn("Unknown host", json.loads(bad.stdout)["error"])


if __name__ == "__main__":
    unittest.main()
