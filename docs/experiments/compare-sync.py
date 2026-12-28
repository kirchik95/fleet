#!/usr/bin/env python3
"""Compact paired A/B sync benchmark for two Fleet CLI binaries on two macOS workers.

Run from a clean Fleet Git checkout root with an empty --report-dir outside the checkout:
  python3 docs/experiments/compare-sync.py --before OLD --after NEW --report-dir /tmp/bench --repeats 4
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import statistics
import subprocess
import sys
import time
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Optional, Sequence

WORKLOADS: tuple[tuple[str, str, str], ...] = (
    ("cargo_toml", "sync cargo-toml",
     "set -eu; test -f Cargo.toml; cp Cargo.toml \"$FLEET_OUT/Cargo.toml\"; "
     "{ printf 'exists=1\\n'; wc -l -c < Cargo.toml | awk '{printf \"lines=%s bytes=%s\\n\",$1,$2}'; "
     "shasum -a 256 Cargo.toml | awk '{printf \"sha256=%s\\n\",$1}'; } > \"$FLEET_OUT/control.txt\""),
    ("rust_loc", "sync rust-loc",
     "set -eu; export LC_ALL=C; test -d crates; find crates -type f -name '*.rs' | sort > \"$FLEET_OUT/rs.txt\"; "
     "test -s \"$FLEET_OUT/rs.txt\"; { tr '\\n' '\\0' < \"$FLEET_OUT/rs.txt\" | xargs -0 wc -l -c "
     "| awk '$NF!=\"total\"{f++;l+=$1;b+=$2}END{printf \"files=%d\\nlines=%d\\nbytes=%d\\n\",f,l,b}'; "
     "tr '\\n' '\\0' < \"$FLEET_OUT/rs.txt\" | xargs -0 shasum -a 256 "
     "| shasum -a 256 | awk '{printf \"sha256=%s\\n\",$1}'; } > \"$FLEET_OUT/control.txt\""),
)
METRICS = (
    "sync_ms", "select_ms", "wait_ms", "submit_ms", "pull_ms", "duration_s",
    "sync_duration_s", "run_wall_s", "wait_wall_s", "pull_wall_s", "time_to_result_s", "total_with_pull_s",
)


def sha256(src: Any) -> str:
    return hashlib.sha256(src.read_bytes() if isinstance(src, Path) else src).hexdigest()


def cli_json(argv: Sequence[str], cwd: Path) -> tuple[int, dict[str, Any], str, float]:
    t0 = time.monotonic()
    p = subprocess.run(list(argv), cwd=str(cwd), capture_output=True, text=True, check=False)
    dt = time.monotonic() - t0
    try:
        obj = json.loads(p.stdout) if p.stdout.strip() else {}
    except json.JSONDecodeError:
        obj = {}
    return p.returncode, obj if isinstance(obj, dict) else {}, p.stderr.strip(), dt


def git_out(cwd: Path, *args: str) -> str:
    p = subprocess.run(["git", *args], cwd=str(cwd), capture_output=True, text=True, check=False)
    if p.returncode != 0:
        raise SystemExit(f"error: git {' '.join(args)} failed: {p.stderr.strip()}")
    return p.stdout


def num(d: dict[str, Any], k: str) -> Optional[float]:
    v = d.get(k)
    return float(v) if isinstance(v, (int, float)) and not isinstance(v, bool) else None


def validate_env(args: argparse.Namespace) -> tuple[Path, Path, Path, str, Path]:
    bins = [Path(raw).expanduser().resolve() for raw in (args.before, args.after)]
    for p, flag in zip(bins, ("--before", "--after")):
        if not p.is_file() or not os.access(str(p), os.X_OK):
            raise SystemExit(f"error: {flag} is not executable: {p}")
    cwd = Path.cwd().resolve()
    root = Path(git_out(cwd, "rev-parse", "--show-toplevel").strip()).resolve()
    if cwd != root or not (root / "Cargo.toml").is_file() or not (root / "crates").is_dir():
        raise SystemExit(f"error: run from a clean Fleet Git checkout root (got {cwd})")
    if git_out(root, "status", "--porcelain").strip():
        raise SystemExit("error: checkout must be clean")
    head = git_out(root, "rev-parse", "HEAD").strip()
    cand = Path(args.report_dir).expanduser()
    if cand.is_symlink():
        raise SystemExit(f"error: --report-dir must not be a symlink: {cand}")
    rdir = cand.resolve()
    if rdir == root or root in rdir.parents:
        raise SystemExit("error: --report-dir must be outside the Git checkout")
    if rdir.exists() and (not rdir.is_dir() or any(rdir.iterdir())):
        raise SystemExit(f"error: --report-dir must be an empty directory: {rdir}")
    rdir.mkdir(parents=True, exist_ok=True)
    return bins[0], bins[1], root, head, rdir


def local_controls(root: Path) -> dict[str, dict[str, Any]]:
    cargo = (root / "Cargo.toml").read_bytes()
    cargo_lines = cargo.count(b"\n")
    cargo_ctrl = f"exists=1\nlines={cargo_lines} bytes={len(cargo)}\nsha256={sha256(cargo)}\n"
    raw_rs = git_out(root, "ls-files", "-z", "--", "crates").split("\0")
    rs_files = sorted((p for p in raw_rs if p.endswith(".rs") and (root / p).is_file() and not (root / p).is_symlink()), key=lambda s: s.encode("utf-8"))
    if not rs_files:
        raise SystemExit("error: no crates/**/*.rs files found")
    lines, nbytes, manifest = 0, 0, []
    for rel in rs_files:
        data = (root / rel).read_bytes()
        lines, nbytes = lines + data.count(b"\n"), nbytes + len(data)
        manifest.append(f"{sha256(data)}  {rel}\n")
    rs_sha = sha256("".join(manifest).encode("utf-8"))
    return {
        "cargo_toml": {"control": cargo_ctrl, "cargo_bytes": cargo},
        "rust_loc": {"control": f"files={len(rs_files)}\nlines={lines}\nbytes={nbytes}\nsha256={rs_sha}\n", "rs_list": "\n".join(rs_files) + "\n"},
    }


def run_one(
    cli: Path, variant: str, phase: str, pair: int, order_pos: int, host: str,
    wl: tuple[str, str, str], root: Path, head: str, rdir: Path, jobs_log: Path, expected: dict[str, dict[str, Any]],
) -> dict[str, Any]:
    wl_id, task_base, cmd = wl
    slug = f"{phase}-p{pair:02d}-{wl_id}-{host}-{variant}"
    task = f"{'warmup ' if phase == 'warmup' else ''}{task_base} {variant}"
    argv = [str(cli), "run", "--host", host, "--need", "macos", "--sync", "--isolated", "--no-profile", "--exclusive", "--bg", "--no-rex", "--task", task, "--timeout", "120", "--json", "--", cmd]
    r_rc, r_data, r_err, run_s = cli_json(argv, root)
    j_host, j_id = r_data.get("host"), r_data.get("job_id")
    if isinstance(j_host, str) and j_host and isinstance(j_id, str) and j_id:
        row = {"ts": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"), "phase": phase, "pair": pair, "workload": wl_id, "variant": variant, "host": j_host, "job_id": j_id, "run_rc": r_rc}
        with jobs_log.open("a", encoding="utf-8") as f:
            f.write(json.dumps(row, ensure_ascii=False) + "\n")
            f.flush()
            os.fsync(f.fileno())
    if r_rc != 0 or r_data.get("ok") is not True or j_host != host or not isinstance(j_id, str) or not j_id:
        raise RuntimeError(f"fleet run failed for {slug} (rc={r_rc}): {r_data or r_err}")
    wait_s, polls, w_data = 0.0, 0, {}
    while True:
        polls += 1
        _, w_data, w_err, dt = cli_json([str(cli), "wait", j_host, j_id, "--timeout", "600", "--json"], root)
        wait_s += dt
        if w_data.get("status") == "timeout":
            continue
        if w_data.get("status") != "finished":
            raise RuntimeError(f"fleet wait failed for {slug}: {w_data or w_err}")
        break
    pull_dir = rdir / "pull" / slug
    pull_dir.mkdir(parents=True, exist_ok=True)
    p_rc, p_data, p_err, pull_s = cli_json([str(cli), "pull", j_host, j_id, "--to", str(pull_dir), "--json"], root)
    if p_rc != 0 or p_data.get("ok") is not True or not isinstance(p_data.get("dest"), str):
        raise RuntimeError(f"fleet pull failed for {slug} (rc={p_rc}): {p_data or p_err}")
    if w_data.get("ok") is not True or w_data.get("exit_code") != 0 or w_data.get("timed_out") is True or w_data.get("stopped") is True:
        raise RuntimeError(f"job failed for {slug}: {w_data}")
    if w_data.get("commit") != head or w_data.get("dirty") is not False:
        raise RuntimeError(f"unexpected commit/dirty for {slug}: commit={w_data.get('commit')} dirty={w_data.get('dirty')}")
    dest, exp = Path(p_data["dest"]), expected[wl_id]
    ctrl = (dest / "control.txt").read_text(encoding="utf-8")
    if ctrl != exp["control"]:
        raise RuntimeError(f"control mismatch for {slug}: got {ctrl!r}, expected {exp['control']!r}")
    if wl_id == "cargo_toml" and (dest / "Cargo.toml").read_bytes() != exp["cargo_bytes"]:
        raise RuntimeError(f"Cargo.toml mismatch for {slug}")
    if wl_id == "rust_loc" and (dest / "rs.txt").read_text(encoding="utf-8") != exp["rs_list"]:
        raise RuntimeError(f"rs.txt mismatch for {slug}")
    s_rc, s_data, _, _ = cli_json([str(cli), "stats", j_host, "--job", j_id, "--json", "--days", "1"], root)
    st = s_data if s_rc == 0 and s_data.get("ok") is True else {}
    sync_obj = r_data.get("sync") if isinstance(r_data.get("sync"), dict) else {}
    dur = num(st, "duration_s")
    return {
        "slug": slug, "phase": phase, "pair": pair, "order_position": order_pos,
        "workload": wl_id, "host": j_host, "variant": variant, "job_id": j_id,
        "wait_polls": polls, "control_sha256": sha256(ctrl.encode("utf-8")),
        "base_hit": sync_obj["base_hit"] if isinstance(sync_obj.get("base_hit"), bool) else None,
        "base_applied_in_prepare": sync_obj["base_applied_in_prepare"] if isinstance(sync_obj.get("base_applied_in_prepare"), bool) else None,
        "metrics": {
            **{k: num(st, k) for k in ("sync_ms", "select_ms", "wait_ms", "submit_ms", "pull_ms")},
            "duration_s": dur if dur is not None else num(w_data, "duration_s"), "sync_duration_s": num(sync_obj, "duration_s"),
            "run_wall_s": round(run_s, 6), "wait_wall_s": round(wait_s, 6), "pull_wall_s": round(pull_s, 6),
            "time_to_result_s": round(run_s + wait_s, 6), "total_with_pull_s": round(run_s + wait_s + pull_s, 6),
        },
    }


def summarize_paired(runs: Sequence[dict[str, Any]], keys: Sequence[tuple[str, str, int]]) -> dict[str, Any]:
    by_key: dict[tuple[str, str, int], dict[str, dict[str, Any]]] = {}
    for r in runs:
        by_key.setdefault((r["host"], r["workload"], r["pair"]), {})[r["variant"]] = r
    def med(xs: Sequence[float]) -> Optional[float]:
        return round(statistics.median(xs), 6) if xs else None
    total = len(keys)
    complete = sum(1 for k in keys if "before" in by_key.get(k, {}) and "after" in by_key.get(k, {}))
    paired = {}
    for m in METRICS:
        diffs = [
            by_key[k]["after"]["metrics"][m] - by_key[k]["before"]["metrics"][m]
            for k in keys if "before" in by_key.get(k, {}) and "after" in by_key.get(k, {})
            and by_key[k]["before"]["metrics"][m] is not None and by_key[k]["after"]["metrics"][m] is not None
        ]
        paired[m] = {"median_after_minus_before": med(diffs), "complete_pairs": len(diffs), "skipped_pairs": total - len(diffs)}
    medians = {v: {m: med([r["metrics"][m] for r in runs if r["variant"] == v and r["metrics"][m] is not None]) for m in METRICS} for v in ("before", "after")}
    flags = {v: {f: {k: sum(1 for r in runs if r["variant"] == v and r[f] is t) for k, t in (("true", True), ("false", False), ("null", None))} for f in ("base_hit", "base_applied_in_prepare")} for v in ("before", "after")}
    return {"total_pairs": total, "complete_pairs": complete, "skipped_pairs": total - complete, "medians": medians, "paired_after_minus_before": paired, "sync_flags": flags}


def main(argv: Sequence[str]) -> int:
    ap = argparse.ArgumentParser(description="Paired A/B Fleet isolated sync benchmark on two macOS workers.")
    ap.add_argument("--before", required=True, help="Baseline fleet CLI path.")
    ap.add_argument("--after", required=True, help="Candidate fleet CLI path.")
    ap.add_argument("--report-dir", required=True, help="Empty or new report directory outside checkout.")
    ap.add_argument("--repeats", type=int, default=4, help="Alternating A/B pairs per workload and host (default: 4).")
    args = ap.parse_args(argv)
    if args.repeats < 1:
        ap.error("--repeats must be >= 1")
    before, after, root, head, rdir = validate_env(args)
    clis = {"before": before, "after": after}
    shas = {k: sha256(v) for k, v in clis.items()}
    versions = {k: cli_json([str(v), "version", "--json"], root)[1] for k, v in clis.items()}
    d_rc, d_data, d_err, _ = cli_json([str(before), "test", "--need", "macos", "--exclusive", "--bg", "--target", "a", "--target", "b", "--dry-run", "--json", "--", "echo"], root)
    targets = d_data.get("targets") if isinstance(d_data.get("targets"), list) else []
    hosts = [t["host"] for t in targets if isinstance(t, dict) and isinstance(t.get("host"), str) and t["host"]]
    if d_rc != 0 or d_data.get("ok") is not True or len(hosts) != 2 or hosts[0] == hosts[1]:
        raise SystemExit(f"error: failed to select two distinct macOS workers (rc={d_rc}): {d_data or d_err}")
    print(f"HEAD={head[:12]} | hosts={hosts[0]},{hosts[1]} | before_sha256={shas['before'][:12]} after_sha256={shas['after'][:12]}")
    expected, jobs_log = local_controls(root), rdir / "jobs.jsonl"
    warmups, measured, error = [], [], None
    all_keys = [(h, wl[0], p) for p in range(1, args.repeats + 1) for wl in WORKLOADS for h in hosts]
    try:
        for h in hosts:
            for pos, v in enumerate(("before", "after")):
                warmups.append(run_one(clis[v], v, "warmup", 0, pos, h, WORKLOADS[0], root, head, rdir, jobs_log, expected))
        for p in range(1, args.repeats + 1):
            for wi, wl in enumerate(WORKLOADS):
                for hi, h in enumerate(hosts):
                    order = ("before", "after") if (p + wi + hi) % 2 == 1 else ("after", "before")
                    for pos, v in enumerate(order):
                        measured.append(run_one(clis[v], v, "measured", p, pos, h, wl, root, head, rdir, jobs_log, expected))
        if git_out(root, "rev-parse", "HEAD").strip() != head or git_out(root, "status", "--porcelain").strip():
            raise RuntimeError("checkout HEAD or clean state changed during benchmark")
        if any(sha256(v) != shas[k] for k, v in clis.items()):
            raise RuntimeError("CLI binary SHA-256 changed during benchmark")
    except Exception as exc:
        error = str(exc)
    report: dict[str, Any] = {
        "ok": error is None, "checkout": {"root": str(root), "head": head}, "hosts": hosts, "repeats": args.repeats,
        "cli": {**{k: {"path": str(v), "sha256": shas[k], "version": versions[k]} for k, v in clis.items()}, "different_sha256": shas["before"] != shas["after"]},
        "control_sha256": {k: sha256(v["control"].encode("utf-8")) for k, v in expected.items()},
        "warmup_runs": warmups, "measured_runs": measured,
        "summary": {
            "overall": summarize_paired(measured, all_keys),
            "by_host": {h: summarize_paired([r for r in measured if r["host"] == h], [k for k in all_keys if k[0] == h]) for h in hosts},
            "by_workload": {w[0]: summarize_paired([r for r in measured if r["workload"] == w[0]], [k for k in all_keys if k[1] == w[0]]) for w in WORKLOADS},
            "by_host_and_workload": {f"{h}:{w[0]}": summarize_paired([r for r in measured if r["host"] == h and r["workload"] == w[0]], [k for k in all_keys if k[0] == h and k[1] == w[0]]) for h in hosts for w in WORKLOADS},
            "warmup": summarize_paired(warmups, [(h, WORKLOADS[0][0], 0) for h in hosts]),
        },
    }
    ov = report["summary"]["overall"]
    if error is None and not ov["paired_after_minus_before"]["sync_ms"]["complete_pairs"]:
        error = "no complete sync_ms pairs. Check fleet stats for the jobs in jobs.jsonl"
        report["ok"] = False
    if error is not None:
        report["error"] = error
    (rdir / "report.json").write_text(json.dumps(report, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    if error is not None:
        print(f"error: {error}", file=sys.stderr)
        return 1
    d_sync, d_res = ov["paired_after_minus_before"]["sync_ms"], ov["paired_after_minus_before"]["time_to_result_s"]
    flags = ov["sync_flags"]["after"]
    print(f"candidate: base_hit={flags['base_hit']} base_applied_in_prepare={flags['base_applied_in_prepare']}")
    print(f"OK: hosts={hosts[0]},{hosts[1]} | warmup={len(warmups)} measured={len(measured)} | pairs={ov['complete_pairs']}/{ov['total_pairs']} (skipped={ov['skipped_pairs']}) | median_delta sync_ms={d_sync['median_after_minus_before']} (skipped={d_sync['skipped_pairs']}) time_to_result_s={d_res['median_after_minus_before']} | report={rdir / 'report.json'}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
