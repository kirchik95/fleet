#!/usr/bin/env python3
"""Check paired measurements from compare-sync.py without contacting workers."""

import argparse
import json
import math
import re
import sys
from pathlib import Path
from statistics import median

WORKLOADS = ("cargo_toml", "rust_loc")
VARIANTS = ("before", "after")


class Invalid(ValueError):
    pass


def require(condition, message):
    if not condition:
        raise Invalid(message)


def number(value):
    return type(value) in (int, float) and math.isfinite(value) and value >= 0


def measurements(report, minimum, control):
    # Rebuild the full matrix from raw runs. The summary can omit missing timings.
    require(report["ok"] is True, "benchmark did not complete successfully")
    hosts, repeats = report["hosts"], report["repeats"]
    require(isinstance(hosts, list) and 1 <= len(hosts) <= 2
            and all(isinstance(h, str) and h.strip() for h in hosts)
            and len(set(hosts)) == len(hosts), "expected one or two distinct workers")
    require(type(repeats) is int and repeats >= minimum, "too few pairs per worker and workload")
    reservation = report.get("reservation", "unknown")
    require(reservation in ("exclusive", "shared", "unknown"), "invalid reservation mode")
    slots = report.get("initial_slots_used", {})
    require(isinstance(slots, dict) and set(slots).issubset(hosts)
            and all(type(n) is int and n >= 0 for n in slots.values()), "invalid initial slot counts")
    controls = report["control_sha256"]
    require(isinstance(controls, dict) and set(controls) == set(WORKLOADS), "unexpected workloads")
    before_sha, after_sha = (report["cli"][v]["sha256"] for v in VARIANTS)
    require(all(re.fullmatch("[0-9a-f]{64}", d) for d in (*controls.values(), before_sha, after_sha))
            and len(set(controls.values())) == 2, "invalid workload or CLI fingerprints")
    if control:
        require(before_sha == after_sha, "--control requires two identical CLI binaries")
    else:
        require(before_sha != after_sha, "identical CLI binaries require --control")
    runs = report["measured_runs"]
    require(isinstance(runs, list) and len(runs) == len(hosts) * len(WORKLOADS) * repeats * 2,
            "incomplete measurement matrix")

    jobs, pairs = set(), {}
    for index, row in enumerate(runs, 1):
        host, work, pair = row["host"], row["workload"], row["pair"]
        variant, position, job = row["variant"], row["order_position"], row["job_id"]
        require(row["phase"] == "measured" and host in hosts and work in controls
                and type(pair) is int and 1 <= pair <= repeats and variant in VARIANTS,
                f"invalid pair at run {index}")
        require(row["control_sha256"] == controls[work], f"control mismatch at run {index}")
        require(isinstance(job, str) and job.strip() and (host, job) not in jobs,
                f"missing or reused job at run {index}")
        jobs.add((host, job))
        group = pairs.setdefault((host, work, pair), {})
        require(variant not in group and type(position) is int and position in (0, 1),
                f"duplicate variant or invalid order at run {index}")
        sync = row["metrics"]["sync_ms"]
        result = row["metrics"]["time_to_result_s"]
        require(number(sync) and number(result) and number(result * 1000),
                f"missing or invalid sync_ms or time_to_result_s at run {index}")
        group[variant] = (position, sync, result * 1000)

    groups = {}
    for i, host in enumerate(hosts):
        for work in WORKLOADS:
            samples = []
            previous = None
            for pair in range(1, repeats + 1):
                group = pairs[host, work, pair]
                before, after = group["before"], group["after"]
                require(before[0] != after[0] and before[0] != previous, "expected alternating order")
                previous = before[0]
                samples.append((before[1:], after[1:]))
            groups["AB"[i], work] = samples
    usage = {label: slots.get(h, "unknown") for label, h in zip("AB", hosts)}
    return reservation, usage, groups


def main():
    parser = argparse.ArgumentParser(
        description="Check the median paired increase per worker, workload and metric. "
                    "A regression must exceed both the absolute and relative limits.",
        epilog="Exit codes: 0 pass, 1 regression or control noise, 2 invalid report or arguments.",
        allow_abbrev=False,
        formatter_class=argparse.ArgumentDefaultsHelpFormatter,
    )
    parser.add_argument("report", type=Path, help="report.json from compare-sync.py")
    parser.add_argument("--control", action="store_true",
                        help="check A/A noise in either direction with identical CLI binaries")
    parser.add_argument("--sync-ms", type=float, default=50, help="sync increase in milliseconds")
    parser.add_argument("--result-ms", type=float, default=150, help="time to result increase in milliseconds")
    parser.add_argument("--percent", type=float, default=15,
                        help="percent of the baseline median (pooled median for A/A)")
    parser.add_argument("--min-pairs", type=int, default=4, help="minimum pairs per worker and workload")
    args = parser.parse_args()
    if args.min_pairs < 1 or not all(map(number, (args.sync_ms, args.result_ms, args.percent))):
        parser.error("limits must be finite and nonnegative, minimum pairs must be positive")
    try:
        reservation, usage, groups = measurements(json.loads(args.report.read_bytes()), args.min_pairs, args.control)
    except Invalid as error:
        print(f"Invalid report: {error}", file=sys.stderr)
        return 2
    except (OSError, ValueError, TypeError, KeyError, OverflowError, RecursionError):
        print("Cannot read a complete compare-sync.py report", file=sys.stderr)
        return 2

    print(f"mode={'A/A' if args.control else 'A/B'} reservation={reservation}")
    for worker, slots in usage.items():
        print(f"Mac {worker} initial_slots_used={slots}")
    failed = False
    warning = "NOISE" if args.control else "REGRESSION"
    for (worker, work), samples in groups.items():
        for i, (metric, absolute) in enumerate((("sync", args.sync_ms), ("result", args.result_ms))):
            if args.control:
                # The two A/A labels are interchangeable. Pool both sides for the relative limit.
                baseline = median(run[i] for pair in samples for run in pair)
            else:
                baseline = median(before[i] for before, _ in samples)
            deltas = [after[i] - before[i] for before, after in samples]
            delta = median(deltas)
            limit = round(max(absolute, baseline * (args.percent / 100)), 6)

            def exceeds(d):
                return round(abs(d) if args.control else d, 6) > limit

            exceeded = exceeds(delta)
            above = sum(map(exceeds, deltas))
            peak = max(deltas, key=abs if args.control else None)
            failed |= exceeded
            print(f"{warning if exceeded else 'PASS'} Mac {worker} {work} {metric} "
                  f"pairs={len(samples)} median delta={delta:+.3f} ms limit={limit:.3f} ms "
                  f"max delta={peak:+.3f} ms above={above}/{len(samples)}")
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())
