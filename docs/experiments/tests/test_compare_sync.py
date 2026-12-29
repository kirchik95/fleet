"""Run with python3 -B -m unittest discover -s docs/experiments/tests."""

import importlib.util
from pathlib import Path
import unittest
from unittest.mock import patch


spec = importlib.util.spec_from_file_location("compare_sync", Path(__file__).parents[1] / "compare-sync.py")
bench = importlib.util.module_from_spec(spec)
spec.loader.exec_module(bench)


class CompareSyncTests(unittest.TestCase):
    clis = {"before": Path("old"), "after": Path("new")}

    def select(self, names, reservation="exclusive"):
        return bench.select_hosts(self.clis, Path("."), names, reservation)

    @staticmethod
    def reply(argv, _root):
        if argv[1] == "status":
            host = argv[2]
            row = dict(name=host, ssh=host, os="macos", reachable=True, jobs=[], max_jobs=2,
                       starting_jobs=int(host == "working"))
            return 0, dict(ok=True, hosts=[row]), "", 0
        assert "--dry-run" in argv
        if argv[1] == "test":
            return 0, dict(ok=True, targets=[dict(host="one"), dict(host="two")]), "", 0
        return 0, dict(ok=True, host=argv[3], dry_run=True, exclusive="--exclusive" in argv,
                       sync=dict(isolated=True)), "", 0

    def test_automatic_pair(self):
        with patch.object(bench, "cli_json", side_effect=self.reply) as cli:
            self.assertEqual(self.select([]), (["one", "two"], {}))
            self.assertIn("--exclusive", cli.call_args.args[0])
            self.select([], "shared")
            self.assertNotIn("--exclusive", cli.call_args.args[0])

    def test_submit_details_keep_only_known_modes_and_unsigned_counters(self):
        stats = dict(mode="agent", prepare_ms=0, ssh_ms=5, request_bytes=1240)
        self.assertEqual(bench.submit_details(dict(stats, command="omit", extra={"x": 1})), stats)
        self.assertEqual(bench.submit_details(dict(stats, after_sync_ms=False)), stats)
        self.assertEqual(bench.submit_details(dict(stats, after_sync_ms=7))["after_sync_ms"], 7)
        for bad in (None, {}, dict(stats, mode="unexpected"), dict(stats, mode=[])):
            self.assertIsNone(bench.submit_details(bad))
        for bad in (-1, 2**64, 1.5, True, "2", None):
            self.assertIsNone(bench.submit_details(dict(stats, ssh_ms=bad)))

    def test_submit_modes_separate_clients_and_hosts(self):
        rows = []
        keys = []
        for pair, mode in enumerate(("agent", "script", "mixed"), 1):
            host = "one" if pair == 1 else "two"
            keys.append((host, "cargo_toml", pair))
            for variant in ("before", "after"):
                details = dict(mode=mode, prepare_ms=0, ssh_ms=5, request_bytes=12)
                rows.append(dict(host=host, workload="cargo_toml", pair=pair, variant=variant,
                                 submit_details=details if variant == "after" else None,
                                 base_hit=None, base_applied_in_prepare=None,
                                 metrics=dict.fromkeys(bench.METRICS)))
        counts = bench.summarize_paired(rows, keys)["submit_modes"]
        self.assertEqual(counts["before"], dict(agent=0, script=0, mixed=0, unknown=3))
        self.assertEqual(counts["after"], dict(agent=1, script=1, mixed=1, unknown=0))
        single = bench.summarize_paired(rows[:2], keys[:1])["submit_modes"]
        self.assertEqual(single["after"], dict(agent=1, script=0, mixed=0, unknown=0))

    def test_shared_previews_cover_both_clients_and_workloads(self):
        with patch.object(bench, "cli_json", side_effect=self.reply) as cli:
            self.assertEqual(self.select(["working"], "shared"), (["working"], {"working": 1}))
            plans = [call.args[0] for call in cli.call_args_list if call.args[0][1] == "run"]
            self.assertEqual(len(plans), 4)
            for plan in plans:
                self.assertNotIn("--exclusive", plan)
                self.assertEqual(plan[3], "working")
            self.assertEqual([p[1:] for p in plans[:2]], [p[1:] for p in plans[2:]])
            for phase in ("warmup", "measured"):
                old, new = [bench.run_args(cli, "one", bench.WORKLOADS[0], "shared", phase)
                            for cli in self.clis.values()]
                self.assertEqual(old[1:], new[1:])
                self.assertNotIn("--dry-run", old)

    def test_initial_slots_use_the_existing_status_read(self):
        with patch.object(bench, "cli_json", side_effect=self.reply) as cli:
            hosts, used = self.select(["one", "working"], "shared")
            self.assertEqual(used, {"one": 0, "working": 1})
            probes = [call.args[0][2] for call in cli.call_args_list if call.args[0][1] == "status"]
            self.assertEqual(probes, hosts)

    def test_preflight_rejects_busy_worker_or_mismatched_host(self):
        with patch.object(bench, "cli_json", side_effect=self.reply):
            with self.assertRaisesRegex(SystemExit, "busy"):
                self.select(["one", "working"])
        def wrong_worker(argv, root):
            result = self.reply(argv, root)
            if argv[0:2] == ["new", "run"] and argv[-1] == bench.WORKLOADS[1][2]:
                result[1]["host"] = "elsewhere"
            return result
        with patch.object(bench, "cli_json", side_effect=wrong_worker):
            with self.assertRaisesRegex(SystemExit, "dry run failed"):
                self.select(["one"])
