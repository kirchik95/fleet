"""Exercise the same fleet commands that agents and SwiftBar use. No real workers."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import time
import unittest

import test_fleet


class Compatibility(unittest.TestCase):
    def setUp(self):
        self.fixture = test_fleet.FleetIntegrationTests()
        self.fixture.setUp()
        self.addCleanup(self.fixture.tearDown)
        self.root = self.fixture.root
        self.bin = self.root / "bin"
        self.bin.mkdir()
        (self.bin / "fleet").symlink_to(CLI)
        self.env = {k:v for k,v in self.fixture.env.items()
                    if not k.startswith(("FLEET_", "CLAUDE", "ANTIGRAVITY_", "CODEX_", "OPENCODE",
                                         "PI_", "AGY_", "GEMINI_", "CURSOR_"))}
        self.env.update(HOME=str(self.root), PATH=f"{self.bin}:{os.environ['PATH']}",
                        DOCKER_HOST="unix:///nonexistent-fleet-next-test.sock",
                        FLEET_FAKE_ROOT=str(self.fixture.fake),
                        FLEET_SSH=self.fixture.env["FLEET_SSH"])
        self.catalog = self.root / ".config/fleet/hosts.json"
        self.catalog.parent.mkdir(parents=True)
        self.catalog.write_bytes(Path(self.fixture.env["FLEET_CONFIG"]).read_bytes())
        self.tool("mutagen", "exit 0")
        self.fixture.env = dict(self.env, FLEET_CONFIG=str(self.catalog),
                                FLEET_STATE_DIR=str(self.root / ".local/state/fleet"))

    def tool(self, name, script):
        dest = self.bin / name
        dest.write_text("#!/bin/sh\n" + script + "\n")
        dest.chmod(0o700)

    def cli(self, *args, code=0, env=None, raw=False):
        result = subprocess.run(["fleet", *args], env=env or self.env, cwd=self.root,
                                capture_output=True, text=True, timeout=14)
        self.assertEqual(result.returncode, code, result.stderr + result.stdout)
        return result.stdout if raw else json.loads(result.stdout)

    def test_all_python_command_and_option_spellings(self):
        # Asking for help after each option also exercises hidden aliases.
        parser = test_fleet.load_fleet_module().build_parser()
        commands = next(a.choices for a in parser._actions if isinstance(a, argparse._SubParsersAction))
        for name, command in commands.items():
            for action in command._actions:
                for flag in action.option_strings:
                    with self.subTest(command=name, flag=flag):
                        args = [name, flag]
                        if action.nargs != 0:
                            args.extend(["1"] * (action.nargs if isinstance(action.nargs, int) else 1))
                        if flag not in ("-h", "--help"):
                            args.append("--help")
                        self.assertIn("Usage:", self.cli(*args, raw=True))

    def test_missing_catalog_never_simulates_and_init_never_clobbers(self):
        self.catalog.unlink()
        error = self.cli("status", "--json", code=1)
        self.assertFalse(error["ok"])
        self.assertFalse((self.root / ".config/fleet-next").exists())
        self.assertTrue(self.cli("init", "--json")["ok"])
        initial = self.catalog.read_bytes()
        self.cli("init", "--json", code=1)
        self.assertEqual(initial, self.catalog.read_bytes())

    def test_skill_and_swiftbar(self):
        workers = self.cli("status", "--json", "--compact")["hosts"]
        self.assertEqual([row["name"] for row in workers], ["w1", "w2"])
        bar = self.cli("status", "--swiftbar", "--no-rex", raw=True)
        self.assertIn("w1", bar)
        self.assertNotIn("demo-", bar)
        project = self.fixture.make_repo()
        task = self.cli("run", "--host", "auto", "--sync", str(project), "--isolated",
                        "--bg", "--json", "--", 'echo WORKED; cp a.txt "$FLEET_OUT/a"')
        self.assertNotIn("simulated", task)
        ref = [task["host"], task["job_id"]]
        self.assertEqual(self.cli("wait", *ref, "--timeout", "8", "--json")["exit_code"], 0)
        self.assertIn("WORKED", self.cli("logs", *ref, "--grep", "WORKED", "-n", "40", raw=True))
        fetched = self.cli("pull", *ref, "--json")
        self.assertEqual((Path(fetched["dest"]) / "a").read_bytes(), (project / "a.txt").read_bytes())
        self.assertEqual(self.cli("exec", "--host", "w1", "--", "echo ok", raw=True), "ok\n")

    def test_lost_connection_is_distinct_from_a_command_exiting_255(self):
        task = self.cli("run", "--host", "w1", "--bg", "--json", "--", "exit 255")
        wait = ("wait", task["host"], task["job_id"], "--json")
        self.tool("offline", "echo 'unreachable' >&2; exit 255")
        offline = dict(self.env, FLEET_SSH=str(self.bin / "offline"))
        error = self.cli(*wait, "--timeout", "1", env=offline, code=1)
        self.assertEqual(error["stage"], "wait")
        self.assertIn("Lost connection", error["error"])
        self.assertNotIn("exit_code", error)
        result = self.cli(*wait, code=255)
        self.assertEqual((result["status"], result["exit_code"]), ("finished", 255))

    def test_gc_reports_incomplete_cleanup_per_worker(self):
        self.tool("gc-reply", r"printf 'FAILED\t0\t/tmp/fleet-work/demo\n'")
        env = dict(self.env, FLEET_SSH=str(self.bin / "gc-reply"))
        result = self.cli("gc", "w1", "--json", env=env)
        self.assertFalse(result["applied"])
        self.assertEqual(result["hosts"][0]["failed"], ["~/fleet-work/demo"])

    def test_build_output_opt_in_keeps_key_and_git_filters(self):
        project = self.fixture.make_repo()
        (project / "target").mkdir()
        (project / "target/output").write_text("binary")
        for item in (".env", ".envrc", ".env.local", "test.key", "test.pem", "test.p12"):
            (project / item).write_text("test data")
        for flags, env_files in [([], set()), (["--include-env"], {".env", ".env.local"})]:
            with self.subTest(flags=flags):
                result = self.cli("sync", str(project), "w1", "--isolated",
                                  "--no-default-excludes", *flags, "--json")
                files = {str(f.relative_to(Path(result["remote"])))
                         for f in Path(result["remote"]).rglob("*") if f.is_file()}
                self.assertEqual(files, {"a.txt", "b.txt", "target/output"} | env_files)

    def test_old_nonzero_exit_code_and_artifact_verification(self):
        self.env["FLEET_SESSION"] = self.fixture.env["FLEET_SESSION"] = "mixed"
        job = self.fixture.start_bg("w2", 'echo marker > "$FLEET_OUT/item"; exit 42')
        result = self.cli("wait", "--last", "--verbose", "--json", code=42)
        self.assertEqual((result["job_id"], result["exit_code"]), (job, 42))
        target = self.root / "artifacts"
        pulled = self.cli("pull", "--last", "--dest", str(target), "--json")
        self.assertEqual((Path(pulled["dest"]) / "item").read_text(), "marker\n")

    def test_index_works_in_both_directions(self):
        self.env["FLEET_SESSION"] = self.fixture.env["FLEET_SESSION"] = "migration"
        old = self.fixture.start_bg("w1", "echo old")
        self.assertEqual(self.cli("wait", "--last", "--json")["job_id"], old)
        new = self.cli("run", "--host", "w2", "--bg", "--json", "--", "echo new")
        result = self.fixture.fleet("wait", "--last", "--json")
        self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
        self.assertEqual(json.loads(result.stdout)["job_id"], new["job_id"])
        self.assertEqual(self.cli("logs", "--last", raw=True).strip(), "new")
        self.assertEqual(self.cli("logs", old, raw=True).strip(), "old")

    def test_session_and_caller(self):
        env = dict(self.env, CODEX_THREAD_ID="thread / alpha")
        result = self.cli("run", "--host", "w1", "--bg", "--json", "--", "echo ok", env=env)
        self.assertEqual((result["session"], result["caller"]), ("thread-alpha", "codex"))
        self.cli("wait", "--last", "--json", env=env)
        for settings, count in [(env,1), (dict(env, FLEET_SESSION="other"),0),
                                (dict(self.env, FLEET_CALLER="codex"),1), (self.env,0)]:
            data = self.cli("jobs", "w1", "--mine", "--history", "5", "--json", env=settings)
            self.assertEqual(len(data["hosts"][0]["history"]), count)
        self.cli("kill", "--last", "--json", code=1)

    def test_old_index_cannot_stop_a_different_session(self):
        env = dict(self.env, FLEET_SESSION="mine")
        self.fixture.env["FLEET_SESSION"] = "other"
        job = self.fixture.start_bg("w1", "sleep 30")
        index = self.root / ".local/state/fleet/client-jobs.jsonl"
        index.write_text(json.dumps(dict(id=job,host="w1",session="mine")) + "\n")
        for _ in range(60):
            if (self.fixture.state("w1") / "jobs" / (job+".json")).is_file():
                break
            time.sleep(.05)
        error = self.cli("kill", "--last", "--json", env=env, code=1)
        self.assertIn("session", error["error"])
        self.assertEqual(self.cli("jobs", "w1", "--id-only", raw=True).strip(), job)
        self.assertEqual(self.cli("kill", "w1", job, "--json")["job_id"], job)

    def test_tool_discovery_and_overrides(self):
        cfg = json.loads(self.catalog.read_text())
        cfg[0]["rex"] = "Mock Mac mini"
        self.catalog.write_text(json.dumps(cfg))
        self.tool("rex", """test "$1" = -S && test "$2" = "Mock Mac mini" || exit 2
echo 'SESSION  WINDOW  ID  LABEL'
echo 'fleet    w1      b1  test'""")
        self.tool("mutagen", "printf 'Name: demo-sync\\nConnected: Yes\\nConflicts: 3\\n'")
        status = self.cli("status", "w1", "--json", "--rex")
        self.assertEqual(status["hosts"][0]["rex_blocks"][0]["label"], "test")
        self.assertEqual(self.cli("clean", "--mutagen-only", "--json")["mutagen_issues"][0]["conflicts"], 3)
        custom = self.root / "extra.json"
        custom.write_text('[{"name":"w2"}]')
        env = dict(self.env, FLEET_CONFIG="~/extra.json", FLEET_STATE_DIR="~/custom-state",
                   FLEET_SESSION="a", FLEET_CALLER="custom")
        self.assertEqual(len(self.cli("hosts", "--json", env=env)["hosts"]), 1)
        self.assertEqual(len(self.cli("hosts", "--config", str(self.catalog), "--json", env=env)["hosts"]), 2)
        task = self.cli("run", "--host", "w2", "--bg", "--json", "--", "true", env=env)
        self.assertEqual((task["session"],task["caller"]), ("a","custom"))
        self.cli("wait", "--last", "--json", env=env)
        self.assertTrue((self.root / "custom-state/client-jobs.jsonl").is_file())
        (self.catalog.parent / "mise.toml").write_text("# Managed by `fleet toolchain`\n[tools]\n")
        self.assertEqual(len(self.cli("toolchain", "status", "--json", code=1)["hosts"]), 2)


if __name__ == "__main__":
    CLI = Path(sys.argv.pop(1)).resolve(strict=True)
    unittest.main()
