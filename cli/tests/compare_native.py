"""Parity checks for the Rust CLI against the Python reference. All transports are local fakes."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
PYTHON = [sys.executable, "-B", str(ROOT / "cli/reference.py")]
DEMO = [sys.executable, "-B", str(ROOT / "cli/fleet-next")]

CONFIG = [
    dict(name="linux", ssh="alpha", aliases=["pc", "fast"], primary=True, max_jobs=4,
         cpu_model="16c", arch="x86_64", docker="native", role="test",
         capabilities=["linux", "docker", "heavy-ram"], protected_containers=["db"],
         protected_services=["nginx"], extra={"keep": True}),
    dict(name="mini", ssh="beta", rex="mac", os="macos", arch="arm64", min_free_disk_gb=0,
         capabilities=["macos", "fast-single-core"]),
    dict(name="down", rex=None),
]

SSH = r'''#!/bin/sh
echo "$7" >> "$HOME/calls"
case "$7" in
  down) echo "unreachable" >&2; exit 255 ;;
  beta)
    cat <<'END'
===META===
CORES=10
CPU_SUM=90.0
LOAD=0.1 0.1 0.1
MEMTOTAL=17179869184
Mach Virtual Memory Statistics: (page size of 16384 bytes)
Anonymous pages: 262144.
Pages purgeable: 65536.
Pages wired down: 65536.
Pages occupied by compressor: 65536.
DISK=524288000 519045120 5242880 99%
===JOBS===
STARTING_COUNT=0
===HIST===
===DOCKER===
===PROCS===
10 40.3 2.0 01:32 WindowServer WindowServer
END
    exit 0 ;;
  alpha) ;;
  *) exit 44 ;;
esac
cat <<'END'
===META===
NOW=500
CORES=16
CPU_SUM=128,0
LOAD=0,25 0.44 0.42
MemTotal: 33554432 kB
MemAvailable: 12582912 kB
DISK=524288000 104857600 419430400 20%
===JOBS===
JOB={"id":"j1","label":"build","project":"app","started_at":430,"caller":"user","pid":14,"cmd":"cargo build","custom":7}
STARTING_COUNT=1
===HIST===
END
case "$8" in
  *HIST_N=0*) ;;
  *) echo '{"id":"j0","started_at":451,"finished_at":470,"exit_code":0,"custom":"✓"}' ;;
esac
cat <<'END'
===DOCKER===
db|Up 9 days|9 days ago|postgres|aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
legacy|Up About an hour (healthy)|5 days ago|redis
old|Up 48 hours|4 weeks ago|nginx|bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb
===PROCS===
14 18.1 0.1 00:01 cargo /opt/bin/cargo build
16 3.0 2.2 00:01 node node --check
17 20.0 0.1 00:01 sshd sshd
END
'''
REX = """#!/bin/sh
echo "SESSION  WINDOW  ID  LABEL"
echo "s1       w1      b1  shell"
echo "s2       w2      b2  Сборка"
"""


def normalize(item):
    if isinstance(item, list):
        return [normalize(x) for x in item]
    if isinstance(item, dict):
        return {k: normalize(v) for k, v in item.items() if k not in ("timestamp", "probe_ms")}
    return item


class NativeTests(unittest.TestCase):
    maxDiff = 2400

    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name).resolve()
        self.config = self.root / "hosts.json"
        self.config.write_text(json.dumps(CONFIG))
        self.ssh = self.script("fake-ssh", SSH)
        self.rex = self.script("rex", REX)
        self.env = dict(HOME=str(self.root), PATH=str(self.root) + ":/usr/bin:/bin", NO_COLOR="1",
                        FLEET_CONFIG=str(self.config), FLEET_SSH=str(self.ssh),
                        FLEET_STATE_DIR=str(self.root / "index"))
        self.rust = [BIN, "--config", str(self.config), "--ssh", str(self.ssh), "--rex-bin", str(self.rex)]

    def script(self, name, source):
        path = self.root / name
        path.write_text(source)
        path.chmod(0o700)
        return path

    def request(self, cmd, code=0):
        proc = subprocess.run(cmd, cwd=self.root, env=self.env, capture_output=True, text=True, timeout=5)
        self.assertEqual(proc.returncode, code, (cmd, proc.stderr, proc.stdout[:300]))
        return proc.stdout, proc.stderr

    def compare(self, *args, code=0, demo=False):
        py, native = (DEMO, [BIN]) if demo else (PYTHON, self.rust)
        first, error = self.request([*py, *args], code)
        second, err = self.request([*native, *args], code)
        self.assertEqual(error, err)
        if "--json" not in args or not first:
            self.assertEqual(re.sub(r"STATUS  \(.*?\)", "STATUS", first),
                             re.sub(r"STATUS  \(.*?\)", "STATUS", second))
        elif "--stream" in args and code == 0:
            def stream(text):
                rows = [json.loads(line) for line in text.splitlines()]
                self.assertEqual(rows[-1]["type"], "done")
                self.assertEqual(rows[-1]["count"], len(rows)-1)
                return normalize(sorted(rows[:-1], key=lambda x: x["index"]) + [rows[-1]])
            self.assertEqual(stream(first), stream(second))
        else:
            self.assertEqual(normalize(json.loads(first)), normalize(json.loads(second)))

    def test_catalog_formats_and_extensions(self):
        for args in [[], ["--json"], ["--md"]]:
            self.compare("hosts", *args)
        self.assertFalse((self.root / "calls").exists())

    def test_full_compact_swiftbar_and_terminal(self):
        for args in [["--json", "--rex", "--history", "12"], ["--json", "--compact"],
                     ["--swiftbar"], [], ["--no-rex"]]:
            with self.subTest(args=args):
                self.compare("status", *args)

    def test_aliases_order_duplicate_names_and_deferral(self):
        self.compare("status", "MAC", "--host", "pc", "--host", "alpha", "--json")
        self.compare("status", "--json", "--stream", "--history", "1",
                     "--defer-offline", "linux", "alpha", "--defer-offline", "mini", "old-name")
        calls = (self.root / "calls").read_text().splitlines()
        self.assertEqual(calls.count("alpha"), 2)
        self.assertEqual(calls.count("beta"), 4)

    def test_picking_and_diagnostics(self):
        for args in [[], ["--json", "--need", "linux", "--need", "Docker"],
                     ["--fast-single", "--json"], ["--exclusive", "--json"]]:
            self.compare("pick", *args)
        self.compare("pick", "--exclusive", "--need", "linux", "--json", code=1)
        self.compare("pick", "--min-ram-gb", "64", "--json", code=1)
        self.compare("status", "missing", "--json", code=1)
        self.compare("status", "--stream", "--compact", "--json", code=2)
        self.compare("status", "--defer-offline", "linux", "alpha", "--json", code=2)

    def test_first_row_flushed_while_another_worker_is_pending(self):
        self.script("fake-ssh", r'''#!/bin/sh
if [ "$7" = "alpha" ]; then
  for i in 1 2 3 4 5 6 7 8 9 10; do
    test -f "$HOME/release" && break
    sleep 0.1
  done
fi
echo '===META==='
echo 'CORES=8'
''')
        args = [*self.rust, "status", "linux", "mini", "--stream", "--json"]
        with subprocess.Popen(args, env=self.env, cwd=self.root, text=True, stdout=subprocess.PIPE) as poll:
            first = json.loads(poll.stdout.readline())
            self.assertEqual(first["host"]["name"], "mini")
            self.assertEqual(first["index"], 1)
            self.assertIsNone(poll.poll())
            (self.root / "release").touch()
            rest = [json.loads(line) for line in poll.stdout]
            self.assertEqual(rest[0]["index"], 0)
            self.assertEqual(rest[-1]["count"], 2)

    def test_simulation_ignores_environment_and_reads_legacy_state(self):
        for tool in ["ssh", "docker", "rsync", "python3", "fleet"]:
            self.script(tool, '#!/bin/sh\ntouch "$HOME/escaped"\nexit 33\n')
        self.request([BIN, "hosts", "--json"])
        simulation = self.root / ".config/fleet-next/simulation.json"
        simulation.write_text(json.dumps({"jobs":[{"host":"demo-linux","id":"j","label":"done",
                              "started_at":10,"stopped_at":20,"exclusive":False}],"containers":{}}))
        self.compare("status", "demo-linux", "--json", "--history", "12", demo=True)
        self.compare("status", "demo-mac", "--json", "--stream", demo=True)
        raw, _ = self.request([BIN, "run", "--host", "demo-mac", "--bg", "--json", "--", "touch escaped"])
        job = json.loads(raw)
        self.assertTrue(job["simulated"])
        self.request([BIN, "kill", job["host"], job["job_id"], "--json"])
        self.request([BIN, "wait", "--last", "--json"], 130)
        self.request([*self.rust, "kill", "mini", "unknown", "--json"], 2)
        for marker in ["calls", "escaped", "index"]:
            self.assertFalse((self.root / marker).exists())

    def test_invalid_probe_does_not_hide_healthy_workers(self):
        self.script("fake-ssh", SSH.replace("CORES=16", "CORES=invalid"))
        stdout, _ = self.request([*self.rust, "status", "--json"])
        first, second, offline = json.loads(stdout)["hosts"]
        self.assertFalse(first["reachable"])
        self.assertIn("CORES", first["error"])
        self.assertTrue(second["reachable"])
        self.assertEqual(offline["error"], "unreachable")
        winner, _ = self.request([*self.rust, "pick", "--json"])
        self.assertEqual(json.loads(winner)["host"], "mini")

    def test_explicit_config_never_uses_implicit_transport(self):
        self.request([BIN, "status", "--config", str(self.config), "--json"], 2)
        self.request([BIN, "status", "--ssh", str(self.ssh)], 2)
        self.assertFalse((self.root / "calls").exists())

    def test_remote_options_work_across_subcommand_boundary(self):
        catalog = ["--config", str(self.config)]
        transport = ["--ssh", str(self.ssh)]
        for start, end in [(catalog + transport, ["--allow-write"]),
                           (catalog, transport + ["--allow-write"]),
                           (["--allow-write"], catalog + transport)]:
            data, _ = self.request([BIN, *start, "run", *end, "--host", "mini",
                                    "--no-profile", "--dry-run", "--json", "--", "true"])
            plan = json.loads(data)
            self.assertTrue(plan["dry_run"])
            self.assertEqual(plan["host"], "mini")
        for options in [[], catalog, transport]:
            self.request([BIN, *options, "run", "--allow-write", "--", "true"], 2)
        self.assertFalse((self.root / "calls").exists())
        self.assertFalse((self.root / ".config/fleet-next/simulation.json").exists())

    def test_rex_display_name_can_contain_spaces(self):
        config = json.loads(self.config.read_text())
        config[1]["rex"] = "Mock Mac mini"
        self.config.write_text(json.dumps(config))
        self.script("rex", REX.replace("#!/bin/sh", '#!/bin/sh\ntest "$2" = "Mock Mac mini" || exit 4'))
        data, _ = self.request([*self.rust, "status", "--json", "--rex", "mini"])
        self.assertTrue(json.loads(data)["hosts"][0]["rex_blocks"])


if __name__ == "__main__":
    BIN = str(Path(sys.argv.pop(1)).resolve())
    unittest.main()
