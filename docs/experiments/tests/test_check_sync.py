"""Local CLI tests for check-sync.py. No workers or saved job data required."""

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

CHECK = Path(__file__).resolve().parents[1] / "check-sync.py"


def report(workers=2, repeats=4):
    hosts = ["private-one", "private-two"][:workers]
    controls = {"cargo_toml": "a" * 64, "rust_loc": "b" * 64}
    runs = []
    for host in hosts:
        for work, digest in controls.items():
            for pair in range(1, repeats + 1):
                for i, variant in enumerate(("before", "after")):
                    runs.append({
                        "phase": "measured", "workload": work, "host": host,
                        "pair": pair, "variant": variant, "order_position": (pair + i) % 2,
                        "job_id": f"private-{work}-{pair}-{i}", "control_sha256": digest,
                        "metrics": {"sync_ms": 200, "time_to_result_s": 1.0},
                    })
    return {
        "ok": True, "hosts": hosts, "repeats": repeats, "control_sha256": controls,
        "cli": {"before": {"sha256": "1" * 64}, "after": {"sha256": "2" * 64}},
        "measured_runs": runs, "warmup_runs": [], "summary": {},
    }


class CheckSync(unittest.TestCase):
    def check(self, data, code, *options):
        with tempfile.TemporaryDirectory(dir=CHECK.parent) as tmp:
            path = Path(tmp) / "report.json"
            path.write_text(json.dumps(data), encoding="utf-8")
            proc = subprocess.run([sys.executable, "-B", str(CHECK), str(path), *options],
                                  text=True, capture_output=True)
            self.assertEqual(proc.returncode, code, proc.stdout + proc.stderr)
            for private in ("private-", tmp):
                self.assertNotIn(private, proc.stdout + proc.stderr)
            return proc.stdout

    def test_isolates_worker_and_workload_despite_faster_other_runs(self):
        data = report()
        for row in data["measured_runs"]:
            if row["variant"] == "after":
                slower = row["host"] == "private-two" and row["workload"] == "rust_loc"
                row["metrics"]["time_to_result_s"] = 1.4 if slower else 0.6
        out = self.check(data, 1)
        self.assertIn("REGRESSION Mac B rust_loc result", out)
        self.assertEqual(out.count("REGRESSION"), 1)
        self.check(data, 0, "--result-ms", "400")

    def test_paired_median_ignores_outliers_and_row_order(self):
        data = report(workers=1)
        # Separate medians differ by 250 ms, yet only one candidate slowed down.
        rows = data["measured_runs"][:8]
        for row, value in zip(rows, (100, 900, 200, 200, 600, 600, 700, 700)):
            row["metrics"]["sync_ms"] = value
        data["measured_runs"].reverse()
        out = self.check(data, 0)
        self.assertIn("max delta=+800.000 ms above=1/4", out)

    def test_control_requires_identical_binaries_and_reports_noise(self):
        data = report(workers=1)
        self.check(data, 2, "--control")
        data["cli"]["after"]["sha256"] = data["cli"]["before"]["sha256"]
        self.check(data, 2)
        self.assertIn("mode=A/A", self.check(data, 0, "--control"))
        for row in data["measured_runs"][1:8:2]:
            row["metrics"]["time_to_result_s"] = 2.5
        out = self.check(data, 1, "--control")
        self.assertIn("NOISE Mac A cargo_toml result", out)
        self.assertIn("max delta=+1500.000 ms above=4/4", out)

    def test_control_swapping_labels_reverses_signs_but_preserves_limit_and_counts(self):
        data = report(workers=1)
        rows = data["measured_runs"][:8]
        for row, value in zip(rows, (2.4, 1, 2.4, 1, 3.8, 1, 1, 1.3)):
            row["metrics"]["time_to_result_s"] = value
        # A/B still only flags increases, with a threshold based on the old CLI.
        self.assertIn("limit=360.000 ms max delta=+300.000 ms above=0/4", self.check(data, 0))
        data["cli"]["after"]["sha256"] = data["cli"]["before"]["sha256"]
        for sign in ("-", "+"):
            out = self.check(data, 1, "--control")
            self.assertIn(f"median delta={sign}1400.000 ms limit=172.500 ms "
                          f"max delta={sign}2800.000 ms above=4/4", out)
            for row in rows:
                row["variant"] = "after" if row["variant"] == "before" else "before"

    def test_control_takes_absolute_value_after_median(self):
        data = report(workers=1)
        data["cli"]["after"]["sha256"] = data["cli"]["before"]["sha256"]
        for row, value in zip(data["measured_runs"], (2, 1, 1, 2, 2, 1, 1, 2)):
            row["metrics"]["time_to_result_s"] = value
        out = self.check(data, 0, "--control")
        self.assertIn("median delta=+0.000 ms limit=225.000 ms max delta=-1000.000 ms above=4/4", out)

    def test_reservation_and_initial_load_are_anonymous(self):
        data = dict(report(), reservation="shared")
        self.assertIn("Mac A initial_slots_used=unknown", self.check(data, 0))
        data["initial_slots_used"] = {"private-two": 0, "private-one": 3}
        out = self.check(data, 0)
        self.assertIn("mode=A/B reservation=shared", out)
        self.assertIn("Mac A initial_slots_used=3", out)
        self.assertIn("Mac B initial_slots_used=0", out)
        self.check(dict(data, reservation="private-name"), 2)
        self.check(dict(data, initial_slots_used={"private-one": True}), 2)
        self.check(dict(data, initial_slots_used={"private-one": -1}), 2)

    def test_both_thresholds_and_minimum_pairs(self):
        data = report(workers=1, repeats=3)
        for row in data["measured_runs"]:
            row["metrics"]["sync_ms"] = 500 if row["variant"] == "before" else 575
        self.check(data, 2)
        self.check(data, 0, "--min-pairs", "3")
        self.check(data, 1, "--min-pairs", "3", "--percent", "10")
        self.check(data, 0, "--min-pairs", "3", "--percent", "10", "--sync-ms", "75")

    def test_rejects_bad_pairs_and_reused_jobs(self):
        for bad in ({"phase": "warmup"}, {"pair": True}, {"pair": 2}, {"variant": "after"},
                    {"workload": "rust_loc"}, {"host": "private-two"}, {"order_position": 0},
                    {"control_sha256": "c" * 64}, {"job_id": "private-cargo_toml-2-1"}):
            with self.subTest(bad=bad):
                data = report()
                data["measured_runs"][0].update(bad)
                self.check(data, 2)

    def test_rejects_missing_or_invalid_timings_even_after_a_slow_group(self):
        data = report()
        for row in data["measured_runs"][1:8:2]:
            row["metrics"]["sync_ms"] = 750
        for metric in ("sync_ms", "time_to_result_s"):
            for value in (None, True, -1, "10", float("nan"), float("inf")):
                with self.subTest(metric=metric, value=value):
                    data["measured_runs"][-1]["metrics"][metric] = value
                    self.check(data, 2)
            data["measured_runs"][-1]["metrics"][metric] = 100

    def test_rejects_partial_or_failed_reports(self):
        data = report()
        data["measured_runs"].pop()
        self.check(data, 2)
        self.check(dict(report(), ok=False), 2)
        self.check(dict(report(), hosts=["private-one"] * 2), 2)
        self.check({}, 2)

    def test_bad_arguments(self):
        for option, value in (("--min-pairs", "0"), ("--percent", "nan"), ("--sync-ms", "-1")):
            self.check(report(), 2, option, value)


if __name__ == "__main__":
    unittest.main()
