"""Migration checks against local workers. Both clients use the same fake SSH transport."""
import json
import os
from pathlib import Path
import subprocess
import sys
import time
import unittest

import test_fleet


class Migration(unittest.TestCase):
    def setUp(self):
        self.fixture = test_fleet.FleetIntegrationTests()
        self.fixture.setUp()
        self.addCleanup(self.fixture.tearDown)
        self.root = self.fixture.root
        self.env = dict(self.fixture.env, HOME=str(self.root), DOCKER_HOST="unix:///nonexistent-fleet-next.sock")
        self.fixture.env = self.env
        self.common = ["--config", self.env["FLEET_CONFIG"], "--ssh", self.env["FLEET_SSH"],
                       "--state-dir", str(self.root / "next-index")]

    def native(self, *args, write=False, session="test", code=0):
        opts = ["--allow-write"] if write else []
        if session:
            opts += ["--session", session]
        result = subprocess.run([BIN, *self.common, *opts, "--json", *args], env=self.env, cwd=self.root,
                                capture_output=True, text=True, timeout=12)
        self.assertEqual(result.returncode, code, result.stderr + result.stdout)
        return json.loads(result.stdout)

    def test_denies_implicit_changes_and_traversal(self):
        for args in [["run", "--", "true"], ["exec", "--", "true"], ["kill", "w1", "test"],
                     ["gc", "--apply"], ["sync", ".", "w1"], ["container", "stop", "w1", "invalid"]]:
            self.assertIn("--allow-write", self.native(*args, code=2)["error"])
        for path in ["~", "/", "~/fleet-work", "dir/../x", "/Users/test", "dir;echo"]:
            self.native("sync", ".", "w1:" + path, "--delete", write=True, code=1)
        for action in ["logs", "wait", "kill", "pull"]:
            self.native(action, "w1", "../x", code=1, write=True)
        self.assertEqual(list((self.fixture.fake / "w1").iterdir()), [])

    def test_python_launch_rust_wait_pull_and_log(self):
        job = self.fixture.start_bg("w1", 'echo OK; echo content > "$FLEET_OUT/a"')
        result = self.native("wait", job, "--verbose")
        self.assertEqual(result["tail"], "OK")
        self.assertEqual(result["job"]["artifacts"][0]["path"], "a")
        saved = self.native("pull", "w1", job, "--to", "reports")
        self.assertEqual((Path(saved["dest"]) / "a").read_text(), "content\n")
        self.assertFalse((self.root / "next-index").exists())

    def test_rust_launch_python_wait_and_pull(self):
        job = self.native("run", "--host", "w2", "--bg", "--", 'echo @@q_cmd@@; echo done > "$FLEET_OUT/ok"',
                          write=True)["job_id"]
        result = self.fixture.fleet("wait", job, "--json")
        self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
        self.assertEqual(json.loads(result.stdout)["tail"], "@@q_cmd@@")
        pulled = self.fixture.fleet("pull", job, "--json")
        self.assertEqual(pulled.returncode, 0, pulled.stderr + pulled.stdout)
        self.assertEqual((Path(json.loads(pulled.stdout)["dest"]) / "ok").read_text(), "done\n")

    def test_session_and_worker_identity(self):
        job = self.native("run", "--host", "w1", "--bg", "--", "sleep 8", write=True)["job_id"]
        self.native("kill", "--last", session="", write=True, code=1)
        self.native("kill", "--last", session="other", write=True, code=1)
        for _ in range(25):
            if (self.fixture.state("w1") / "jobs" / (job + ".pgid")).is_file():
                break
            time.sleep(.05)
        self.assertEqual(self.native("jobs", "--mine", "w1")["hosts"][0]["jobs"][0]["id"], job)
        self.assertEqual(self.native("kill", "--last", write=True)["job_id"], job)

    def test_corrupt_pull_does_not_replace_local_result(self):
        job = self.native("run", "--host", "w1", "--", 'echo aaa > "$FLEET_OUT/data"', write=True)["job_id"]
        saved = self.native("pull", job)
        (self.fixture.state("w1") / "out" / job / "data").write_text("bbb\n")
        result = self.native("pull", job, "--overwrite", code=1)
        self.assertIn("SHA-256", result["error"])
        self.assertEqual((Path(saved["dest"]) / "data").read_text(), "aaa\n")

    def test_linked_directory_and_starting_job_survive_gc(self):
        worker = self.fixture.fake / "w1"
        protected = worker / "outside"
        protected.mkdir()
        (protected / "sentinel").touch()
        (worker / "fleet-work").symlink_to(protected)
        self.native("sync", ".", "w1:~/fleet-work/demo", "--delete", write=True, code=1)
        (worker / "fleet-work").unlink()
        state = self.fixture.state("w1")
        (state / "jobs").mkdir(parents=True)
        (state / "logs").mkdir()
        (state / "jobs/temp.starting").write_text(str(int(time.time())))
        (state / "logs/temp.run.sh").touch()
        self.native("gc", "w1", "--older-than", "0", "--apply", write=True)
        self.assertTrue((state / "logs/temp.run.sh").exists())
        self.assertEqual([p.name for p in protected.iterdir()], ["sentinel"])

    def test_rex_and_ssh_fallback_cannot_duplicate_a_job(self):
        catalog = Path(self.env["FLEET_CONFIG"])
        workers = json.loads(catalog.read_text())
        workers[0]["rex"] = "Mock Mac mini"
        catalog.write_text(json.dumps(workers))
        rex = self.root / "fake-rex"
        rex.write_text("""#!/bin/sh
test "$1" = -S && test "$2" = "Mock Mac mini" || exit 3
shift 4
if [ "$1" = session ]; then
    echo '{"sessions":[{"label":"fleet","session_id":"abc"}]}'
    exit 0
fi
test "$1" = run && test "$2" = -s && test "$3" = fleet || exit 4
while [ "$1" != -- ]; do shift; done
shift
export HOME="$FLEET_FAKE_ROOT/w1"
cd "$HOME" || exit 4
"$@" </dev/null >/dev/null 2>&1 &
if [ -f lose-reply ]; then exit 1; fi
echo '{"block_ids":["b1"]}'
""")
        rex.chmod(0o700)
        self.common.extend(["--rex-bin", str(rex)])
        worker = self.fixture.fake / "w1"
        for expected in ["rex", "nohup"]:
            if expected == "nohup":
                (worker / "lose-reply").touch()
            started = self.native("run", "--host", "w1", "--bg", "--",
                                  "echo once >> counter; sleep 0.3", write=True)
            self.assertEqual(started["launched_via"], expected)
            if expected == "rex":
                self.assertEqual(started["rex_block"], "b1")
            self.native("wait", started["job_id"])
        self.assertEqual((worker / "counter").read_text().splitlines(), ["once", "once"])

    def test_initializer_and_streaming_dashboard(self):
        path = self.root / "catalog.json"
        subprocess.run([BIN, "--config", path, "init"], env=self.env, cwd=self.root,
                       check=True, capture_output=True, timeout=3)
        self.assertEqual(len(json.loads(path.read_text())), 2)
        with subprocess.Popen([BIN, "watch", "demo-mac", "--no-rex"], env=self.env, cwd=self.root,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) as proc:
            try:
                first = proc.stdout.readline()
                self.assertIn("\x1b[2J", first)
            finally:
                proc.terminate()
                proc.communicate(timeout=3)
            self.assertEqual(proc.returncode, 0)


if __name__ == "__main__":
    BIN = str(Path(sys.argv.pop(1)).resolve(strict=True))
    for key in list(os.environ):
        if key.startswith("FLEET_"):
            del os.environ[key]
    unittest.main()
