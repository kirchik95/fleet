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
import time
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
        self.assertIn("usage: fleet pull", bad.stderr)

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

    def test_hosts_catalog_and_unknown_host(self):
        md = self.fleet("hosts", "--md")
        self.assertIn("| `w1` |", md.stdout)
        bad = self.fleet("wait", "nope", "123456-x-abcd", "--json")
        self.assertEqual(bad.returncode, 1)
        self.assertIn("Unknown host", json.loads(bad.stdout)["error"])


if __name__ == "__main__":
    unittest.main()
