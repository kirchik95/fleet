#!/usr/bin/env python3
"""fleet — lightweight CLI for inspecting and offloading heavy operations to remote worker machines.

Uses existing transports (ssh, rsync, rex) with zero background daemons.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import datetime
import difflib
import fnmatch
import hashlib
import json
import os
import re
import secrets
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path, PurePosixPath
from typing import Any, Iterator, NamedTuple

# ---------- Host catalog ----------

EXAMPLE_HOSTS: list[dict[str, Any]] = [
    {
        "name": "linux-box",
        "short_name": "LNX",
        "primary": True,
        "aliases": ["linux", "pc"],
        "ssh": "linux-box",
        "rex": "",
        "os": "linux",
        "arch": "x86_64",
        "cpu_model": "16c",
        "docker": "native",
        "role": "Primary Docker / heavy builds / tests / benchmarks",
        "capabilities": ["linux", "x86_64", "docker", "heavy-ram"],
        "protected_containers": ["dev-postgres", "dev-redis"],
        "protected_services": [],
        "max_jobs": 4,
        "busy_cpu_pct": 700.0,
        "min_free_ram_gb": 4.0,
        "min_free_disk_gb": 15.0,
        "overflow_priority": 10,
    },
    {
        "name": "mac-worker",
        "short_name": "M1",
        "primary": False,
        "aliases": ["mini1", "mac"],
        "ssh": "mac-worker",
        "rex": "",
        "os": "macos",
        "arch": "arm64",
        "cpu_model": "Apple Silicon",
        "docker": "colima",
        "role": "Fast single-core overflow / native macOS checks",
        "capabilities": ["macos", "arm64", "docker", "fast-single-core"],
        "protected_containers": [],
        "protected_services": [],
        "max_jobs": 2,
        "busy_cpu_pct": 400.0,
        "min_free_ram_gb": 2.5,
        "min_free_disk_gb": 15.0,
        "overflow_priority": 1,
    },
]


def get_config_path() -> Path:
    env_cfg = os.environ.get("FLEET_CONFIG", "").strip()
    if env_cfg:
        return Path(env_cfg).expanduser()
    return Path.home() / ".config" / "fleet" / "hosts.json"

def get_toolchain_path() -> Path:
    """The pinned tool versions (a mise config) that `fleet toolchain` copies to workers."""
    env_tc = os.environ.get("FLEET_TOOLCHAIN", "").strip()
    if env_tc:
        return Path(env_tc).expanduser()
    return Path.home() / ".config" / "fleet" / "mise.toml"


REMOTE_PATH_EXPORT = (
    'export PATH="$HOME/.local/share/mise/shims:/opt/homebrew/bin:/usr/local/bin:$HOME/.local/bin:$HOME/.cargo/bin:'
    '$HOME/.rbenv/shims:$HOME/.bun/bin:$PATH"'
)

# Prefix of control lines that remote scripts write to stderr.
MARK = "__FLEET__"


# ---------- Client-side job index ----------

def local_state_dir() -> Path:
    env_dir = os.environ.get("FLEET_STATE_DIR", "").strip()
    if env_dir:
        return Path(env_dir).expanduser()
    return Path.home() / ".local" / "state" / "fleet"


def _index_path() -> Path:
    return local_state_dir() / "client-jobs.jsonl"


INDEX_KEEP = 2000


def index_record(entry: dict[str, Any]) -> None:
    """Remember which host a job was launched on, so later commands need only the job ID."""
    try:
        path = _index_path()
        path.parent.mkdir(parents=True, exist_ok=True)
        line = json.dumps(entry, ensure_ascii=False, separators=(",", ":")) + "\n"
        fd = os.open(path, os.O_WRONLY | os.O_APPEND | os.O_CREAT, 0o600)
        try:
            os.write(fd, line.encode("utf-8"))
        finally:
            os.close(fd)
        if path.stat().st_size > 1_000_000:
            kept = path.read_text(encoding="utf-8", errors="replace").splitlines()[-INDEX_KEEP:]
            tmp = path.with_name(f"{path.name}.tmp.{os.getpid()}")
            tmp.write_text("\n".join(kept) + "\n", encoding="utf-8")
            os.replace(tmp, path)
    except OSError:
        pass


def index_entries() -> list[dict[str, Any]]:
    try:
        text = _index_path().read_text(encoding="utf-8", errors="replace")
    except OSError:
        return []
    out: list[dict[str, Any]] = []
    for line in text.splitlines():
        try:
            item = json.loads(line)
        except Exception:
            continue
        if isinstance(item, dict) and item.get("id") and item.get("host"):
            out.append(item)
    return out


def index_lookup(job_id: str) -> dict[str, Any] | None:
    for item in reversed(index_entries()):
        if item.get("id") == job_id:
            return item
    return None


def index_last(session: str = "") -> dict[str, Any] | None:
    entries = index_entries()
    if session:
        for item in reversed(entries):
            if item.get("session") == session:
                return item
        return None
    return entries[-1] if entries else None


SYSTEM_NOISE_RE = re.compile(
    r"(^/System/Library/|^/usr/libexec/|^/Library/Apple/|"
    r"WallpaperAerials|WindowServer|VTDecoderXPC|SkyLight|mds_stores|mdworker|"
    r"corespotlightd|mediaanalysisd|mobileassetd|launchd|kernel_task|logd|dasd|"
    r"opendirectoryd|notifyd|coreaudiod|DriverKit|distnoted|cfprefsd|UserEventAgent|"
    r"syspolicyd|trustd|softwareupdated|PerfPowerServices|locationd|configd|Spotlight|"
    r"Finder\.app|Safari\.app|Docker Desktop|limactl|"
    r"mutagen-agent|com\.docker\.backend|"
    r"VirtualMachine\.xpc|sshd|hc |herdr|rex-server|rex |weed |postgres:|redis-server|"
    r"Google Chrome --no-startup-window|ps -eo|sh -c|containerd|dockerd)",
    re.I,
)

WORKLOAD_RE = re.compile(
    r"\b(ruby|rspec|rubocop|rails|bundle|vitest|jest|tsc|vite|node|bun|yarn|npm|pnpm|"
    r"playwright|chromium|pytest|python3?|uv|cargo|rustc|nextest|dotnet|msbuild|"
    r"xcodebuild|swift|make|cmake|ffmpeg|docker build|docker compose build|stress-ng)\b",
    re.I,
)

DOTENV_PATTERNS = (".env", ".env.*")
SECRET_SYNC_EXCLUDES = [
    *DOTENV_PATTERNS,
    ".env[!.]*",  # Other .env* files (e.g. .envrc, .env-dev) stay excluded with --include-env.
    "*.pem",
    "*.key",
    "*.p12",
]

DEFAULT_SYNC_EXCLUDES = [
    ".git",
    "node_modules/",
    ".venv/",
    "__pycache__/",
    ".pytest_cache/",
    ".mypy_cache/",
    ".ruff_cache/",
    "/tmp/",
    "/log/",
    "/coverage/",
    "/target/",
    ".next/",
    "/dist/",
    "/build/",
    ".DS_Store",
    *SECRET_SYNC_EXCLUDES,
]

JOB_ID_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$")


def validate_job_id(job_id: str, json_mode: bool = False) -> str:
    if not JOB_ID_RE.match(job_id):
        die(
            f"Invalid job_id: {job_id!r}. Allowed: [A-Za-z0-9._-], max 128 chars.",
            json_mode=json_mode,
        )
    return job_id


def derive_label_from_cmd(cmd_str: str) -> str:
    cleaned = cmd_str.strip()
    cleaned = re.sub(r"^(?:(?:sh|bash|zsh)\s+-[a-z]*c\s+['\"]?)", "", cleaned)
    cleaned = re.sub(r"^(?:cd\s+[^;&|]+&&\s*)", "", cleaned)
    cleaned = re.sub(r"^(?:[A-Z_][A-Z0-9_]*=\S+\s+)+", "", cleaned)
    tokens = re.findall(r"[A-Za-z0-9_.-]+", cleaned)
    skip = {"bundle", "exec", "uv", "run", "npx", "yarn", "pnpm", "npm", "python3", "python", "env", "bash", "sh"}
    picked = [t for t in tokens if t not in skip][:2] or tokens[:2]
    slug = re.sub(r"[^a-zA-Z0-9_-]+", "-", "-".join(picked)).strip("-")[:24]
    return slug or "job"


def load_hosts(json_mode: bool = False) -> list[dict[str, Any]]:
    cfg = get_config_path()
    if not cfg.exists():
        die(
            f"No hosts config found at {cfg}. Run `fleet init` to create a starter config.",
            json_mode=json_mode,
        )
    try:
        data = json.loads(cfg.read_text(encoding="utf-8"))
    except Exception as exc:
        die(f"Failed to parse {cfg}: {exc}", json_mode=json_mode)
    if not isinstance(data, list) or not data:
        die(f"Config {cfg} must be a non-empty JSON array of host objects.", json_mode=json_mode)
    for idx, h in enumerate(data):
        if not isinstance(h, dict) or not str(h.get("name", "")).strip():
            die(f"Config {cfg}: host #{idx + 1} must be an object with a \"name\".", json_mode=json_mode)
        h.setdefault("ssh", h["name"])
        h.setdefault("os", "linux")
        h.setdefault("arch", "")
    return data


def cmd_init(args: argparse.Namespace) -> int:
    cfg = get_config_path()
    if cfg.exists() and not args.force:
        die(
            f"Config already exists at {cfg}. Pass --force to overwrite.",
            json_mode=args.json,
        )
    cfg.parent.mkdir(parents=True, exist_ok=True)
    try:
        os.chmod(cfg.parent, 0o700)
    except OSError:
        pass
    cfg.write_text(json.dumps(EXAMPLE_HOSTS, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    try:
        os.chmod(cfg, 0o600)
    except OSError:
        pass
    if args.json:
        print(json.dumps({"ok": True, "config": str(cfg), "hosts": len(EXAMPLE_HOSTS)}, ensure_ascii=False))
    else:
        print(f"Created starter config at {cfg} ({len(EXAMPLE_HOSTS)} example hosts)")
        print("Edit it to match your ~/.ssh/config aliases, then run: fleet status")
    return 0


def resolve_host(hosts: list[dict[str, Any]], token: str) -> dict[str, Any] | None:
    low = token.strip().lower()
    for h in hosts:
        if h["name"].lower() == low:
            return h
        if (h.get("ssh") or "").lower() == low or (h.get("rex") or "").lower() == low:
            return h
        if any(a.lower() == low for a in h.get("aliases", [])):
            return h
    return None


def resolve_hosts_arg(hosts: list[dict[str, Any]], names: list[str] | None) -> list[dict[str, Any]]:
    if not names:
        return hosts
    out: list[dict[str, Any]] = []
    seen: set[str] = set()
    for n in names:
        h = resolve_host(hosts, n)
        if not h:
            die(f"Unknown host: {n}. Known: {', '.join(x['name'] for x in hosts)}")
        if h["name"] not in seen:
            out.append(h)
            seen.add(h["name"])
    return out


_STAGE = ""


def set_stage(name: str) -> None:
    """Record the active step of `fleet run`, so a JSON error names the step that failed.

    Steps: validate, select, sync, launch, watch, pull. A finished job reports `setup` or `run`.
    """
    global _STAGE
    _STAGE = name


def die(msg: str, json_mode: bool = False, code: int = 1, extra: dict[str, Any] | None = None) -> None:
    if json_mode:
        payload: dict[str, Any] = {"ok": False, "error": msg}
        if _STAGE:
            payload["stage"] = _STAGE
        if extra:
            payload.update(extra)
        print(json.dumps(payload, ensure_ascii=False))
    else:
        print(f"fleet: {msg}", file=sys.stderr)
    sys.exit(code)


# ---------- Transport helpers ----------

REX_BIN = shutil.which("rex")
SSH_BIN = os.environ.get("FLEET_SSH") or shutil.which("ssh") or "/usr/bin/ssh"
RSYNC_BIN = os.environ.get("FLEET_RSYNC") or shutil.which("rsync") or "/usr/bin/rsync"
MUTAGEN_BIN = shutil.which("mutagen")


SSH_BLOCKED_NOTE = "sandbox blocked ssh transport"
MAC_PATH_RE = re.compile(r"(^|[\s'\"=:])/Users/[^/\s'\"]+/")

SANDBOX_ERR_MARKERS = (
    "operation not permitted",
    "permission denied",
    "nodename nor servname",
    "could not resolve hostname",
)


def remote_exec(
    host: dict[str, Any],
    script: str,
    timeout: int = 8,
    input_data: bytes | None = None,
) -> tuple[int, str, str, str]:
    """Run a shell snippet on host via SSH (reusing ControlMaster when configured).

    Returns (rc, stdout, stderr, transport). `input_data` is sent to the snippet's stdin.
    """
    cmd = [
        SSH_BIN,
        "-o", "BatchMode=yes",
        "-o", f"ConnectTimeout={min(timeout, 5)}",
        "-o", "ServerAliveInterval=15",
        host["ssh"],
        f"sh -c {shlex.quote(script)}",
    ]
    try:
        if input_data is None:
            r = subprocess.run(cmd, capture_output=True, timeout=timeout + 3, stdin=subprocess.DEVNULL)
        else:
            r = subprocess.run(cmd, capture_output=True, timeout=timeout + 3, input=input_data)
        out_t = r.stdout.decode("utf-8", errors="replace")
        err_t = r.stderr.decode("utf-8", errors="replace")
        if r.returncode != 0:
            ssh_low = err_t.lower()
            if any(m in ssh_low for m in SANDBOX_ERR_MARKERS) and (
                "connect" in ssh_low or "resolve" in ssh_low or "socket" in ssh_low or "control" in ssh_low or "operation not permitted" in ssh_low
            ):
                msg = (
                    "sandbox blocked ssh transport: retry outside sandbox / with escalation "
                    f"(ssh: {err_t.strip()[:140]})"
                )
                return r.returncode, out_t, msg, "ssh"
        return r.returncode, out_t, err_t, "ssh"
    except subprocess.TimeoutExpired:
        return 124, "", "timeout", "ssh"
    except OSError as exc:
        if getattr(exc, "errno", None) in (1, 13):
            return 127, "", f"sandbox blocked ssh transport: retry outside sandbox ({exc})", "ssh"
        return 127, "", str(exc), "ssh"


# ---------- Remote probe ----------

PROBE_SCRIPT = r'''
export PATH="/opt/homebrew/bin:/usr/local/bin:$HOME/.local/bin:$PATH"
echo "===META==="
OS="$(uname -s)"
echo "OS=$OS"
echo "HOSTNAME=$(hostname -s)"
echo "NOW=$(date +%s)"
echo "CPU_SUM=$(LC_ALL=C ps -Ao pcpu= 2>/dev/null | awk '{s+=$1} END {printf "%.1f", s+0}')"
if [ "$OS" = "Linux" ]; then
  echo "CORES=$(nproc)"
  echo "LOAD=$(cut -d' ' -f1-3 /proc/loadavg)"
  awk '/^MemTotal:|^MemAvailable:/ {print $1, $2}' /proc/meminfo
  df -kP / | tail -n 1 | awk '{print "DISK=" $2 " " $3 " " $4 " " $5}'
else
  echo "CORES=$(sysctl -n hw.ncpu)"
  echo "LOAD=$(sysctl -n vm.loadavg | tr -d '{}')"
  echo "MEMTOTAL=$(sysctl -n hw.memsize)"
  vm_stat
  if [ -d /System/Volumes/Data ]; then
    df -kP /System/Volumes/Data | tail -n 1 | awk '{print "DISK=" $2 " " $3 " " $4 " " $5}'
  else
    df -kP / | tail -n 1 | awk '{print "DISK=" $2 " " $3 " " $4 " " $5}'
  fi
fi
if [ -n "${AFF_DIR:-}" ]; then
  case "$AFF_DIR" in "~/"*) AFF_DIR="$HOME/${AFF_DIR#"~/"}" ;; esac
  if [ -d "$AFF_DIR" ]; then echo "AFFINITY=1"; fi
fi

echo "===JOBS==="
JDIR="$HOME/.local/state/fleet/jobs"
LDIR="$HOME/.local/state/fleet/exclusive.lock"
PROBE_NOW="$(date +%s)"
if [ -d "$LDIR" ]; then
  LPID="$(cat "$LDIR/pid" 2>/dev/null || true)"
  LPTS="$(cat "$LDIR/pending_ts" 2>/dev/null || true)"
  if [ -n "$LPID" ] && kill -0 "$LPID" 2>/dev/null; then
    echo "EXCL_LOCK=$(cat "$LDIR/meta" 2>/dev/null || echo "$LPID")"
  elif [ -n "$LPTS" ] && [ $((PROBE_NOW - LPTS)) -lt 30 ]; then
    echo "EXCL_LOCK=$(cat "$LDIR/meta" 2>/dev/null || echo '{"pending":true}')"
  fi
fi
START_CNT=0
if [ -d "$JDIR" ]; then
  for sf in "$JDIR"/*.starting; do
    [ -f "$sf" ] || continue
    BASE_SF="${sf%.starting}"
    [ -f "${BASE_SF}.json" ] && continue
    STS="$(cat "$sf" 2>/dev/null || echo 0)"
    if [ $((PROBE_NOW - STS)) -lt 30 ]; then
      START_CNT=$((START_CNT + 1))
    fi
  done
  for f in "$JDIR"/*.json; do
    [ -f "$f" ] || continue
    JPID="$(sed -n 's/.*"pid"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p' "$f" | head -n 1)"
    if [ -n "$JPID" ] && kill -0 "$JPID" 2>/dev/null; then
      printf 'JOB='
      tr -d '\n' < "$f"
      printf '\n'
    fi
  done
fi
echo "STARTING_COUNT=$START_CNT"

echo "===HIST==="
if [ "${HIST_N:-0}" -gt 0 ]; then
  tail -n "$HIST_N" "$HOME/.local/state/fleet/history.jsonl" 2>/dev/null || true
fi

echo "===DOCKER==="
if command -v docker >/dev/null 2>&1; then
  docker ps --format '{{.Names}}|{{.Status}}|{{.RunningFor}}|{{.Image}}|{{.ID}}' --no-trunc 2>/dev/null || true
fi

echo "===PROCS==="
ps -eo pid=,pcpu=,pmem=,etime=,comm=,args= 2>/dev/null | sort -k2 -nr | head -n 35
'''


def parse_fixed_table(text: str) -> list[dict[str, str]]:
    lines = [l for l in text.splitlines() if l.strip()]
    if len(lines) < 2:
        return []
    header = lines[0]
    cols = [(m.group(0), m.start()) for m in re.finditer(r"\S+", header)]
    rows: list[dict[str, str]] = []
    for line in lines[1:]:
        row: dict[str, str] = {}
        for idx, (col, start) in enumerate(cols):
            end = cols[idx + 1][1] if idx + 1 < len(cols) else len(line)
            row[col.lower()] = line[start:end].strip()
        rows.append(row)
    return rows


def probe_rex_blocks(host: dict[str, Any], timeout: int = 4) -> list[dict[str, str]]:
    if not REX_BIN or not host.get("rex"):
        return []
    try:
        r = subprocess.run(
            [REX_BIN, "-S", host["rex"], "--timeout", f"{timeout}s", "block", "list"],
            capture_output=True,
            text=True,
            timeout=timeout + 2,
        )
        if r.returncode != 0:
            return []
        rows = parse_fixed_table(r.stdout)
        active: list[dict[str, str]] = []
        for row in rows:
            label = row.get("label", "")
            sess = row.get("session", "")
            # Filter out unnamed default shell tabs
            if label == "shell":
                continue
            active.append({
                "session": sess,
                "window": row.get("window", ""),
                "id": row.get("id", ""),
                "label": label,
            })
        return active
    except Exception:
        return []


def _parse_age_fragment_hours(fragment: str) -> float | None:
    text = fragment.lower()
    if "less than a second" in text:
        return 1 / 3600
    if "about a minute" in text:
        return 1 / 60
    if "about an hour" in text:
        return 1.0
    m = re.search(r"(\d+)\s*(second|minute|hour|day|week|month|year)", text)
    if not m:
        return None
    val = int(m.group(1))
    unit = m.group(2)
    mult = {
        "second": 1 / 3600,
        "minute": 1 / 60,
        "hour": 1.0,
        "day": 24.0,
        "week": 168.0,
        "month": 720.0,
        "year": 8760.0,
    }[unit]
    return val * mult


def parse_container_age_hours(status: str, running_for: str) -> float:
    # Prefer live uptime from `status` (e.g. "Up About an hour (healthy)") so
    # restarted containers don't inherit old creation time from `running_for`.
    parsed = _parse_age_fragment_hours(status)
    if parsed is not None:
        return parsed
    parsed = _parse_age_fragment_hours(running_for)
    return parsed if parsed is not None else 0.0


def _empty_host_status(host: dict[str, Any]) -> dict[str, Any]:
    return {
        "name": host["name"],
        "short_name": host.get("short_name", ""),
        "primary": bool(host.get("primary", False)),
        "overflow_priority": int(host.get("overflow_priority", 5)),
        "ssh": host["ssh"],
        "rex": host.get("rex") or None,
        "os": host["os"],
        "arch": host["arch"],
        "cpu_model": host.get("cpu_model", ""),
        "docker_mode": host.get("docker", ""),
        "capabilities": host.get("capabilities", []),
        "role": host.get("role", ""),
        "reachable": False,
        "transport": "ssh",
        "probe_ms": 0,
        "error": None,
        "cores": 0,
        "cpu_pct": 0.0,
        "load": [0.0, 0.0, 0.0],
        "ram_used_gb": 0.0,
        "ram_total_gb": 0.0,
        "ram_avail_gb": 0.0,
        "disk_free_gb": 0.0,
        "disk_total_gb": 0.0,
        "disk_used_pct": 0,
        "max_jobs": max(1, int(host.get("max_jobs", 2))),
        "min_free_disk_gb": float(host.get("min_free_disk_gb", 15.0)),
        "exclusive_lock": None,
        "starting_jobs": 0,
        "jobs": [],
        "history": [],
        "affinity": False,
        "containers": [],
        "stale_containers": [],
        "active_procs": [],
        "rex_blocks": [],
        "state": "offline",
    }


def _probe_sections(out: str) -> dict[str, list[str]]:
    sections: dict[str, list[str]] = {"META": [], "JOBS": [], "HIST": [], "DOCKER": [], "PROCS": []}
    cur = None
    for line in out.splitlines():
        if line in ("===META===", "===JOBS===", "===HIST===", "===DOCKER===", "===PROCS==="):
            cur = line.strip("=")
            continue
        if cur:
            sections[cur].append(line)
    return sections


def _parse_metadata(lines: list[str], result: dict[str, Any]) -> int:
    """Populate resource counters and return the worker clock for job durations."""
    vm_pages: dict[str, int] = {}
    page_size = 16384
    mem_total_kb = 0
    mem_avail_kb = 0
    mem_total_bytes = 0
    cpu_sum_pct = 0.0
    now_ts = int(time.time())

    for line in lines:
        if line.startswith("CORES="):
            result["cores"] = int(line.split("=", 1)[1].strip() or 0)
        elif line.startswith("AFFINITY="):
            result["affinity"] = True
        elif line.startswith("CPU_SUM="):
            try:
                cpu_sum_pct = float(line.split("=", 1)[1].strip().replace(",", "."))
            except ValueError:
                pass
        elif line.startswith("NOW="):
            try:
                now_ts = int(line.split("=", 1)[1].strip())
            except ValueError:
                pass
        elif line.startswith("LOAD="):
            parts = line.split("=", 1)[1].replace(",", ".").split()
            result["load"] = [round(float(x), 2) for x in (parts + ["0"] * 3)[:3]]
        elif line.startswith("MemTotal:"):
            mem_total_kb = int(line.split()[1])
        elif line.startswith("MemAvailable:"):
            mem_avail_kb = int(line.split()[1])
        elif line.startswith("MEMTOTAL="):
            mem_total_bytes = int(line.split("=", 1)[1].strip() or 0)
        elif "page size of" in line:
            m = re.search(r"page size of (\d+)", line)
            if m:
                page_size = int(m.group(1))
        elif ":" in line and line.rstrip().endswith("."):
            k, v = line.split(":", 1)
            digits = re.sub(r"[^\d]", "", v)
            if digits:
                vm_pages[k.strip().lower()] = int(digits)
        elif line.startswith("DISK="):
            parts = line.split("=", 1)[1].split()
            if len(parts) >= 4:
                result["disk_total_gb"] = round(int(parts[0]) / (1024 * 1024), 1)
                result["disk_free_gb"] = round(int(parts[2]) / (1024 * 1024), 1)
                result["disk_used_pct"] = int(parts[3].rstrip("%"))

    if mem_total_kb > 0:
        total_gb = mem_total_kb / (1024 * 1024)
        avail_gb = mem_avail_kb / (1024 * 1024)
        result["ram_total_gb"] = round(total_gb, 1)
        result["ram_avail_gb"] = round(avail_gb, 1)
        result["ram_used_gb"] = round(max(0.0, total_gb - avail_gb), 1)
    elif mem_total_bytes > 0:
        total_gb = mem_total_bytes / (1024 ** 3)
        anon = vm_pages.get("anonymous pages", vm_pages.get("pages active", 0))
        purge = vm_pages.get("pages purgeable", 0)
        wired = vm_pages.get("pages wired down", 0)
        comp = vm_pages.get("pages occupied by compressor", 0)
        used_bytes = max(0, anon - purge + wired + comp) * page_size
        used_gb = used_bytes / (1024 ** 3)
        result["ram_total_gb"] = round(total_gb, 1)
        result["ram_used_gb"] = round(used_gb, 1)
        result["ram_avail_gb"] = round(max(0.0, total_gb - used_gb), 1)

    cores = max(1, result["cores"])
    result["cpu_pct"] = round(min(100.0, max(0.0, cpu_sum_pct / cores)), 1)
    return now_ts


def _parse_jobs(lines: list[str], result: dict[str, Any], now_ts: int) -> None:
    starting_count = 0
    for line in lines:
        if line.startswith("EXCL_LOCK="):
            raw = line.split("=", 1)[1].strip()
            try:
                result["exclusive_lock"] = json.loads(raw)
            except Exception:
                result["exclusive_lock"] = {"raw": raw}
        elif line.startswith("STARTING_COUNT="):
            try:
                starting_count = int(line.split("=", 1)[1].strip() or 0)
            except ValueError:
                pass
        elif line.startswith("JOB="):
            raw = line.split("=", 1)[1].strip()
            try:
                job = json.loads(raw)
                started = int(job.get("started_at", now_ts))
                job["elapsed_s"] = max(0, now_ts - started)
                result["jobs"].append(job)
            except Exception:
                pass
    result["starting_jobs"] = starting_count


def _parse_history(lines: list[str], result: dict[str, Any]) -> None:
    for line in lines:
        try:
            item = json.loads(line)
        except Exception:
            continue
        if isinstance(item, dict):
            item.setdefault("host", result["name"])
            result["history"].append(item)


def _parse_containers(lines: list[str], result: dict[str, Any], host: dict[str, Any]) -> None:
    protected_c = set(host.get("protected_containers", []))
    for line in lines:
        if "|" not in line:
            continue
        parts = line.split("|")
        if len(parts) < 3:
            continue
        cname, status, rfor = parts[0], parts[1], parts[2]
        image = parts[3] if len(parts) > 3 else ""
        is_prot = cname in protected_c
        age_h = parse_container_age_hours(status, rfor)
        is_stale = (not is_prot) and age_h >= 24.0
        entry = {
            "id": parts[4] if len(parts) > 4 else "",
            "name": cname,
            "status": status,
            "running_for": rfor,
            "image": image,
            "protected": is_prot,
            "stale": is_stale,
            "age_hours": round(age_h, 1),
        }
        result["containers"].append(entry)
        if is_stale:
            result["stale_containers"].append(entry)


def _parse_processes(lines: list[str], result: dict[str, Any]) -> None:
    for line in lines:
        parts = line.strip().split(None, 5)
        if len(parts) < 5:
            continue
        try:
            pid = int(parts[0])
            pcpu = float(parts[1].replace(",", "."))
            pmem = float(parts[2].replace(",", "."))
        except ValueError:
            continue
        etime = parts[3]
        comm = parts[4]
        args = parts[5] if len(parts) > 5 else comm
        full = f"{comm} {args}"
        if SYSTEM_NOISE_RE.search(args) or SYSTEM_NOISE_RE.search(comm):
            continue
        is_workload = bool(WORKLOAD_RE.search(full))
        if pcpu >= 15.0 or (is_workload and (pcpu >= 2.0 or pmem >= 1.5)):
            first_arg = args.split()[0] if args.strip() else comm
            proc_name = Path(first_arg).name if "/" in first_arg else Path(comm).name
            result["active_procs"].append({
                "pid": pid,
                "pcpu": round(pcpu, 1),
                "pmem": round(pmem, 1),
                "etime": etime,
                "comm": proc_name,
                "args": args[:160],
            })


def _host_state(result: dict[str, Any], host: dict[str, Any]) -> str:
    total_workload_cpu = sum(p["pcpu"] for p in result["active_procs"])
    load1 = result["load"][0] if result["load"] else 0.0
    cores = max(1, result["cores"])
    max_jobs = result["max_jobs"]
    active_slots = len(result["jobs"]) + int(result.get("starting_jobs", 0))
    busy_cpu_pct = float(host.get("busy_cpu_pct", cores * 40.0))
    min_free_ram_gb = float(host.get("min_free_ram_gb", 2.5))

    if result["exclusive_lock"] or any(j.get("exclusive") for j in result["jobs"]):
        return "exclusive"
    if (
        active_slots >= max_jobs
        or total_workload_cpu >= busy_cpu_pct
        or load1 >= cores * 0.65
        or result["ram_avail_gb"] < min_free_ram_gb
    ):
        return "busy"
    if active_slots > 0 or result["active_procs"]:
        return "light"
    return "idle"


def probe_host(
    host: dict[str, Any],
    include_rex: bool = True,
    timeout: int = 6,
    history_n: int = 0,
    affinity_dir: str = "",
) -> dict[str, Any]:
    t0 = time.monotonic()
    script = f"HIST_N={max(0, int(history_n))}\nAFF_DIR={shlex.quote(affinity_dir)}\n" + PROBE_SCRIPT
    rc, out, err, transport = remote_exec(host, script, timeout=timeout)
    probe_ms = int((time.monotonic() - t0) * 1000)

    result = _empty_host_status(host)
    result["transport"] = transport
    result["probe_ms"] = probe_ms
    result["reachable"] = rc == 0 and "===META===" in out
    if not result["reachable"]:
        result["error"] = err.strip() or (f"exit {rc}" if rc else "missing probe metadata")
        return result

    sections = _probe_sections(out)
    now_ts = _parse_metadata(sections["META"], result)
    _parse_jobs(sections["JOBS"], result, now_ts)
    _parse_history(sections["HIST"], result)
    _parse_containers(sections["DOCKER"], result, host)
    _parse_processes(sections["PROCS"], result)
    if include_rex:
        result["rex_blocks"] = probe_rex_blocks(host)
    result["state"] = _host_state(result, host)
    return result


def _completed_probes(
    hosts: list[dict[str, Any]],
    include_rex: bool,
    timeout: int,
    history_n: int,
    affinity_dir: str = "",
) -> Iterator[tuple[int, dict[str, Any]]]:
    """Publish each result once. Keep the configured index for ordered consumers."""
    with concurrent.futures.ThreadPoolExecutor(max_workers=len(hosts) or 1) as pool:
        pending = {
            pool.submit(probe_host, host, include_rex, timeout, history_n, affinity_dir): index
            for index, host in enumerate(hosts)
        }
        for future in concurrent.futures.as_completed(pending):
            index = pending[future]
            try:
                status = future.result()
            except Exception as exc:
                # A malformed response from one machine must not hide the rest.
                # Use only identity fields in case a numeric setting itself was invalid.
                host = hosts[index]
                status = _empty_host_status({
                    "name": host["name"], "ssh": host["ssh"], "os": host["os"], "arch": host["arch"],
                    "short_name": host.get("short_name", ""),
                })
                status["error"] = f"probe failed: {exc}"
            yield index, status


def probe_all(
    hosts: list[dict[str, Any]],
    include_rex: bool = True,
    timeout: int = 6,
    history_n: int = 0,
    affinity_dir: str = "",
) -> list[dict[str, Any]]:
    # Preserve catalog order, including ties in the automatic host selection.
    rows = dict(_completed_probes(hosts, include_rex, timeout, history_n, affinity_dir))
    return [rows[i] for i in range(len(hosts))]


# ---------- Formatting helpers ----------

def fmt_duration(seconds: int) -> str:
    if seconds < 60:
        return f"{seconds}s"
    if seconds < 3600:
        return f"{seconds // 60}m{seconds % 60:02d}s"
    h = seconds // 3600
    m = (seconds % 3600) // 60
    return f"{h}h{m:02d}m"


def supports_color() -> bool:
    return sys.stdout.isatty() and os.environ.get("NO_COLOR") is None


def colorize(text: str, state: str) -> str:
    if not supports_color():
        return text
    codes = {
        "idle": "\033[32m",
        "light": "\033[36m",
        "busy": "\033[33m",
        "exclusive": "\033[31;1m",
        "offline": "\033[90m",
        "dim": "\033[90m",
        "bold": "\033[1m",
    }
    c = codes.get(state, "")
    return f"{c}{text}\033[0m" if c else text


def render_status_table(results: list[dict[str, Any]]) -> str:
    lines: list[str] = []
    now_str = datetime.datetime.now().strftime("%H:%M:%S")
    lines.append(colorize(f"FLEET STATUS  ({now_str})", "bold"))
    lines.append("")
    header = f"{'HOST':<8} {'STATE':<10} {'SLOTS':<6} {'LOAD':<11} {'RAM':<13} {'DISK FREE':<11} {'DOCKER':<10} {'WORKLOAD'}"
    lines.append(header)
    lines.append("-" * len(header))

    for r in results:
        name = r["name"]
        st = r["state"]
        if not r["reachable"]:
            off_pad = colorize(f"{'offline':<10}", "offline")
            lines.append(f"{name:<8} {off_pad} {'-':<6} {'-':<11} {'-':<13} {'-':<11} {'-':<10} {r.get('error') or 'unreachable'}")
            continue

        active_slots = len(r["jobs"]) + int(r.get("starting_jobs", 0))
        slots_s = "LOCK" if st == "exclusive" else f"{active_slots}/{r.get('max_jobs', 2)}"
        load_s = f"{r['load'][0]:.2f}/{r['cores']}c"
        ram_s = f"{r['ram_used_gb']:.1f}/{r['ram_total_gb']:.0f}G"
        disk_s = f"{r['disk_free_gb']:.0f}G ({r['disk_used_pct']}%)"
        n_c = len(r["containers"])
        n_stale = len(r["stale_containers"])
        dock_s = f"{n_c} up" + (f" ({n_stale}!)" if n_stale else "")

        summary_parts: list[str] = []
        for j in r["jobs"]:
            tag = "EXCL " if j.get("exclusive") else ""
            caller = j.get("caller", "?")
            proj = j.get("project", "")
            lbl = j.get("label", j.get("id", ""))
            summary_parts.append(f"[{tag}{caller}] {proj}/{lbl} ({fmt_duration(j.get('elapsed_s', 0))})")
        if not r["jobs"] and r["active_procs"]:
            top_p = r["active_procs"][0]
            summary_parts.append(f"untracked: {top_p['comm']} {top_p['pcpu']:.0f}% ({top_p['etime']})")
        if not summary_parts:
            summary_parts.append("idle")

        st_pad = f"{st:<10}"
        lines.append(
            f"{name:<8} {colorize(st_pad, st)} {slots_s:<6} {load_s:<11} {ram_s:<13} {disk_s:<11} {dock_s:<10} {'; '.join(summary_parts)}"
        )

        # Extra details indented beneath active hosts
        for j in r["jobs"]:
            cmd_short = re.sub(r"^/(home|Users)/[^/]+/", "~/", str(j.get("cmd", "")))
            cmd_short = re.sub(r" /(home|Users)/[^/]+/", " ~/", cmd_short)
            meta_bits = [f"pid={j.get('pid')}"]
            if j.get("branch"):
                meta_bits.append(f"branch={j['branch']}")
            if j.get("cwd"):
                meta_bits.append(f"cwd={j['cwd']}")
            lines.append(f"         job  {j.get('id')}  {'  '.join(meta_bits)}")
            lines.append(f"              cmd: {cmd_short[:100]}")
        for p in r["active_procs"][:3]:
            lines.append(f"         proc pid={p['pid']} cpu={p['pcpu']}% mem={p['pmem']}% {p['comm']}: {p['args'][:90]}")
        active_temp = [c for c in r["containers"] if not c["protected"] and not c["stale"]]
        if active_temp:
            temp_str = ", ".join(f"{c['name']} ({c['status']})" for c in active_temp[:6])
            lines.append(f"         temp docker: {temp_str}")
        if r["rex_blocks"]:
            blk_str = ", ".join(f"{b['session']}:{b['label']}" for b in r["rex_blocks"][:5])
            lines.append(f"         rex  {blk_str}")
        if n_stale:
            stale_names = ", ".join(c["name"] for c in r["stale_containers"][:5])
            lines.append(f"         stale docker (>24h): {stale_names}")

    return "\n".join(lines)


def render_swiftbar(results: list[dict[str, Any]]) -> str:
    state_icon = {"idle": "🟢", "light": "🔵", "busy": "🟠", "exclusive": "🔴", "offline": "⚫"}

    title_parts = []
    for r in results:
        sn = r.get("short_name") or r["name"][:4].upper()
        if not r["reachable"]:
            title_parts.append(f"{sn}:off")
        elif r["state"] == "exclusive":
            title_parts.append(f"{sn}:EXCL")
        else:
            top_cpu = int(sum(p["pcpu"] for p in r["active_procs"]))
            if r["jobs"]:
                title_parts.append(f"{sn}:{len(r['jobs'])}j")
            elif top_cpu >= 15:
                title_parts.append(f"{sn}:{top_cpu}%")
            else:
                title_parts.append(f"{sn}:ok")

    out = [" ".join(title_parts), "---"]
    for r in results:
        ic = state_icon.get(r["state"], "⚪")
        if not r["reachable"]:
            out.append(f"{ic} {r['name']} — offline")
            continue
        out.append(
            f"{ic} {r['name']} ({r['state']}) — load {r['load'][0]:.2f}/{r['cores']}c · "
            f"RAM {r['ram_used_gb']:.1f}/{r['ram_total_gb']:.0f}G · disk {r['disk_free_gb']:.0f}G free"
        )
        for j in r["jobs"]:
            ex = " [EXCL]" if j.get("exclusive") else ""
            out.append(f"-- [{j.get('caller')}] {j.get('project')}/{j.get('label')}{ex} ({fmt_duration(j.get('elapsed_s', 0))})")
        for p in r["active_procs"][:4]:
            out.append(f"-- proc: {p['comm']} {p['pcpu']:.0f}% CPU ({p['etime']})")
        if r["containers"]:
            out.append(f"-- Docker ({len(r['containers'])} up, {len(r['stale_containers'])} stale)")
            for c in r["containers"][:12]:
                mark = " ⚠️ stale" if c["stale"] else ""
                out.append(f"---- {c['name']}: {c['status']}{mark}")
    out.append("---")
    out.append("Refresh | refresh=true")
    return "\n".join(out)


# ---------- Host selection ----------

def pick_best_host(
    hosts: list[dict[str, Any]],
    needs: list[str],
    min_ram_gb: float = 0.0,
    prefer_fast_single: bool = False,
    exclude: set[str] | None = None,
    exclusive: bool = False,
    affinity_dir: str = "",
) -> tuple[dict[str, Any] | None, list[dict[str, Any]], str]:
    """Probe hosts and return (winner, all probe results, reason).

    `exclude` skips hosts that already refused admission. `exclusive` rejects hosts with
    active jobs. `affinity_dir` favours hosts that already hold a warm copy of the project.
    """
    skip = exclude or set()
    candidates = [h for h in hosts if h["name"] not in skip]
    results = probe_all(candidates, include_rex=False, affinity_dir=affinity_dir) if candidates else []
    by_name = {h["name"]: h for h in hosts}
    scored: list[tuple[float, dict[str, Any]]] = []
    rejections: list[str] = []

    needs_set = {n.strip().lower() for n in needs if n.strip()}

    for r in results:
        h = by_name[r["name"]]
        max_jobs = max(1, int(r.get("max_jobs", h.get("max_jobs", 2))))
        min_free_disk_gb = float(r.get("min_free_disk_gb", h.get("min_free_disk_gb", 15.0)))
        if not r["reachable"]:
            if SSH_BLOCKED_NOTE in str(r.get("error") or ""):
                rejections.append(f"{r['name']}: ssh blocked locally")
            else:
                rejections.append(f"{r['name']}: offline")
            continue
        if r["state"] == "exclusive":
            rejections.append(f"{r['name']}: exclusive lock active")
            continue
        active_slots = len(r["jobs"]) + int(r.get("starting_jobs", 0))
        if active_slots >= max_jobs:
            rejections.append(f"{r['name']}: slots full ({active_slots}/{max_jobs})")
            continue
        if exclusive and active_slots > 0:
            rejections.append(f"{r['name']}: {active_slots} active job(s), cannot take --exclusive")
            continue
        if r["disk_free_gb"] < min_free_disk_gb:
            rejections.append(f"{r['name']}: low disk {r['disk_free_gb']}G < {min_free_disk_gb}G")
            continue
        caps = {c.lower() for c in h.get("capabilities", [])}
        missing = needs_set - caps
        if missing:
            rejections.append(f"{r['name']}: missing {','.join(sorted(missing))}")
            continue
        if min_ram_gb > 0 and r["ram_avail_gb"] < min_ram_gb:
            rejections.append(f"{r['name']}: avail RAM {r['ram_avail_gb']}G < {min_ram_gb}G")
            continue

        # Lower score = better
        cores = max(1, r["cores"])
        load_ratio = r["load"][0] / cores
        state_pen = {"idle": 0.0, "light": 2.0, "busy": 10.0}.get(r["state"], 50.0)
        job_pen = (active_slots / max_jobs) * 4.0
        proc_pen = sum(p["pcpu"] for p in r["active_procs"]) / (cores * 25.0)
        pref_pen = 0.0
        is_primary = bool(h.get("primary", False))
        if prefer_fast_single and "fast-single-core" in caps:
            pref_pen -= 1.5
        elif ("docker" in needs_set or "heavy-ram" in needs_set) and (is_primary or "heavy-ram" in caps):
            pref_pen -= 2.5
        elif not needs_set and is_primary:
            pref_pen -= 1.0
        if r.get("affinity"):
            # A warm project copy (installed deps, build cache) usually outweighs a lightly loaded host.
            pref_pen -= 3.0
        prio_pen = h.get("overflow_priority", 5) * 0.05

        score = state_pen + load_ratio * 2.0 + job_pen + proc_pen + pref_pen + prio_pen
        scored.append((score, r))

    if not scored:
        blocked = [r for r in results if SSH_BLOCKED_NOTE in str(r.get("error") or "")]
        if results and len(blocked) == len(results):
            # Every probe failed on this machine, not on the workers: say so instead of "offline".
            return None, results, (
                "local sandbox blocks ssh, the workers are not offline: "
                "rerun this command with network access (sandbox escalation)"
            )
        return None, results, "; ".join(rejections) or "no available hosts"

    scored.sort(key=lambda x: x[0])
    winner = scored[0][1]
    winner_slots = len(winner["jobs"]) + int(winner.get("starting_jobs", 0))
    reason = (
        f"state={winner['state']}, slots={winner_slots}/{winner.get('max_jobs', 2)}, "
        f"load={winner['load'][0]:.2f}/{winner['cores']}c, avail_ram={winner['ram_avail_gb']}G, "
        f"disk_free={winner['disk_free_gb']}G"
    )
    return winner, results, reason


# ---------- Context detection ----------

def detect_caller() -> str:
    env = os.environ
    explicit = env.get("FLEET_CALLER", "").strip()
    if explicit:
        return explicit
    if env.get("CLAUDECODE") or env.get("CLAUDE_CODE_ENTRYPOINT"):
        return "claude"
    if any(k.startswith("CODEX_") for k in env):
        return "codex"
    if env.get("AGY_SESSION") or any(k.startswith("ANTIGRAVITY_") for k in env):
        return "agy"
    if env.get("PI_SESSION") or env.get("PI_CODING_AGENT"):
        return "pi"
    if env.get("CURSOR_AGENT"):
        return "cursor"
    if env.get("OPENCODE") or any(k.startswith("OPENCODE_") for k in env):
        return "opencode"
    if env.get("GEMINI_CLI"):
        return "gemini"
    return "user"


SESSION_ENV_KEYS = (
    "FLEET_SESSION",
    "CLAUDE_CODE_SESSION_ID",
    "CODEX_THREAD_ID",
    "ANTIGRAVITY_CONVERSATION_ID",
    "ANTIGRAVITY_TRAJECTORY_ID",
    "AGY_SESSION",
    "OPENCODE_SESSION_ID",
    "PI_SESSION",
)


def detect_session() -> str:
    """Identify the agent conversation that launched a job (empty for a plain terminal)."""
    for key in SESSION_ENV_KEYS:
        val = os.environ.get(key, "").strip()
        if len(val) >= 6 or (key == "FLEET_SESSION" and val):
            return re.sub(r"[^A-Za-z0-9._:-]+", "-", val)[:64]
    return ""


def detect_git_context(path: Path | None = None) -> dict[str, str]:
    """Return project (repository name, stable across worktrees), worktree, branch, toplevel."""
    base = Path(path) if path else Path.cwd()
    ctx = {"project": base.name, "worktree": "", "branch": "", "toplevel": ""}
    try:
        r = subprocess.run(
            ["git", "-C", str(base), "rev-parse", "--path-format=absolute", "--git-common-dir", "--show-toplevel"],
            capture_output=True,
            text=True,
            timeout=3,
        )
    except Exception:
        return ctx
    lines = r.stdout.splitlines() if r.returncode == 0 else []
    if len(lines) < 2:
        return ctx
    common, top = Path(lines[0]), Path(lines[1])
    ctx["toplevel"] = str(top)
    if common.name == ".git":
        ctx["project"] = common.parent.name
        if top != common.parent:
            ctx["worktree"] = top.name
    else:
        name = common.name
        ctx["project"] = name[:-4] if name.endswith(".git") else name
        if top.name != ctx["project"]:
            ctx["worktree"] = top.name
    try:
        b = subprocess.run(
            ["git", "-C", str(base), "rev-parse", "--abbrev-ref", "HEAD"],
            capture_output=True,
            text=True,
            timeout=2,
        )
        if b.returncode == 0:
            ctx["branch"] = b.stdout.strip()
    except Exception:
        pass
    return ctx


def detect_git_revision(path: Path, ignore: list[str] | None = None) -> dict[str, Any]:
    """Return {commit, dirty} for the tree at `path` ({} outside a git repository).

    `dirty` is true when the tree has uncommitted or untracked (not ignored) files. Those files
    are part of a `--sync` copy, so a job result then does not match the commit alone.
    Paths that match `ignore` (the sync exclude patterns) are not copied and do not count.
    """
    try:
        head = subprocess.run(
            ["git", "-C", str(path), "rev-parse", "--verify", "HEAD^{commit}"],
            capture_output=True,
            text=True,
            timeout=3,
        )
    except Exception:
        return {}
    if head.returncode != 0 or not head.stdout.strip():
        return {}
    rev: dict[str, Any] = {"commit": head.stdout.strip()}
    try:
        st = subprocess.run(
            ["git", "-C", str(path), "status", "--porcelain", "-z", "--", "."],
            capture_output=True,
            timeout=15,
        )
        if st.returncode == 0:
            dirty = False
            skip_next = False
            for raw in st.stdout.split(b"\x00"):
                if skip_next:
                    # Second path of a rename or copy entry (the original name).
                    skip_next = False
                    continue
                if len(raw) < 4:
                    continue
                status = raw[:2].decode("ascii", errors="replace")
                rel = raw[3:].decode("utf-8", errors="surrogateescape")
                skip_next = status[0] in "RC"
                if ignore and _matches_sync_pattern(rel.rstrip("/"), ignore):
                    continue
                dirty = True
                break
            rev["dirty"] = dirty
    except Exception:
        pass
    return rev


def fmt_revision(rev: dict[str, Any]) -> str:
    commit = str(rev.get("commit") or "")
    if not commit:
        return ""
    return commit[:10] + (" + uncommitted changes" if rev.get("dirty") else "")


PROFILE_NAME = ".fleet.json"
ENV_KEY_RE = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*$")


def sync_dir_name(local: Path, git_ctx: dict[str, str]) -> str:
    """Remote directory name under ~/fleet-work for `fleet run --sync`.

    A linked git worktree gets `<project>-<worktree>`: worktree folders often share
    generic names, and two projects must not share one remote copy.
    """
    project = git_ctx.get("project", "")
    worktree = git_ctx.get("worktree", "")
    if project and worktree and git_ctx.get("toplevel") == str(local) and not worktree.startswith(project):
        return f"{project}-{worktree}"
    return local.name


def load_profile(start: Path, toplevel: str = "", json_mode: bool = False) -> tuple[dict[str, Any], Path | None]:
    """Load the optional project profile (.fleet.json) from `start` or the git toplevel.

    Keys: need (list), min_ram_gb, fast_single, cache (bool), env (object), setup (string, runs
    before the command on `--sync` runs), cwd (subdirectory), timeout (seconds, 0 = no limit),
    sync {exclude, isolated, include_env}.
    """
    candidates = [Path(start) / PROFILE_NAME]
    if toplevel and Path(toplevel) != Path(start):
        candidates.append(Path(toplevel) / PROFILE_NAME)
    for cand in candidates:
        if not cand.is_file():
            continue
        try:
            data = json.loads(cand.read_text(encoding="utf-8"))
        except Exception as exc:
            die(f"Invalid profile {cand}: {exc}", json_mode=json_mode)
        if not isinstance(data, dict):
            die(f"Invalid profile {cand}: expected a JSON object", json_mode=json_mode)
        env = data.get("env", {})
        if not isinstance(env, dict) or any(not ENV_KEY_RE.match(str(k)) for k in env):
            die(f"Invalid profile {cand}: `env` must map variable names to values", json_mode=json_mode)
        data["env"] = {str(k): str(v) for k, v in env.items()}
        need = data.get("need", [])
        if not isinstance(need, list):
            die(f"Invalid profile {cand}: `need` must be a list", json_mode=json_mode)
        data["need"] = [str(n) for n in need]
        if "sync" in data and not isinstance(data["sync"], dict):
            die(f"Invalid profile {cand}: `sync` must be an object", json_mode=json_mode)
        if not isinstance(data.get("sync", {}).get("include_env", False), bool):
            die(f"Invalid profile {cand}: `sync.include_env` must be a boolean", json_mode=json_mode)
        limit = data.get("timeout", 0)
        if isinstance(limit, bool) or not isinstance(limit, (int, float)) or limit < 0:
            die(f"Invalid profile {cand}: `timeout` must be a number of seconds (0 = no limit)", json_mode=json_mode)
        data["timeout"] = int(limit)
        return data, cand
    return {}, None


# ---------- Remote wrapper script for `fleet run` ----------

def build_remote_wrapper(
    *,
    meta: dict[str, Any],
    cwd: str,
    cmd_str: str,
    exclusive: bool,
    force: bool,
    env_vars: dict[str, str] | None = None,
    use_cache: bool = False,
    setup_cmd: str = "",
    timeout_s: int = 0,
    work_dir: str = "",
    rm_work_dir: bool = False,
) -> str:
    """POSIX sh wrapper preserving exact exit code, log file, lock, and job registry.

    `timeout_s` stops the job (exit 124) after that many seconds. `work_dir` is the synced
    project copy, exported as $FLEET_WORK_DIR. With `rm_work_dir` a one-off copy is removed
    after a successful job; a failed job keeps it for inspection.
    """
    job_id = str(meta["id"])
    meta_template = json.dumps(meta, ensure_ascii=False, separators=(",", ":"))
    excl_flag = "1" if exclusive else "0"
    force_flag = "1" if force else "0"
    q_cwd = shlex.quote(cwd)
    q_job_id = shlex.quote(job_id)
    q_meta = shlex.quote(meta_template)
    if setup_cmd:
        # A failed setup leaves a marker, so the result names the `setup` step and not the command.
        run_cmd = (
            f"( {setup_cmd}\n) || {{ __fleet_rc=$?; "
            ': > "$HOME/.local/state/fleet/jobs/$FLEET_JOB_ID.setupfail"; exit $__fleet_rc; }\n'
            f"{cmd_str}"
        )
    else:
        run_cmd = cmd_str
    q_cmd = shlex.quote(run_cmd)
    q_work = shlex.quote(work_dir)
    rm_flag = "1" if (rm_work_dir and work_dir) else "0"
    limit_s = max(0, int(timeout_s))

    env_lines: list[str] = []
    if use_cache:
        cache_slug = re.sub(r"[^A-Za-z0-9._-]+", "-", str(meta.get("project", ""))).strip("-") or "default"
        env_lines += [
            'FLEET_CACHE="$HOME/fleet-cache"',
            'mkdir -p "$FLEET_CACHE/bundle" "$FLEET_CACHE/npm" "$FLEET_CACHE/yarn" "$FLEET_CACHE/uv" '
            f'"$FLEET_CACHE/pip" "$FLEET_CACHE/cargo-target/{cache_slug}" 2>/dev/null || true',
            'export BUNDLE_PATH="${BUNDLE_PATH:-$FLEET_CACHE/bundle}"',
            'export npm_config_cache="${npm_config_cache:-$FLEET_CACHE/npm}"',
            'export YARN_CACHE_FOLDER="${YARN_CACHE_FOLDER:-$FLEET_CACHE/yarn}"',
            'export UV_CACHE_DIR="${UV_CACHE_DIR:-$FLEET_CACHE/uv}"',
            'export PIP_CACHE_DIR="${PIP_CACHE_DIR:-$FLEET_CACHE/pip}"',
            f'export CARGO_TARGET_DIR="${{CARGO_TARGET_DIR:-$FLEET_CACHE/cargo-target/{cache_slug}}}"',
        ]
    for key, val in (env_vars or {}).items():
        if ENV_KEY_RE.match(key):
            env_lines.append(f"export {key}={shlex.quote(str(val))}")
    env_block = "\n".join(env_lines)

    return f'''#!/bin/sh
export PATH="$HOME/.local/share/mise/shims:/opt/homebrew/bin:/usr/local/bin:$HOME/.local/bin:$HOME/.cargo/bin:$HOME/.rbenv/shims:$HOME/.bun/bin:$PATH"
STATE="$HOME/.local/state/fleet"
JDIR="$STATE/jobs"
LDIR="$STATE/logs"
RES_DIR="$STATE/results"
EXCL="$STATE/exclusive.lock"
HIST="$STATE/history.jsonl"

JOB_ID={q_job_id}
OUT_DIR="$STATE/out/$JOB_ID"
mkdir -p "$JDIR" "$LDIR" "$RES_DIR" "$OUT_DIR"
chmod 700 "$STATE" "$JDIR" "$LDIR" "$RES_DIR" "$OUT_DIR" 2>/dev/null || true

export FLEET_JOB_ID="$JOB_ID"
export FLEET_OUT="$OUT_DIR"
LOG_FILE="$LDIR/$JOB_ID.log"
RES_FILE="$RES_DIR/$JOB_ID.json"
JOB_FILE="$JDIR/$JOB_ID.json"
PGID_FILE="$JDIR/$JOB_ID.pgid"
START_MARKER="$JDIR/$JOB_ID.starting"
RC_FILE="$LDIR/$JOB_ID.rc"
RUNNER_FILE="$LDIR/$JOB_ID.run.sh"
SETUP_MARK="$JDIR/$JOB_ID.setupfail"
EXCL_REQ={excl_flag}
FORCE={force_flag}
TIMEOUT_S={limit_s}
WORK_DIR={q_work}
case "$WORK_DIR" in
  "~") WORK_DIR="$HOME" ;;
  "~/"*) WORK_DIR="$HOME/${{WORK_DIR#"~/"}}" ;;
esac
RM_WORK={rm_flag}
START_TS="$(date +%s)"
BASE_META={q_meta}
PREFIX="$(printf '%s' "$BASE_META" | sed 's/}}$//')"
LOCK_OWNED=0
CLEANED=0

if [ -d "$EXCL" ]; then
  LOCK_JOB="$(cat "$EXCL/job_id" 2>/dev/null || true)"
  if [ "$EXCL_REQ" = "1" ] && [ "$LOCK_JOB" = "$JOB_ID" ]; then
    printf '%s' "$$" > "$EXCL/pid"
    printf '%s' "$BASE_META" > "$EXCL/meta"
    rm -f "$EXCL/pending_ts" 2>/dev/null || true
    LOCK_OWNED=1
  elif [ "$FORCE" != "1" ]; then
    LPID="$(cat "$EXCL/pid" 2>/dev/null || true)"
    LPTS="$(cat "$EXCL/pending_ts" 2>/dev/null || true)"
    NOW_CHK="$(date +%s)"
    if [ -n "$LPID" ] && kill -0 "$LPID" 2>/dev/null; then
      echo "FLEET_LOCKED: host has active exclusive lock (pid=$LPID)" >&2
      rm -f "$START_MARKER" "$RUNNER_FILE" 2>/dev/null || true
      exit 75
    elif [ -n "$LPTS" ] && [ $((NOW_CHK - LPTS)) -lt 30 ]; then
      echo "FLEET_LOCKED: host has pending exclusive lock" >&2
      rm -f "$START_MARKER" "$RUNNER_FILE" 2>/dev/null || true
      exit 75
    else
      rm -rf "$EXCL" 2>/dev/null || true
    fi
  fi
fi

if [ "$EXCL_REQ" = "1" ] && [ "$LOCK_OWNED" != "1" ]; then
  if [ "$FORCE" != "1" ]; then
    for f in "$JDIR"/*.json; do
      [ -f "$f" ] || continue
      OPID="$(sed -n 's/.*"pid"[[:space:]]*:[[:space:]]*\\([0-9][0-9]*\\).*/\\1/p' "$f" | head -n 1)"
      if [ -n "$OPID" ] && kill -0 "$OPID" 2>/dev/null; then
        echo "FLEET_BUSY: job $(basename "$f" .json) (pid=$OPID) is active" >&2
        rm -f "$START_MARKER" "$RUNNER_FILE" 2>/dev/null || true
        exit 75
      else
        rm -f "$f" "${{f%.json}}.pgid" 2>/dev/null || true
      fi
    done
  fi
  if ! mkdir "$EXCL" 2>/dev/null; then
    if [ "$FORCE" != "1" ]; then
      echo "FLEET_LOCKED: could not acquire exclusive lock" >&2
      rm -f "$START_MARKER" "$RUNNER_FILE" 2>/dev/null || true
      exit 75
    fi
  fi
  printf '%s' "$$" > "$EXCL/pid"
  printf '%s' "$JOB_ID" > "$EXCL/job_id"
  printf '%s' "$BASE_META" > "$EXCL/meta"
  rm -f "$EXCL/pending_ts" 2>/dev/null || true
  LOCK_OWNED=1
fi

printf '%s,"pid":%s,"started_at":%s,"log":"%s","out_dir":"%s"}}\\n' "$PREFIX" "$$" "$START_TS" "$LOG_FILE" "$OUT_DIR" > "$JOB_FILE"
chmod 600 "$JOB_FILE" 2>/dev/null || true
rm -f "$START_MARKER" 2>/dev/null || true

cleanup() {{
  SIG_RC=$?
  [ "$CLEANED" = "1" ] && return
  CLEANED=1
  if [ ! -f "$RC_FILE" ]; then
    if [ -f "$PGID_FILE" ]; then
      CPGID="$(cat "$PGID_FILE" 2>/dev/null || true)"
      if [ -n "$CPGID" ]; then
        kill -TERM "-$CPGID" 2>/dev/null || true
      fi
    fi
    if command -v docker >/dev/null 2>&1; then
      DCIDS="$(docker ps -q --filter "label=fleet.job=$JOB_ID" 2>/dev/null || true)"
      if [ -n "$DCIDS" ]; then
        docker rm -f $DCIDS >/dev/null 2>&1 || true
      fi
    fi
  fi
  FINAL_RC="$SIG_RC"
  if [ -f "$RC_FILE" ]; then
    FINAL_RC="$(cat "$RC_FILE" 2>/dev/null || echo "$SIG_RC")"
    rm -f "$RC_FILE" 2>/dev/null || true
  fi
  FAILED_STAGE=""
  STAGE_JSON=""
  if [ -f "$SETUP_MARK" ]; then
    FAILED_STAGE="setup"
    STAGE_JSON=',"failed_stage":"setup"'
    rm -f "$SETUP_MARK" 2>/dev/null || true
  fi
  END_TS="$(date +%s)"
  DUR=$((END_TS - START_TS))
  RES_WRITTEN=0
  if command -v python3 >/dev/null 2>&1; then
    if python3 - "$RES_FILE" "$OUT_DIR" "$BASE_META" "$$" "$START_TS" "$END_TS" "$DUR" "$FINAL_RC" "$LOG_FILE" "$FAILED_STAGE" <<'__FLEET_RES_PY__'
import hashlib, json, os, sys
res_file, out_dir, base_meta, pid_s, start_s, end_s, dur_s, rc_s, log_file, failed_stage = sys.argv[1:11]
meta = json.loads(base_meta)
if failed_stage:
    meta["failed_stage"] = failed_stage
artifacts = []
if os.path.isdir(out_dir):
    for root, dirnames, filenames in os.walk(out_dir, followlinks=False):
        dirnames[:] = sorted(d for d in dirnames if not os.path.islink(os.path.join(root, d)))
        for fn in sorted(filenames):
            full = os.path.join(root, fn)
            if os.path.islink(full) or not os.path.isfile(full):
                continue
            rel = os.path.relpath(full, out_dir).replace(os.sep, "/")
            h = hashlib.sha256()
            size = 0
            with open(full, "rb") as fp:
                while True:
                    chunk = fp.read(65536)
                    if not chunk:
                        break
                    h.update(chunk)
                    size += len(chunk)
            artifacts.append({{"path": rel, "size": size, "sha256": h.hexdigest()}})
meta.update({{
    "schema_version": 1,
    "pid": int(pid_s),
    "started_at": int(start_s),
    "finished_at": int(end_s),
    "duration_s": int(dur_s),
    "exit_code": int(rc_s),
    "log": log_file,
    "out_dir": out_dir,
    "result": res_file,
    "artifacts": artifacts,
}})
tmp_file = res_file + ".tmp." + str(os.getpid())
with open(tmp_file, "w", encoding="utf-8") as f:
    print(json.dumps(meta, ensure_ascii=False, separators=(",", ":")), file=f)
os.chmod(tmp_file, 0o600)
os.replace(tmp_file, res_file)
__FLEET_RES_PY__
    then
      RES_WRITTEN=1
    fi
  fi
  if [ "$RES_WRITTEN" != "1" ]; then
    RES_TMP="$RES_FILE.tmp.$$"
    printf '%s%s,"schema_version":1,"pid":%s,"started_at":%s,"finished_at":%s,"duration_s":%s,"exit_code":%s,"log":"%s","out_dir":"%s","result":"%s","artifacts":[]}}\\n' \
      "$PREFIX" "$STAGE_JSON" "$$" "$START_TS" "$END_TS" "$DUR" "$FINAL_RC" "$LOG_FILE" "$OUT_DIR" "$RES_FILE" > "$RES_TMP"
    chmod 600 "$RES_TMP" 2>/dev/null || true
    mv -f "$RES_TMP" "$RES_FILE" 2>/dev/null || true
  fi
  printf '%s%s,"pid":%s,"started_at":%s,"finished_at":%s,"duration_s":%s,"exit_code":%s,"log":"%s","out_dir":"%s","result":"%s"}}\\n' \
    "$PREFIX" "$STAGE_JSON" "$$" "$START_TS" "$END_TS" "$DUR" "$FINAL_RC" "$LOG_FILE" "$OUT_DIR" "$RES_FILE" >> "$HIST"
  rm -f "$JOB_FILE" "$PGID_FILE" "$START_MARKER" "$RUNNER_FILE" 2>/dev/null || true
  if [ "$EXCL_REQ" = "1" ] && [ -d "$EXCL" ]; then
    LPID="$(cat "$EXCL/pid" 2>/dev/null || true)"
    LJOB="$(cat "$EXCL/job_id" 2>/dev/null || true)"
    if [ "$LPID" = "$$" ] || [ "$LJOB" = "$JOB_ID" ] || [ -z "$LPID" ]; then
      rm -rf "$EXCL" 2>/dev/null || true
    fi
  fi
  if [ "$RM_WORK" = "1" ] && [ "$FINAL_RC" = "0" ]; then
    # One-off copy of a successful job: remove it. Only a direct child of ~/fleet-work qualifies.
    WNAME="${{WORK_DIR#"$HOME/fleet-work/"}}"
    case "$WNAME" in
      ""|"$WORK_DIR"|*/*|.|..) ;;
      *)
        cd "$HOME" 2>/dev/null || true
        rm -rf -- "$WORK_DIR" 2>/dev/null || true
        if [ -e "$WORK_DIR" ] && command -v docker >/dev/null 2>&1; then
          # Containers may leave root-owned files that the user cannot delete.
          docker run --rm --network none -v "$HOME/fleet-work:/fw" alpine rm -rf -- "/fw/$WNAME" >/dev/null 2>&1 || true
        fi
        ;;
    esac
  fi
  exit "$FINAL_RC"
}}
trap cleanup EXIT INT TERM HUP

TARGET_CWD={q_cwd}
if [ -n "$TARGET_CWD" ]; then
  case "$TARGET_CWD" in
    "~") TARGET_CWD="$HOME" ;;
    "~/"*) TARGET_CWD="$HOME/${{TARGET_CWD#"~/"}}" ;;
  esac
  cd "$TARGET_CWD" || {{ echo "FLEET_ERROR: cannot cd to $TARGET_CWD" >&2; exit 2; }}
fi

if [ -n "$WORK_DIR" ]; then
  export FLEET_WORK_DIR="$WORK_DIR"
fi
{env_block}

rm -f "$RC_FILE" "$PGID_FILE" "$SETUP_MARK"
(
  if command -v python3 >/dev/null 2>&1; then
    python3 -c '
import os, signal, subprocess, sys
pgid_file, cmd, limit = sys.argv[1], sys.argv[2], int(sys.argv[3] or 0)
def _default_signals():
    # The detached runner ignores HUP/INT/QUIT; the job itself must see them as usual.
    for s in (signal.SIGHUP, signal.SIGINT, signal.SIGQUIT):
        signal.signal(s, signal.SIG_DFL)
proc = subprocess.Popen(["/bin/sh", "-c", cmd], start_new_session=True, preexec_fn=_default_signals)
with open(pgid_file, "w") as f:
    f.write(str(proc.pid))
def _fwd(signum, _frame):
    try:
        os.killpg(proc.pid, signum)
    except ProcessLookupError:
        pass
signal.signal(signal.SIGTERM, _fwd)
signal.signal(signal.SIGINT, _fwd)
try:
    rc = proc.wait(timeout=limit if limit > 0 else None)
except subprocess.TimeoutExpired:
    sys.stderr.write("[fleet] timeout: the job ran longer than %d s and was stopped\\n" % limit)
    sys.stderr.flush()
    for sig, grace in ((signal.SIGTERM, 10), (signal.SIGKILL, 5)):
        try:
            os.killpg(proc.pid, sig)
        except OSError:
            break
        try:
            proc.wait(timeout=grace)
            break
        except subprocess.TimeoutExpired:
            pass
    try:
        os.killpg(proc.pid, signal.SIGKILL)
    except OSError:
        pass
    sys.exit(124)
sys.exit(128 - rc if rc < 0 else rc)
' "$PGID_FILE" {q_cmd} "$TIMEOUT_S"
  else
    sh -c {q_cmd}
  fi
  printf '%s' "$?" > "$RC_FILE"
) 2>&1 | (umask 077; tee "$LOG_FILE")

FINAL_RC="$(cat "$RC_FILE" 2>/dev/null || echo 1)"
if [ "$TIMEOUT_S" -gt 0 ] && [ "$FINAL_RC" = "124" ] && command -v docker >/dev/null 2>&1; then
  DCIDS="$(docker ps -q --filter "label=fleet.job=$JOB_ID" 2>/dev/null || true)"
  if [ -n "$DCIDS" ]; then
    docker rm -f $DCIDS >/dev/null 2>&1 || true
  fi
fi
exit "$FINAL_RC"
'''


def ensure_rex_fleet_session(host: dict[str, Any]) -> str | None:
    if not REX_BIN or not host.get("rex"):
        return None
    try:
        r = subprocess.run(
            [REX_BIN, "-S", host["rex"], "--timeout", "5s", "session", "ls", "--json"],
            capture_output=True,
            text=True,
            timeout=7,
        )
        if r.returncode == 0:
            data = json.loads(r.stdout)
            for s in data.get("sessions", []):
                if s.get("label") == "fleet":
                    return s["session_id"]
        c = subprocess.run(
            [REX_BIN, "-S", host["rex"], "--timeout", "5s", "session", "new", "fleet", "--json"],
            capture_output=True,
            text=True,
            timeout=7,
        )
        if c.returncode == 0:
            data = json.loads(c.stdout)
            return data.get("session_id") or data.get("id") or "fleet"
    except Exception:
        return None
    return None


# ---------- Subcommand handlers ----------

def _streamed_hosts(
    selected: list[dict[str, Any]], args: argparse.Namespace, include_rex: bool, history_n: int,
) -> Iterator[tuple[int, dict[str, Any]]]:
    """Keep catalog indices stable while a monitor defers offline workers."""
    deferred = {tuple(pair) for pair in args.defer_offline}
    pending = []
    for index, host in enumerate(selected):
        if (host["name"], host["ssh"]) in deferred:
            row = _empty_host_status(host)
            row.update(transport="deferred", error="Waiting to retry")
            yield index, row
        else:
            pending.append((index, host))
    active = [host for _, host in pending]
    for pos, status in _completed_probes(active, include_rex, args.timeout, history_n):
        yield pending[pos][0], status


def cmd_status(args: argparse.Namespace, hosts: list[dict[str, Any]]) -> int:
    selected = resolve_hosts_arg(hosts, args.hosts)
    # JSON consumers poll often: the slower Rex block listing is opt-in there (--rex).
    include_rex = not args.no_rex and (args.rex or not args.json)
    history_n = max(0, int(args.history)) if args.json else 0
    if args.defer_offline and not args.stream:
        die("--defer-offline requires --stream", json_mode=args.json, code=2)
    if args.stream:
        if not args.json or args.compact or args.swiftbar:
            die("--stream requires --json without --compact or --swiftbar", json_mode=args.json, code=2)
        for index, status in _streamed_hosts(selected, args, include_rex, history_n):
            event = {"type": "host", "index": index, "host": status}
            print(json.dumps(event, ensure_ascii=False, separators=(",", ":")), flush=True)
        done = {"type": "done", "ok": True, "timestamp": int(time.time()), "count": len(selected)}
        print(json.dumps(done, separators=(",", ":")), flush=True)
        return 0
    results = probe_all(selected, include_rex=include_rex, timeout=args.timeout, history_n=history_n)
    if args.json:
        if getattr(args, "compact", False):
            compact_hosts = []
            for r in results:
                active_slots = len(r["jobs"]) + int(r.get("starting_jobs", 0))
                compact_hosts.append({
                    "name": r["name"],
                    "reachable": r["reachable"],
                    "state": r["state"],
                    "slots": f"{active_slots}/{r.get('max_jobs', 2)}" if r["reachable"] else "-",
                    "max_jobs": r.get("max_jobs", 2),
                    "load1": r["load"][0] if r["load"] else 0.0,
                    "cores": r["cores"],
                    "cpu_pct": r["cpu_pct"],
                    "ram_avail_gb": r["ram_avail_gb"],
                    "ram_total_gb": r["ram_total_gb"],
                    "disk_free_gb": r["disk_free_gb"],
                    "disk_used_pct": r["disk_used_pct"],
                    "capabilities": r.get("capabilities", []),
                    "jobs": [
                        {
                            "id": j.get("id"),
                            "label": j.get("label"),
                            "caller": j.get("caller"),
                            "exclusive": bool(j.get("exclusive")),
                            "elapsed_s": j.get("elapsed_s", 0),
                        }
                        for j in r["jobs"]
                    ],
                    "stale_containers": len(r["stale_containers"]),
                })
            print(
                json.dumps(
                    {"ok": True, "timestamp": int(time.time()), "hosts": compact_hosts},
                    ensure_ascii=False,
                    separators=(",", ":"),
                )
            )
        else:
            print(json.dumps({"ok": True, "timestamp": int(time.time()), "hosts": results}, ensure_ascii=False, indent=2))
    elif args.swiftbar:
        print(render_swiftbar(results))
    else:
        print(render_status_table(results))
    return 0


def cmd_top(args: argparse.Namespace, hosts: list[dict[str, Any]]) -> int:
    selected = resolve_hosts_arg(hosts, args.hosts)
    interval = max(1.0, float(args.interval))
    running = True

    def _stop(_sig: int, _frame: Any) -> None:
        nonlocal running
        running = False

    signal.signal(signal.SIGINT, _stop)
    signal.signal(signal.SIGTERM, _stop)

    try:
        while running:
            results = probe_all(selected, include_rex=not args.no_rex, timeout=args.timeout)
            rendered = render_status_table(results)
            sys.stdout.write("\033[2J\033[H")
            sys.stdout.write(rendered + "\n\n")
            sys.stdout.write(colorize(f"Refreshing every {interval:.0f}s — press Ctrl-C to exit", "dim") + "\n")
            sys.stdout.flush()
            deadline = time.monotonic() + interval
            while running and time.monotonic() < deadline:
                time.sleep(0.2)
    except KeyboardInterrupt:
        pass
    return 0


def cmd_pick(args: argparse.Namespace, hosts: list[dict[str, Any]]) -> int:
    winner, results, reason = pick_best_host(
        hosts,
        needs=args.need or [],
        min_ram_gb=args.min_ram_gb,
        prefer_fast_single=args.fast_single,
        exclusive=args.exclusive,
    )
    if not winner:
        die(f"No suitable host available ({reason})", json_mode=args.json, extra={"hosts": results})
    if args.json:
        print(json.dumps({
            "ok": True,
            "host": winner["name"],
            "ssh": winner["ssh"],
            "rex": winner["rex"],
            "reason": reason,
            "state": winner["state"],
        }, ensure_ascii=False))
    else:
        print(f"{winner['name']}  ({reason})")
    return 0


# ---------- Job launch, attach, and watch ----------

# Remote watcher shared by `fleet run` (foreground attach), `fleet wait`, and `fleet logs -f`.
# Protocol: stdout carries log bytes only; stderr carries `__FLEET__ <STATUS> ...` control lines.
# Parameters arrive as shell variables set by `_watch_header`.
WATCH_SCRIPT = r'''
STATE="$HOME/.local/state/fleet"
JF="$STATE/jobs/$JOB_ID.json"
SF="$STATE/jobs/$JOB_ID.starting"
RF="$STATE/logs/$JOB_ID.run.sh"
RESF="$STATE/results/$JOB_ID.json"
HF="$STATE/history.jsonl"
LF="$STATE/logs/$JOB_ID.log"
W_T0="$(date +%s)"
W_HB="$W_T0"
W_SEEN=0
W_RES_SINCE=""
W_DEAD_SINCE=""
W_START_SINCE=""
W_UNK_SINCE=""
W_ITER=0
fl_mark() { printf '__FLEET__ %s\n' "$*" >&2; }
fl_emit() {
  [ "$W_STREAM" = "1" ] || return 0
  [ -f "$LF" ] || return 0
  W_SIZE="$(wc -c < "$LF" 2>/dev/null | tr -d ' ')"
  [ -n "$W_SIZE" ] || return 0
  if [ "$W_SIZE" -gt "$W_OFF" ]; then
    tail -c "+$((W_OFF + 1))" "$LF" 2>/dev/null | head -c "$((W_SIZE - W_OFF))"
    W_OFF="$W_SIZE"
  fi
}
fl_tail() {
  [ "$W_STREAM" = "1" ] && return 0
  [ "$1" -gt 0 ] 2>/dev/null || return 0
  tail -n "$1" "$LF" 2>/dev/null || true
}
fl_started() {
  sed -n 's/.*"started_at"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p' "$JF" 2>/dev/null | head -n 1
}
fl_finish() {
  fl_emit
  fl_tail "$W_TAIL_DONE"
  fl_mark "OFF $W_OFF"
  fl_mark "$1"
  exit 0
}
if [ "$W_STREAM" = "1" ] && [ "${W_START_TAIL:-0}" -gt 0 ] && [ -f "$LF" ]; then
  W_SIZE="$(wc -c < "$LF" 2>/dev/null | tr -d ' ')"
  if [ -n "$W_SIZE" ] && [ "$W_SIZE" -gt 0 ]; then
    head -c "$W_SIZE" "$LF" | tail -n "$W_START_TAIL"
    W_OFF="$W_SIZE"
  fi
fi
while :; do
  W_NOW="$(date +%s)"
  if [ -f "$RESF" ]; then
    [ -n "$W_RES_SINCE" ] || W_RES_SINCE="$W_NOW"
    # Report only after the wrapper released its slot (job file removed).
    if [ ! -f "$JF" ] || [ $((W_NOW - W_RES_SINCE)) -ge 3 ]; then
      fl_finish "DONE $(tr -d '\n' < "$RESF")"
    fi
  elif [ -f "$JF" ]; then
    W_SEEN=1
    W_PID="$(sed -n 's/.*"pid"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p' "$JF" 2>/dev/null | head -n 1)"
    if [ -n "$W_PID" ] && kill -0 "$W_PID" 2>/dev/null; then
      W_DEAD_SINCE=""
    else
      [ -n "$W_DEAD_SINCE" ] || W_DEAD_SINCE="$W_NOW"
      if [ $((W_NOW - W_DEAD_SINCE)) -ge 3 ]; then
        fl_finish "LOST"
      fi
    fi
  else
    W_MATCH="$(grep -F "\"$JOB_ID\"" "$HF" 2>/dev/null | tail -n 1 || true)"
    if [ -n "$W_MATCH" ]; then
      fl_finish "DONE $W_MATCH"
    elif [ -f "$SF" ] || [ -f "$RF" ]; then
      [ -n "$W_START_SINCE" ] || W_START_SINCE="$W_NOW"
      if [ $((W_NOW - W_START_SINCE)) -ge 20 ]; then
        fl_mark "STUCK"
        exit 0
      fi
    else
      [ -n "$W_UNK_SINCE" ] || W_UNK_SINCE="$W_NOW"
      if [ $((W_NOW - W_UNK_SINCE)) -ge 4 ]; then
        if [ "$W_SEEN" = "1" ]; then fl_finish "LOST"; fi
        fl_mark "UNKNOWN"
        exit 0
      fi
    fi
  fi
  fl_emit
  if [ "${W_MAX:-0}" -gt 0 ] && [ $((W_NOW - W_T0)) -ge "$W_MAX" ]; then
    fl_tail "$W_TAIL_RUN"
    fl_mark "OFF $W_OFF"
    fl_mark "RUNNING started_at=$(fl_started) now=$W_NOW"
    exit 0
  fi
  # Heartbeat: a dead client makes this write fail, which ends an orphaned watcher.
  if [ $((W_NOW - W_HB)) -ge 20 ]; then
    fl_mark "HB"
    W_HB="$W_NOW"
  fi
  W_ITER=$((W_ITER + 1))
  # Poll fast at first (most jobs are short), then back off.
  if [ "$W_ITER" -lt 20 ]; then sleep 0.05; elif [ "$W_ITER" -lt 150 ]; then sleep 0.2; else sleep 0.5; fi
done
'''


def _watch_header(
    job_id: str,
    *,
    stream: bool,
    off: int = 0,
    start_tail: int = 0,
    tail_done: int = 0,
    tail_run: int = 0,
    max_wait: int = 0,
) -> str:
    return (
        f"JOB_ID={shlex.quote(job_id)}\n"
        f"W_STREAM={'1' if stream else '0'}\n"
        f"W_OFF={max(0, int(off))}\n"
        f"W_START_TAIL={max(0, int(start_tail))}\n"
        f"W_TAIL_DONE={max(0, int(tail_done))}\n"
        f"W_TAIL_RUN={max(0, int(tail_run))}\n"
        f"W_MAX={max(0, int(max_wait))}\n"
    )


def run_watch_ssh(
    host: dict[str, Any],
    script: str,
    *,
    stream: bool,
    sink: Any = None,
    on_staged: Any = None,
) -> dict[str, Any]:
    """Run a watcher script over SSH and parse its control markers.

    Returns a dict with `status` in DONE | RUNNING | LOST | STUCK | UNKNOWN | TRANSPORT.
    TRANSPORT means the SSH session ended without a final marker.
    """
    cmd = [
        SSH_BIN,
        "-o", "BatchMode=yes",
        "-o", "ConnectTimeout=5",
        "-o", "ServerAliveInterval=15",
        "-o", "ServerAliveCountMax=3",
        host["ssh"],
        f"sh -c {shlex.quote(script)}",
    ]
    proc = subprocess.Popen(cmd, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    markers: list[str] = []
    stray: list[str] = []

    def _read_err() -> None:
        assert proc.stderr is not None
        for raw in proc.stderr:
            line = raw.decode("utf-8", errors="replace").rstrip("\r\n")
            if line.startswith(MARK + " "):
                markers.append(line[len(MARK) + 1:])
                if on_staged is not None and markers[-1].split(" ", 1)[0] == "STAGED":
                    on_staged()
            elif line.strip():
                stray.append(line)

    reader = threading.Thread(target=_read_err, daemon=True)
    reader.start()

    out = sink if sink is not None else getattr(sys.stdout, "buffer", None)
    nbytes = 0
    chunks: list[bytes] = []
    broken_pipe = False
    try:
        assert proc.stdout is not None
        while True:
            data = proc.stdout.read1(65536)
            if not data:
                break
            nbytes += len(data)
            if stream and out is not None:
                try:
                    out.write(data)
                    out.flush()
                except (BrokenPipeError, ValueError):
                    broken_pipe = True
                    break
            else:
                chunks.append(data)
        if broken_pipe:
            proc.terminate()
        proc.wait()
    except BaseException:
        proc.terminate()
        try:
            proc.wait(timeout=3)
        except Exception:
            proc.kill()
        raise
    reader.join(timeout=3)

    res: dict[str, Any] = {
        "rc": proc.returncode,
        "bytes": nbytes,
        "text": b"".join(chunks).decode("utf-8", errors="replace"),
        "staged": False,
        "status": "TRANSPORT",
        "meta": {},
        "off": None,
        "started_at": None,
        "now": None,
        "stderr": "\n".join(stray).strip(),
        "broken_pipe": broken_pipe,
        "home": "",
    }
    for m in markers:
        head, _, rest = m.partition(" ")
        if head == "STAGED":
            res["staged"] = True
            res["home"] = rest.strip()
        elif head == "OFF":
            try:
                res["off"] = int(rest.strip())
            except ValueError:
                pass
        elif head == "DONE":
            try:
                res["meta"] = json.loads(rest)
                res["status"] = "DONE"
            except Exception:
                res["status"] = "LOST"
        elif head == "RUNNING":
            res["status"] = "RUNNING"
            for kv in rest.split():
                k, _, v = kv.partition("=")
                if k in ("started_at", "now") and v.isdigit():
                    res[k] = int(v)
        elif head in ("LOST", "STUCK", "UNKNOWN"):
            res["status"] = head
    return res


def watch_job(
    host: dict[str, Any],
    job_id: str,
    *,
    stream: bool,
    off: int = 0,
    start_tail: int = 0,
    tail_done: int = 0,
    tail_run: int = 0,
    max_wait: int = 0,
    sink: Any = None,
) -> dict[str, Any]:
    script = _watch_header(
        job_id,
        stream=stream,
        off=off,
        start_tail=start_tail,
        tail_done=tail_done,
        tail_run=tail_run,
        max_wait=max_wait,
    ) + WATCH_SCRIPT
    return run_watch_ssh(host, script, stream=stream, sink=sink)


def job_summary_payload(
    host: dict[str, Any],
    job_id: str,
    meta: dict[str, Any],
    tail_text: str,
    verbose: bool = False,
) -> dict[str, Any]:
    """Compact finished-job payload shared by `fleet wait --json` and foreground `fleet run --json`."""
    exit_code = int(meta.get("exit_code", 0))
    artifacts = meta.get("artifacts") if isinstance(meta.get("artifacts"), list) else []
    job = dict(meta)
    if not verbose:
        job.pop("artifacts", None)
    timed_out = exit_code == 124 and int(meta.get("timeout_s") or 0) > 0
    extra: dict[str, Any] = {}
    if exit_code != 0:
        # The job itself failed: `setup` is the profile setup command, `run` is the user command.
        extra["stage"] = str(meta.get("failed_stage") or "run")
    if meta.get("commit"):
        extra["commit"] = meta["commit"]
        if "dirty" in meta:
            extra["dirty"] = bool(meta["dirty"])
    return {
        **({"timed_out": True} if timed_out else {}),
        "ok": exit_code == 0,
        "status": "finished",
        **extra,
        "host": host["name"],
        "job_id": job_id,
        "exit_code": exit_code,
        "duration_s": int(meta.get("duration_s", 0)),
        "artifacts_count": len(artifacts),
        "out_dir": meta.get("out_dir") or f"~/.local/state/fleet/out/{job_id}",
        "tail": tail_text,
        "job": job,
    }


def detached_launch_cmd(remote_runner: str) -> str:
    """Start the runner detached from the SSH session (SIGHUP ignored, no inherited fds).

    The runner goes through `sh <file>`: executing a freshly written script directly
    costs about 0.3 s on macOS (first-exec security check of the new file).
    """
    return f"( trap '' HUP; exec sh {remote_runner} ) >/dev/null 2>&1 </dev/null &"


def build_stage_script(
    *,
    job_id: str,
    wrapper: str,
    reserve_meta: str,
    max_jobs: int,
    exclusive: bool,
    force: bool,
    launch: bool,
) -> str:
    """Worker-side admission: check slots and locks atomically, reserve, write the runner.

    Exits 75 before the STAGED marker when the host is busy or locked.
    With launch=True the runner starts detached in the same SSH session.
    """
    remote_runner = f"$HOME/.local/state/fleet/logs/{job_id}.run.sh"
    remote_starting = f"$HOME/.local/state/fleet/jobs/{job_id}.starting"
    remote_out = f"$HOME/.local/state/fleet/out/{job_id}"
    eof_tok = f"__FLEET_EOF_{secrets.token_hex(6)}__"
    excl_flag = "1" if exclusive else "0"
    force_flag = "1" if force else "0"

    script = f'''STATE="$HOME/.local/state/fleet"
JDIR="$STATE/jobs"
LDIR="$STATE/logs"
RES_DIR="$STATE/results"
EXCL="$STATE/exclusive.lock"
ADMIT="$STATE/admit.lock"
mkdir -p "$JDIR" "$LDIR" "$RES_DIR"
chmod 700 "$STATE" "$JDIR" "$LDIR" "$RES_DIR" 2>/dev/null || true

ADMIT_TRY=0
ADMIT_GOT=0
while [ "$ADMIT_TRY" -lt 50 ]; do
  if mkdir "$ADMIT" 2>/dev/null; then
    printf '%s' "$(date +%s)" > "$ADMIT/ts"
    ADMIT_GOT=1
    break
  fi
  ATS="$(cat "$ADMIT/ts" 2>/dev/null || true)"
  NOW_A="$(date +%s)"
  if [ -n "$ATS" ] && [ $((NOW_A - ATS)) -ge 15 ]; then
    rm -rf "$ADMIT" 2>/dev/null || true
  fi
  sleep 0.1
  ADMIT_TRY=$((ADMIT_TRY + 1))
done
if [ "$ADMIT_GOT" != "1" ]; then
  echo "FLEET_BUSY: admission lock timeout" >&2
  exit 75
fi
release_admit() {{ rm -rf "$ADMIT" 2>/dev/null || true; }}
trap release_admit EXIT INT TERM

NOW_S="$(date +%s)"
ACTIVE_JOBS=0
for f in "$JDIR"/*.json; do
  [ -f "$f" ] || continue
  JPID="$(sed -n 's/.*"pid"[[:space:]]*:[[:space:]]*\\([0-9][0-9]*\\).*/\\1/p' "$f" | head -n 1)"
  if [ -n "$JPID" ] && kill -0 "$JPID" 2>/dev/null; then
    ACTIVE_JOBS=$((ACTIVE_JOBS + 1))
  else
    rm -f "$f" "${{f%.json}}.pgid" 2>/dev/null || true
  fi
done
for sf in "$JDIR"/*.starting; do
  [ -f "$sf" ] || continue
  STS="$(cat "$sf" 2>/dev/null || true)"
  if [ -n "$STS" ] && [ $((NOW_S - STS)) -lt 30 ]; then
    ACTIVE_JOBS=$((ACTIVE_JOBS + 1))
  else
    rm -f "$sf" 2>/dev/null || true
  fi
done
if [ -d "$EXCL" ]; then
  LPID="$(cat "$EXCL/pid" 2>/dev/null || true)"
  LPTS="$(cat "$EXCL/pending_ts" 2>/dev/null || true)"
  if [ -n "$LPID" ] && kill -0 "$LPID" 2>/dev/null; then
    if [ "{force_flag}" != "1" ]; then
      echo "FLEET_LOCKED: active exclusive lock (pid=$LPID)" >&2
      exit 75
    fi
  elif [ -n "$LPTS" ] && [ $((NOW_S - LPTS)) -lt 30 ]; then
    if [ "{force_flag}" != "1" ]; then
      echo "FLEET_LOCKED: another exclusive job is starting" >&2
      exit 75
    fi
  else
    rm -rf "$EXCL" 2>/dev/null || true
  fi
fi

if [ "{force_flag}" != "1" ]; then
  if [ "{excl_flag}" = "1" ]; then
    if [ "$ACTIVE_JOBS" -gt 0 ]; then
      echo "FLEET_BUSY: $ACTIVE_JOBS active job(s), cannot start --exclusive" >&2
      exit 75
    fi
  else
    if [ "$ACTIVE_JOBS" -ge {max_jobs} ]; then
      echo "FLEET_BUSY: slots full ($ACTIVE_JOBS/{max_jobs})" >&2
      exit 75
    fi
  fi
fi

if [ "{excl_flag}" = "1" ]; then
  mkdir -p "$EXCL"
  printf '%s' {shlex.quote(job_id)} > "$EXCL/job_id"
  printf '%s' "$NOW_S" > "$EXCL/pending_ts"
  printf '%s' {shlex.quote(reserve_meta)} > "$EXCL/meta"
fi
mkdir -p {remote_out}
chmod 700 {remote_out} 2>/dev/null || true
printf '%s' "$NOW_S" > {remote_starting}
cat > {remote_runner} <<'{eof_tok}'
{wrapper}
{eof_tok}
chmod 700 {remote_runner}
release_admit
trap - EXIT INT TERM
printf '__FLEET__ STAGED %s\\n' "$HOME" >&2
'''
    if launch:
        script += detached_launch_cmd(remote_runner) + "\n"
    return script


class _Detached(Exception):
    """Raised by SIGTERM/SIGHUP handlers so a foreground run detaches instead of dying mid-read."""

    def __init__(self, signum: int) -> None:
        super().__init__(f"signal {signum}")
        self.signum = signum


def _raise_detached(signum: int, _frame: Any) -> None:
    raise _Detached(signum)


TRANSIENT_REJECTIONS = ("slots full", "exclusive lock", "avail RAM", "active job")


class _RunCopy(NamedTuple):
    local: Path
    remote: str
    isolated: bool
    git: bool
    include_env: bool
    excludes: list[str]
    revision: dict[str, Any]


class _RunPlan(NamedTuple):
    """Validated options shared by dry runs, admission retries and the final launch."""
    args: argparse.Namespace
    cmd_str: str
    label: str
    project: str
    branch: str
    worktree: str
    caller: str
    session: str
    needs: list[str]
    min_ram_gb: float
    fast_single: bool
    use_cache: bool
    env_vars: dict[str, str]
    setup_cmd: str
    timeout_s: int
    profile_path: Path | None
    copy: _RunCopy | None
    user_cwd: str

    @property
    def stream(self) -> bool:
        return not self.args.bg and not self.args.json and self.args.tail is None

    @property
    def tail_done(self) -> int:
        if self.stream:
            return 0
        return self.args.tail if self.args.tail is not None else 20

    def resolve_cwd(self, base: str) -> str:
        if not base or self.user_cwd.startswith(("/", "~", "$")):
            return self.user_cwd
        if not self.user_cwd:
            return base
        return f"{base.rstrip('/')}/{self.user_cwd}"


def _run_note(args: argparse.Namespace, text: str) -> None:
    if not args.quiet and not args.json:
        print(colorize(text, "dim"), file=sys.stderr)


def _prepare_run(args: argparse.Namespace) -> _RunPlan:
    set_stage("validate")
    raw_cmd = args.cmd
    if raw_cmd and raw_cmd[0] == "--":
        raw_cmd = raw_cmd[1:]
    if not raw_cmd:
        die("Command is required after `--`", json_mode=args.json)
    if args.bg and args.pull is not None:
        die("--pull needs a foreground run; for --bg use `fleet wait` then `fleet pull`", json_mode=args.json)
    if args.bg and args.tail is not None:
        die("--tail applies to foreground runs; for --bg use `fleet wait --tail N`", json_mode=args.json)

    cmd_str = raw_cmd[0] if len(raw_cmd) == 1 else " ".join(shlex.quote(x) for x in raw_cmd)

    sync_local: Path | None = None
    if args.sync is not None:
        sync_local = Path(args.sync).expanduser().resolve()
        if not sync_local.is_dir():
            die(f"--sync directory does not exist: {sync_local}", json_mode=args.json)
    elif args.ref or args.isolated:
        die("--ref and --isolated require --sync [DIR]", json_mode=args.json)

    ctx_dir = sync_local or Path.cwd()
    git_ctx = detect_git_context(ctx_dir)
    profile: dict[str, Any] = {}
    profile_path: Path | None = None
    if not args.no_profile:
        profile, profile_path = load_profile(ctx_dir, git_ctx.get("toplevel", ""), json_mode=args.json)

    label = (args.label or "").strip() or derive_label_from_cmd(cmd_str)
    project = args.project or git_ctx["project"]
    branch = args.branch or git_ctx["branch"]
    worktree = git_ctx.get("worktree", "")
    caller = args.caller or detect_caller()
    session = detect_session()

    needs = list(args.need or [])
    for n in profile.get("need", []) or []:
        if n not in needs:
            needs.append(n)
    min_ram_gb = max(float(args.min_ram_gb or 0.0), float(profile.get("min_ram_gb", 0.0) or 0.0))
    fast_single = bool(args.fast_single or profile.get("fast_single"))
    use_cache = bool(args.cache or profile.get("cache"))
    env_vars: dict[str, str] = dict(profile.get("env", {}) or {})
    setup_cmd = ""
    if sync_local is not None and not args.no_setup:
        setup_cmd = str(profile.get("setup", "") or "").strip()
    timeout_s = int(args.timeout) if args.timeout is not None else int(profile.get("timeout", 0) or 0)
    if timeout_s < 0:
        die("--timeout must be 0 (no limit) or a positive number of seconds", json_mode=args.json)

    user_cwd = args.cwd or (str(profile.get("cwd", "") or "") if sync_local is not None else "")
    copy = None
    if sync_local is not None:
        prof_sync = profile.get("sync", {})
        include_env = prof_sync.get("include_env", False)
        sync_git = bool(not args.ref and git_ctx.get("toplevel"))
        excludes = [str(x) for x in (prof_sync.get("exclude") or [])]
        # With --ref the commit is resolved by the copy operation.
        revision = {}
        if not args.ref:
            omitted = _sync_excludes(git_tree=sync_git, include_env=include_env) + excludes
            revision = detect_git_revision(sync_local, omitted)
        copy = _RunCopy(
            local=sync_local,
            remote=f"~/fleet-work/{sync_dir_name(sync_local, git_ctx)}",
            isolated=bool(args.isolated or args.ref or prof_sync.get("isolated")),
            git=sync_git,
            include_env=include_env,
            excludes=excludes,
            revision=revision,
        )

    if profile_path is not None:
        bits = []
        if setup_cmd:
            bits.append("setup")
        if env_vars:
            bits.append(f"env:{len(env_vars)}")
        if use_cache:
            bits.append("cache")
        if timeout_s and args.timeout is None:
            bits.append(f"timeout:{timeout_s}s")
        _run_note(args, f"[fleet] profile {profile_path.name}" + (f" ({', '.join(bits)})" if bits else ""))
    return _RunPlan(
        args=args, cmd_str=cmd_str, label=label, project=project, branch=branch, worktree=worktree,
        caller=caller, session=session, needs=needs, min_ram_gb=min_ram_gb, fast_single=fast_single,
        use_cache=use_cache, env_vars=env_vars, setup_cmd=setup_cmd, timeout_s=timeout_s,
        profile_path=profile_path, copy=copy, user_cwd=user_cwd,
    )


class _RunHosts:
    """Track one wait budget and exclude workers that lost the admission race."""

    def __init__(self, plan: _RunPlan, hosts: list[dict[str, Any]]) -> None:
        self.plan = plan
        self.hosts = hosts
        args = plan.args
        self.explicit = None
        if args.host.lower() != "auto":
            self.explicit = resolve_host(hosts, args.host)
            if not self.explicit:
                die(f"Unknown host: {args.host}", json_mode=args.json)
        self.wait_sec = max(0, int(args.wait_lock or 0))
        self.deadline = time.monotonic() + self.wait_sec
        self.announced = False
        self.excluded: set[str] = set()

    def _wait(self, message: str) -> bool:
        remaining = self.deadline - time.monotonic()
        if remaining <= 0:
            return False
        if not self.announced:
            _run_note(self.plan.args, message)
            self.announced = True
        time.sleep(min(4.0, max(0.5, remaining)))
        return True

    def _pick(self) -> tuple[dict[str, Any], str]:
        if self.explicit is not None:
            return self.explicit, "explicit --host"
        plan = self.plan
        args = plan.args
        while True:
            winner, _, reason = pick_best_host(
                self.hosts,
                needs=plan.needs,
                min_ram_gb=plan.min_ram_gb,
                prefer_fast_single=plan.fast_single,
                exclude=self.excluded,
                exclusive=bool(args.exclusive and not args.force),
                affinity_dir=plan.copy.remote if plan.copy and not plan.copy.isolated else "",
            )
            if winner:
                host = resolve_host(self.hosts, winner["name"])
                assert host is not None
                return host, reason
            if self.excluded:
                reason = f"{reason}; busy on admission: {', '.join(sorted(self.excluded))}"
            if self._wait(f"[fleet] waiting for available host (up to {self.wait_sec}s): {reason}"):
                self.excluded.clear()
                continue
            transient = bool(self.excluded) or any(t in reason for t in TRANSIENT_REJECTIONS)
            die(
                f"No suitable host available ({reason})",
                json_mode=args.json,
                code=75 if transient or self.wait_sec else 1,
                extra={"status": "busy"},
            )

    def select(self) -> tuple[dict[str, Any], str]:
        set_stage("select")
        args = self.plan.args
        while True:
            host, reason = self._pick()
            if (
                host.get("os") == "linux"
                and not args.allow_mac_paths
                and (MAC_PATH_RE.search(self.plan.cmd_str) or MAC_PATH_RE.search(self.plan.user_cwd + "/"))
            ):
                die(
                    f"The command references a macOS path (/Users/...), but {host['name']} runs Linux. "
                    "Use ~ or $HOME, or copy the files with --sync. "
                    "Pass --allow-mac-paths to run the command unchanged.",
                    json_mode=args.json,
                    code=2,
                    extra={"host": host["name"], "status": "rejected", "stage": "validate"},
                )
            if not args.exclusive or args.force:
                return host, reason
            # Recheck heavy processes just before acquiring an exclusive lock.
            st = probe_host(host, include_rex=False, timeout=5)
            if st["reachable"] and not any(p["pcpu"] >= 35.0 for p in st["active_procs"]):
                return host, reason
            if self.explicit is None:
                self.excluded.add(host["name"])
                continue
            if not st["reachable"]:
                die(f"Host {host['name']} is unreachable: {st.get('error')}", json_mode=args.json)
            if not self._wait(f"[fleet] waiting for {host['name']} to become idle (up to {self.wait_sec}s)..."):
                die(
                    f"Host {host['name']} has active heavy processes (cannot start --exclusive job). Pass --force to override.",
                    json_mode=args.json,
                    code=75,
                    extra={"host": host["name"], "status": "busy", "active_procs": st["active_procs"]},
                )

    def rejected(self, host: dict[str, Any], error: str) -> None:
        if self.explicit is None:
            self.excluded.add(host["name"])
            return
        detail = error.strip().splitlines()[-1] if error.strip() else "busy"
        if not self._wait(f"[fleet] waiting for slot/lock on {host['name']} (up to {self.wait_sec}s): {detail}"):
            die(
                f"Host {host['name']} is busy or locked ({detail}). Wait, use --wait-lock, or pass --force.",
                json_mode=self.plan.args.json,
                code=75,
                extra={"host": host["name"], "status": "busy", "detail": detail},
            )


def _sync_for_run(plan: _RunPlan, host: dict[str, Any]) -> dict[str, Any] | None:
    """Use the same copy settings for previews and real runs."""
    copy = plan.copy
    if copy is None:
        return None
    set_stage("sync")
    sync = sync_tree(
        local=copy.local,
        host=host,
        remote_dir=copy.remote,
        isolated=copy.isolated,
        git=copy.git,
        ref=plan.args.ref or "",
        include_env=copy.include_env,
        exclude=copy.excludes,
        dry_run=plan.args.dry_run,
        json_mode=plan.args.json,
    )
    if not plan.args.dry_run:
        rev_text = fmt_revision(_copy_revision(plan, sync))
        suffix = f", commit {rev_text}" if rev_text else ""
        _run_note(
            plan.args,
            f"[fleet] synced {copy.local} -> {host['name']}:{sync['remote']} "
            f"({sync['mode']}, {sync['duration_s']}s{suffix})",
        )
    return sync


def _copy_revision(plan: _RunPlan, sync: dict[str, Any] | None) -> dict[str, Any]:
    if sync and sync.get("ref_sha"):
        return {"commit": sync["ref_sha"], "dirty": False}
    return plan.copy.revision if plan.copy else {}


class _Launch(NamedTuple):
    job_id: str
    stage: str
    cwd: str
    use_rex: bool
    rm_copy: bool


def _build_launch(
    plan: _RunPlan,
    host: dict[str, Any],
    base_dir: str,
    revision: dict[str, Any],
) -> _Launch:
    args = plan.args
    cwd = plan.resolve_cwd(base_dir)
    slug = re.sub(r"[^a-zA-Z0-9_-]+", "-", plan.label).strip("-")[:28] or "job"
    job_id = f"{datetime.datetime.now().strftime('%H%M%S')}-{slug}-{secrets.token_hex(2)}"

    meta_common = {
        "id": job_id,
        "label": plan.label,
        "project": plan.project,
        "branch": plan.branch,
        "caller": plan.caller,
        "session": plan.session,
        "worktree": plan.worktree,
        "cwd": cwd,
        "cmd": plan.cmd_str[:300],
        "exclusive": args.exclusive,
        "bg": args.bg,
    }
    if plan.timeout_s:
        meta_common["timeout_s"] = plan.timeout_s
    if base_dir and revision.get("commit"):
        meta_common["commit"] = revision["commit"]
        if "dirty" in revision:
            meta_common["dirty"] = bool(revision["dirty"])
    rm_copy = bool(plan.copy and plan.copy.isolated and base_dir and not args.keep)
    wrapper = build_remote_wrapper(
        meta=meta_common,
        cwd=cwd,
        cmd_str=plan.cmd_str,
        exclusive=args.exclusive,
        force=args.force,
        env_vars=plan.env_vars,
        use_cache=plan.use_cache,
        setup_cmd=plan.setup_cmd,
        timeout_s=plan.timeout_s,
        work_dir=base_dir,
        rm_work_dir=rm_copy,
    )
    reserve_meta = json.dumps({**meta_common, "pending": True}, ensure_ascii=False, separators=(",", ":"))
    use_rex = bool(args.bg and not args.no_rex and REX_BIN and host.get("rex"))
    stage = build_stage_script(
        job_id=job_id,
        wrapper=wrapper,
        reserve_meta=reserve_meta,
        max_jobs=max(1, int(host.get("max_jobs", 2))),
        exclusive=args.exclusive,
        force=args.force,
        launch=not use_rex,
    )
    return _Launch(job_id, stage, cwd, use_rex, rm_copy)


def _start_run(plan: _RunPlan, host: dict[str, Any], launch: _Launch) -> dict[str, Any]:
    """Record an admitted job immediately, even when the watcher stays attached."""
    job_id = launch.job_id
    recorded = False

    def remember_job() -> None:
        nonlocal recorded
        if recorded:
            return
        recorded = True
        index_record({
            "id": job_id,
            "host": host["name"],
            "ts": int(time.time()),
            "label": plan.label,
            "project": plan.project,
            "caller": plan.caller,
            "session": plan.session,
            "bg": bool(plan.args.bg),
        })

    if plan.args.bg:
        rc, _, err, _ = remote_exec(host, launch.stage, timeout=12)
        match = re.search(rf"^{MARK} STAGED (.+)$", err, re.M)
        result = {"staged": rc == 0, "rc": rc, "stderr": err, "home": match.group(1).strip() if match else ""}
    else:
        _run_note(plan.args, f"[fleet] {host['name']} ← {plan.label} ({job_id})")
        header = _watch_header(job_id, stream=plan.stream, tail_done=plan.tail_done)
        result = run_watch_ssh(host, launch.stage + header + WATCH_SCRIPT, stream=plan.stream, on_staged=remember_job)
        if not result["staged"] and result["rc"] == 255:
            # The transport may have dropped after admission but before the marker.
            probe = watch_job(host, job_id, stream=False, max_wait=1)
            result["staged"] = probe["status"] in ("RUNNING", "DONE")
    if result["staged"]:
        remember_job()
    return result


def _follow_run(
    plan: _RunPlan, host: dict[str, Any], job_id: str, result: dict[str, Any],
) -> dict[str, Any] | int:
    """Resume a foreground stream from the last delivered byte after an SSH disconnect."""
    args = plan.args
    stream = plan.stream
    set_stage("watch")
    pumped = int(result.get("bytes") or 0)
    attempts = 0
    while result["status"] == "TRANSPORT":
        if result.get("broken_pipe"):
            print(
                f"fleet: output pipe closed; job {job_id} continues on {host['name']} "
                f"(fleet wait {job_id})",
                file=sys.stderr,
            )
            return 141
        attempts += 1
        if attempts > 6:
            print(
                f"fleet: lost connection to {host['name']}; job {job_id} may still be running "
                f"(fleet wait {job_id})",
                file=sys.stderr,
            )
            if args.json:
                # The job state is unknown: this is a transport failure, not a job result.
                print(json.dumps({
                    "ok": False,
                    "status": "disconnected",
                    "stage": "watch",
                    "host": host["name"],
                    "job_id": job_id,
                    "error": f"lost connection to {host['name']}; the job may still be running",
                }, ensure_ascii=False))
            return 255
        _run_note(args, f"[fleet] connection to {host['name']} dropped; re-attaching ({attempts}/6)...")
        time.sleep(min(2.0 * attempts, 10.0))
        result = watch_job(
            host,
            job_id,
            stream=stream,
            off=pumped,
            tail_done=plan.tail_done,
        )
        got = int(result.get("bytes") or 0)
        if stream and got:
            pumped += got
            attempts = 0
    return result


def _finish_run(
    plan: _RunPlan, host: dict[str, Any], launch: _Launch, result: dict[str, Any],
) -> int:
    args = plan.args
    job_id = launch.job_id
    status = result["status"]
    if status == "DONE":
        meta = result["meta"]
        payload = job_summary_payload(host, job_id, meta, "" if plan.stream else result["text"].rstrip("\n"))
        exit_code = payload["exit_code"]
        if args.pull is not None and payload["artifacts_count"] > 0:
            set_stage("pull")
            pulled = pull_artifacts(
                host,
                job_id,
                dest=args.pull or "fleet-out",
                max_mb=500,
                overwrite=False,
                json_mode=args.json,
            )
            payload["pulled"] = pulled["dest"]
        if args.json:
            print(json.dumps(payload, ensure_ascii=False))
        else:
            if not plan.stream and payload["tail"]:
                print(payload["tail"])
            trailer = (
                f"[fleet] {job_id} on {host['name']}: exit={exit_code} "
                f"duration={fmt_duration(payload['duration_s'])}"
            )
            if payload.get("timed_out"):
                trailer += f" (stopped by --timeout {plan.timeout_s}s)"
            elif payload.get("stage") == "setup":
                trailer += " (the profile `setup` command failed; the job command did not start)"
            if payload["artifacts_count"]:
                trailer += f" artifacts={payload['artifacts_count']}"
                trailer += f" -> {payload['pulled']}" if payload.get("pulled") else f" (fleet pull {job_id})"
            _run_note(args, trailer)
            if launch.rm_copy:
                _run_note(
                    args,
                    "[fleet] one-off copy removed" if exit_code == 0
                    else f"[fleet] one-off copy kept for inspection: {host['name']}:{launch.cwd}"
                )
        return exit_code
    if status == "STUCK":
        die(f"Job {job_id} failed to launch on {host['name']} (still starting after 20s)", json_mode=args.json)
    if status == "LOST":
        die(
            f"Job {job_id} on {host['name']} ended without a result (wrapper was killed or the worker restarted)",
            json_mode=args.json,
            extra={"host": host["name"], "job_id": job_id, "status": "lost"},
        )
    die(f"Job {job_id} not found on {host['name']} after launch", json_mode=args.json)
    return 1


def cmd_run(args: argparse.Namespace, hosts: list[dict[str, Any]]) -> int:
    plan = _prepare_run(args)
    candidates = _RunHosts(plan, hosts)
    # A worker may be selected again after --wait-lock. Never sync the same tree twice.
    copies: dict[str, dict[str, Any] | None] = {}
    current: tuple[dict[str, Any], str] | None = None

    old_handlers: dict[int, Any] = {}
    if not args.bg:
        for sig in (signal.SIGTERM, signal.SIGHUP):
            try:
                old_handlers[sig] = signal.signal(sig, _raise_detached)
            except (ValueError, OSError):
                pass

    def restore_handlers() -> None:
        for sig, handler in old_handlers.items():
            try:
                signal.signal(sig, handler)
            except (ValueError, OSError):
                pass
        old_handlers.clear()

    try:
        while True:
            host, reason = candidates.select()
            name = host["name"]
            if name not in copies:
                copies[name] = _sync_for_run(plan, host)
            sync = copies[name]
            base = sync["remote"] if sync else ""
            revision = _copy_revision(plan, sync)
            if args.dry_run:
                restore_handlers()
                return _print_run_plan(plan, host, reason, sync, revision)

            set_stage("launch")
            launch = _build_launch(plan, host, base, revision)
            current = (host, launch.job_id)
            first = _start_run(plan, host, launch)
            if first["staged"]:
                break
            current = None
            if first["rc"] != 75:
                error = first["stderr"].strip() or f"exit {first['rc']}"
                die(f"Failed to stage job runner on {name}: {error}", json_mode=args.json)
            candidates.rejected(host, first["stderr"])

        if args.bg:
            restore_handlers()
            return _finish_bg_launch(plan, host, launch, first.get("home") or "")
        result = _follow_run(plan, host, launch.job_id, first)
        restore_handlers()
        if isinstance(result, int):
            return result
        return _finish_run(plan, host, launch, result)
    except KeyboardInterrupt:
        restore_handlers()
        if current:
            _kill_job_remote(current[0], current[1])
            print(f"\nfleet: interrupted; killed {current[1]} on {current[0]['name']}", file=sys.stderr)
        return 130
    except _Detached as det:
        restore_handlers()
        if current:
            print(
                f"fleet: detached (signal {det.signum}); job {current[1]} continues on {current[0]['name']}. "
                f"Follow: fleet wait {current[1]}  |  stop: fleet kill {current[1]}",
                file=sys.stderr,
            )
        return 128 + det.signum
    finally:
        restore_handlers()


def _print_run_plan(
    request: _RunPlan,
    host: dict[str, Any],
    pick_reason: str,
    sync: dict[str, Any] | None,
    revision: dict[str, Any],
) -> int:
    """Show the worker, copy and command. Do not print environment values."""
    cwd = request.resolve_cwd(sync["remote"] if sync else "")
    env_keys = sorted(request.env_vars)
    plan: dict[str, Any] = {
        "ok": True,
        "dry_run": True,
        "host": host["name"],
        "pick_reason": pick_reason,
        "cmd": request.cmd_str,
        "cwd": cwd,
        "setup": request.setup_cmd,
        "env": env_keys,
        "cache": request.use_cache,
        "timeout_s": request.timeout_s,
        "exclusive": request.args.exclusive,
        "bg": request.args.bg,
        "profile": str(request.profile_path) if request.profile_path else None,
        "sync": sync,
    }
    if revision.get("commit"):
        plan["commit"] = revision["commit"]
        if "dirty" in revision:
            plan["dirty"] = bool(revision["dirty"])
    if request.args.json:
        print(json.dumps(plan, ensure_ascii=False))
        return 0

    print(colorize("FLEET RUN PLAN (dry run: no files copied, no job started)", "bold"))
    print(f"  host:     {host['name']} ({pick_reason})")
    if sync:
        bits = [sync["mode"]]
        if sync["isolated"]:
            bits.append("one-off copy")
        if not sync.get("remote_exists", True):
            bits.append("no copy on the worker yet")
        print(f"  sync:     {sync['local']} -> {host['name']}:{sync['remote']} ({', '.join(bits)})")
        files = sync.get("files") or []
        total = int(sync.get("files_count") or 0)
        print(f"  to copy:  {total} file(s)")
        for name in files[:20]:
            print(f"              {name}")
        if total > 20:
            print(f"              ... and {total - 20} more (--json lists up to {SYNC_PLAN_MAX_FILES})")
    rev_text = fmt_revision(revision)
    if rev_text:
        print(f"  commit:   {rev_text}")
    if request.profile_path:
        print(f"  profile:  {request.profile_path}")
    print(f"  cwd:      {cwd or '(worker home)'}")
    if request.setup_cmd:
        print(f"  setup:    {request.setup_cmd}")
    print(f"  command:  {request.cmd_str}")
    if env_keys:
        print(f"  env:      {', '.join(env_keys)}")
    opts = []
    if request.use_cache:
        opts.append("cache")
    if request.timeout_s:
        opts.append(f"timeout={request.timeout_s}s")
    if request.args.exclusive:
        opts.append("exclusive")
    if request.args.bg:
        opts.append("bg")
    if opts:
        print(f"  options:  {', '.join(opts)}")
    return 0


def _finish_bg_launch(
    plan: _RunPlan,
    host: dict[str, Any],
    launch: _Launch,
    remote_home: str,
) -> int:
    args = plan.args
    job_id = launch.job_id
    # Absolute worker paths: an agent that quotes "~/..." gets a literal "~" directory.
    state_root = f"{remote_home.rstrip('/') or '~'}/.local/state/fleet"
    remote_runner = f"$HOME/.local/state/fleet/logs/{job_id}.run.sh"
    remote_starting = f"$HOME/.local/state/fleet/jobs/{job_id}.starting"
    remote_out = f"$HOME/.local/state/fleet/out/{job_id}"

    def rollback_stage() -> None:
        rb = f'rm -f {remote_runner} {remote_starting} 2>/dev/null || true; rmdir {remote_out} 2>/dev/null || true'
        if args.exclusive:
            rb += (
                '; EXCL="$HOME/.local/state/fleet/exclusive.lock"'
                f'; if [ -d "$EXCL" ] && [ "$(cat "$EXCL/job_id" 2>/dev/null || true)" = {shlex.quote(job_id)} ]; then'
                ' rm -rf "$EXCL" 2>/dev/null || true; fi'
            )
        remote_exec(host, rb, timeout=5)

    rex_block = None
    rex_session = None
    launched_via = "nohup"

    if launch.use_rex:
        launched = False
        sid = ensure_rex_fleet_session(host)
        if sid:
            rex_cmd = [
                REX_BIN, "-S", host["rex"], "--timeout", "8s",
                "run", "-s", "fleet", "--focus=false",
                "--label", f"{plan.label} ({job_id[:6]})",
                "--json",
                "--", "sh", "-c", f"exec sh {remote_runner}",
            ]
            try:
                rr = subprocess.run(rex_cmd, capture_output=True, text=True, timeout=12)
            except (subprocess.TimeoutExpired, OSError):
                rr = None
            if rr is not None and rr.returncode == 0:
                launched = True
                launched_via = "rex"
                rex_session = "fleet"
                try:
                    rdata = json.loads(rr.stdout)
                    b_ids = rdata.get("block_ids") or []
                    rex_block = b_ids[0] if b_ids else (rdata.get("block_id") or rdata.get("id"))
                except Exception:
                    pass
        if not launched:
            # Detached fallback over SSH
            launch_sh = detached_launch_cmd(remote_runner)
            rc2, _, err2, _ = remote_exec(host, launch_sh, timeout=8)
            if rc2 != 0:
                rollback_stage()
                die(f"Failed to launch background job on {host['name']}: {err2.strip()}", json_mode=args.json)

    payload = {
        "ok": True,
        "host": host["name"],
        "job_id": job_id,
        "label": plan.label,
        "project": plan.project,
        "caller": plan.caller,
        "session": plan.session,
        "cwd": launch.cwd,
        "exclusive": args.exclusive,
        "launched_via": launched_via,
        "rex_session": rex_session,
        "rex_block": rex_block,
        "log": f"{state_root}/logs/{job_id}.log",
        "out_dir": f"{state_root}/out/{job_id}",
        "result": f"{state_root}/results/{job_id}.json",
    }
    if args.json:
        print(json.dumps(payload, ensure_ascii=False))
    else:
        where = f"Rex {host['rex']} / fleet" if launched_via == "rex" else "detached"
        print(f"Started {job_id} on {host['name']} ({where})")
        print(f"  wait: fleet wait {job_id}")
        print(f"  logs: fleet logs {job_id}")
        print(f"  pull: fleet pull {job_id}")
    return 0


def cmd_jobs(args: argparse.Namespace, hosts: list[dict[str, Any]]) -> int:
    selected = resolve_hosts_arg(hosts, args.hosts)
    hist_n = max(0, int(args.history))
    mine = bool(getattr(args, "mine", False))
    my_session = detect_session() if mine else ""
    my_caller = detect_caller() if mine else ""

    def is_mine(j: dict[str, Any]) -> bool:
        if not mine:
            return True
        if my_session:
            return j.get("session") == my_session
        return j.get("caller") == my_caller

    results = probe_all(selected, include_rex=False, timeout=5, history_n=hist_n)
    rows = [
        {
            "host": r["name"],
            "reachable": r["reachable"],
            "jobs": [j for j in r["jobs"] if is_mine(j)],
            "history": [j for j in r.get("history", []) if is_mine(j)],
        }
        for r in results
    ]

    if args.json:
        print(json.dumps({"ok": True, "hosts": rows}, ensure_ascii=False, indent=2))
        return 0

    if getattr(args, "id_only", False):
        multi = len(selected) > 1
        for row in rows:
            for j in row["jobs"]:
                jid = j.get("id", "")
                if jid:
                    print(f"{row['host']} {jid}" if multi else jid)
        return 0

    any_active = False
    for row in rows:
        for j in row["jobs"]:
            any_active = True
            ex_tag = " [EXCL]" if j.get("exclusive") else ""
            print(
                f"{row['host']:<8} {j.get('id'):<26} {j.get('caller', '?'):<7} "
                f"{fmt_duration(j.get('elapsed_s', 0)):<8} {j.get('project')}/{j.get('label')}{ex_tag}"
            )
    if not any_active:
        print("No active fleet jobs." if not mine else "No active fleet jobs for this session.")

    if hist_n > 0:
        print("\nRecent completed jobs:")
        for row in rows:
            for j in row["history"][-hist_n:]:
                rc = j.get("exit_code", "?")
                dur = fmt_duration(int(j.get("duration_s", 0)))
                print(
                    f"{row['host']:<8} {j.get('id'):<26} rc={str(rc):<4} {dur:<8} "
                    f"[{j.get('caller', '?')}] {j.get('project')}/{j.get('label')}"
                )
    return 0


def locate_job(hosts: list[dict[str, Any]], job_id: str) -> dict[str, Any] | None:
    """Find which host knows a job ID (used when the local index has no record)."""
    q = shlex.quote(job_id)
    check = (
        'S="$HOME/.local/state/fleet"; '
        f'[ -f "$S/jobs/"{q}.json ] || [ -f "$S/results/"{q}.json ] || '
        f'[ -f "$S/logs/"{q}.log ] || [ -f "$S/jobs/"{q}.starting ]'
    )

    def probe(h: dict[str, Any]) -> bool:
        rc, _, _, _ = remote_exec(h, check, timeout=5)
        return rc == 0

    with concurrent.futures.ThreadPoolExecutor(max_workers=len(hosts) or 1) as ex:
        flags = list(ex.map(probe, hosts))
    for h, ok in zip(hosts, flags):
        if ok:
            return h
    return None


def resolve_job_ref(
    hosts: list[dict[str, Any]],
    tokens: list[str],
    *,
    use_last: bool = False,
    require_session_for_last: bool = False,
    max_extra: int = 0,
    json_mode: bool = False,
) -> tuple[dict[str, Any], str, list[str]]:
    """Accept `<host> <job_id>`, a bare `<job_id>`, or --last. Returns (host, job_id, extra args)."""
    rest = list(tokens or [])
    if use_last:
        session = detect_session()
        if require_session_for_last and not session:
            die("Cannot use kill --last without a session. Use fleet kill [host] job_id.", json_mode=json_mode)
        ent = index_last(session)
        host = resolve_host(hosts, str(ent.get("host", ""))) if ent else None
        if not ent or not host:
            die("No recent job recorded on this machine for --last", json_mode=json_mode)
        assert ent is not None and host is not None
        if len(rest) > max_extra:
            die("Too many arguments with --last", json_mode=json_mode)
        return host, validate_job_id(str(ent["id"]), json_mode=json_mode), rest
    if not rest:
        die("Job ID is required (or pass --last)", json_mode=json_mode)
    if len(rest) > 2 + max_extra:
        die("Too many arguments", json_mode=json_mode)

    first_host = resolve_host(hosts, rest[0]) if len(rest) >= 2 else None
    if first_host is not None:
        return first_host, validate_job_id(rest[1], json_mode=json_mode), rest[2:]
    if len(rest) == 2 + max_extra:
        die(f"Unknown host: {rest[0]}. Known: {', '.join(x['name'] for x in hosts)}", json_mode=json_mode)

    job_id = validate_job_id(rest[0], json_mode=json_mode)
    ent = index_lookup(job_id)
    host = resolve_host(hosts, str(ent.get("host", ""))) if ent else None
    if host is None:
        host = locate_job(hosts, job_id)
    if host is None:
        die(f"Job {job_id} not found on any host", json_mode=json_mode)
    assert host is not None
    return host, job_id, rest[1:]


def cmd_logs(args: argparse.Namespace, hosts: list[dict[str, Any]]) -> int:
    host, job_id, _ = resolve_job_ref(hosts, args.ref, use_last=args.last)
    lines = max(1, int(args.lines))
    pattern = args.grep or ""

    if args.follow:
        # Streams until the job finishes, then exits (unlike a bare `tail -F`).
        grep_proc = None
        sink = None
        if pattern:
            grep_proc = subprocess.Popen(["grep", "--line-buffered", "-E", "--", pattern], stdin=subprocess.PIPE)
            sink = grep_proc.stdin
        off = 0
        start_tail = lines
        attempts = 0
        try:
            while True:
                res = watch_job(host, job_id, stream=True, off=off, start_tail=start_tail, sink=sink)
                if res.get("off") is not None:
                    off = int(res["off"])
                    start_tail = 0
                    attempts = 0
                if res["status"] != "TRANSPORT" or res.get("broken_pipe"):
                    break
                attempts += 1
                if attempts > 6:
                    die(f"Lost connection to {host['name']}: {res['stderr'] or 'ssh failed'}")
                time.sleep(min(2.0 * attempts, 10.0))
        except KeyboardInterrupt:
            return 130
        finally:
            if grep_proc is not None:
                try:
                    if grep_proc.stdin:
                        grep_proc.stdin.close()
                except OSError:
                    pass
                grep_proc.wait()
        if res["status"] in ("UNKNOWN", "STUCK"):
            die(f"Job {job_id} not found on {host['name']}")
        return 0

    log_path = f'"$HOME/.local/state/fleet/logs/"{shlex.quote(job_id)}.log'
    if pattern:
        script = (
            f"[ -f {log_path} ] || {{ echo 'log not found' >&2; exit 2; }}; "
            f"grep -E -- {shlex.quote(pattern)} {log_path} | tail -n {lines}"
        )
    else:
        script = f"[ -f {log_path} ] || {{ echo 'log not found' >&2; exit 2; }}; tail -n {lines} {log_path}"
    rc, out, err, _ = remote_exec(host, script, timeout=10)
    if rc == 2 and "log not found" in err:
        die(f"log not found for {job_id} on {host['name']} (removed by fleet gc, or the job never started)")
    if rc != 0:
        die(err.strip() or f"Log not found for {job_id} on {host['name']}")
    sys.stdout.write(out)
    return 0


WAIT_CHUNK_SEC = 45


def cmd_wait(args: argparse.Namespace, hosts: list[dict[str, Any]]) -> int:
    host, job_id, _ = resolve_job_ref(hosts, args.ref, use_last=args.last, json_mode=args.json)
    tail_n = max(0, int(args.tail))
    timeout = max(0, int(args.timeout))
    deadline = time.monotonic() + timeout if timeout > 0 else None
    transport_failures = 0

    while True:
        if deadline is not None:
            remaining = max(1, int(round(deadline - time.monotonic())))
            chunk = min(WAIT_CHUNK_SEC, remaining)
            last_chunk = chunk >= remaining
        else:
            chunk = WAIT_CHUNK_SEC
            last_chunk = False

        # One SSH round trip blocks on the worker until the job ends or the chunk expires.
        res = watch_job(
            host,
            job_id,
            stream=False,
            tail_done=tail_n,
            tail_run=tail_n if last_chunk else 0,
            max_wait=chunk,
        )
        status = res["status"]
        tail_text = res["text"].rstrip("\n")

        if status == "DONE":
            payload = job_summary_payload(host, job_id, res["meta"], tail_text, verbose=args.verbose)
            if args.json:
                print(json.dumps(payload, ensure_ascii=False))
            else:
                print(
                    f"Finished {job_id} on {host['name']}: exit={payload['exit_code']}, "
                    f"duration={fmt_duration(payload['duration_s'])}"
                )
                if payload["artifacts_count"] > 0:
                    print(f"Artifacts: {payload['artifacts_count']} file(s) -> fleet pull {job_id}")
                if tail_text:
                    print("--- tail ---")
                    print(tail_text)
            return int(payload["exit_code"])

        if status == "STUCK":
            die(
                f"Job {job_id} remained in starting state >20s on {host['name']} (failed to launch)",
                json_mode=args.json,
            )
        if status == "UNKNOWN":
            die(
                f"Job {job_id} not found (neither running nor in history) on {host['name']}",
                json_mode=args.json,
            )
        if status == "LOST":
            die(
                f"Job {job_id} on {host['name']} ended without a result (wrapper was killed or the worker restarted)",
                json_mode=args.json,
                extra={"status": "lost", "host": host["name"], "job_id": job_id, "tail": tail_text},
            )

        if status == "TRANSPORT":
            transport_failures += 1
            out_of_time = deadline is not None and time.monotonic() >= deadline
            if transport_failures > 4 or out_of_time:
                die(
                    f"Cannot reach {host['name']}: {res['stderr'] or 'ssh failed'}",
                    json_mode=args.json,
                )
            time.sleep(min(2.0 * transport_failures, 6.0))
            continue
        transport_failures = 0

        if deadline is not None and time.monotonic() >= deadline - 0.5:
            elapsed = None
            if res.get("started_at") and res.get("now"):
                elapsed = max(0, int(res["now"]) - int(res["started_at"]))
            if args.json:
                print(json.dumps({
                    "ok": True,
                    "status": "timeout",
                    "host": host["name"],
                    "job_id": job_id,
                    "elapsed_s": elapsed,
                    "tail": tail_text,
                }, ensure_ascii=False))
            else:
                run_for = f" after {fmt_duration(elapsed)}" if elapsed is not None else ""
                print(f"Timeout waiting for {job_id} on {host['name']} (still running{run_for})")
                if tail_text:
                    print("--- tail ---")
                    print(tail_text)
            return 124


def _kill_job_remote(host: dict[str, Any], job_id: str) -> tuple[int, str, str]:
    q_jid = shlex.quote(job_id)
    kill_sh = f'''
export PATH="/opt/homebrew/bin:/usr/local/bin:$HOME/.local/bin:$PATH"
STATE="$HOME/.local/state/fleet"
JOB_ID={q_jid}
JF="$STATE/jobs/$JOB_ID.json"
PF="$STATE/jobs/$JOB_ID.pgid"
SF="$STATE/jobs/$JOB_ID.starting"
RF="$STATE/logs/$JOB_ID.run.sh"
RESF="$STATE/results/$JOB_ID.json"
OUTD="$STATE/out/$JOB_ID"
EXCL="$STATE/exclusive.lock"
HIST="$STATE/history.jsonl"

FOUND=0
[ -f "$JF" ] && FOUND=1
[ -f "$SF" ] && FOUND=1
if [ -d "$EXCL" ] && [ "$(cat "$EXCL/job_id" 2>/dev/null || true)" = "$JOB_ID" ]; then
  FOUND=1
fi
if [ "$FOUND" != "1" ]; then
  echo "NOT_FOUND"
  exit 1
fi

JOB_SNAPSHOT=""
JPID=""
if [ -f "$JF" ]; then
  JOB_SNAPSHOT="$(tr -d '\\n' < "$JF" 2>/dev/null || true)"
  JPID="$(sed -n 's/.*"pid"[[:space:]]*:[[:space:]]*\\([0-9][0-9]*\\).*/\\1/p' "$JF" | head -n 1)"
fi
CPGID="$(cat "$PF" 2>/dev/null || true)"

DOCKER_REMOVED=0
if command -v docker >/dev/null 2>&1; then
  DCIDS="$(docker ps -q --filter "label=fleet.job=$JOB_ID" 2>/dev/null || true)"
  if [ -n "$DCIDS" ]; then
    docker rm -f $DCIDS >/dev/null 2>&1 || true
    DOCKER_REMOVED="$(printf '%s\\n' "$DCIDS" | wc -l | tr -d ' ')"
  fi
fi

if [ -n "$CPGID" ]; then
  kill -TERM "-$CPGID" 2>/dev/null || true
fi
if [ -n "$JPID" ] && kill -0 "$JPID" 2>/dev/null; then
  pkill -TERM -P "$JPID" 2>/dev/null || true
  kill -TERM "$JPID" 2>/dev/null || true
fi

WAIT_I=0
while [ "$WAIT_I" -lt 10 ]; do
  ALIVE=0
  [ -n "$JPID" ] && kill -0 "$JPID" 2>/dev/null && ALIVE=1
  [ -n "$CPGID" ] && kill -0 "-$CPGID" 2>/dev/null && ALIVE=1
  [ "$ALIVE" = "0" ] && break
  sleep 0.2
  WAIT_I=$((WAIT_I + 1))
done

if [ -n "$CPGID" ] && kill -0 "-$CPGID" 2>/dev/null; then
  kill -KILL "-$CPGID" 2>/dev/null || true
fi
if [ -n "$JPID" ] && kill -0 "$JPID" 2>/dev/null; then
  pkill -KILL -P "$JPID" 2>/dev/null || true
  kill -KILL "$JPID" 2>/dev/null || true
fi

if [ -d "$EXCL" ]; then
  LPID="$(cat "$EXCL/pid" 2>/dev/null || true)"
  LJOB="$(cat "$EXCL/job_id" 2>/dev/null || true)"
  if [ "$LJOB" = "$JOB_ID" ] || {{ [ -n "$JPID" ] && [ "$LPID" = "$JPID" ]; }} || {{ [ -n "$LPID" ] && ! kill -0 "$LPID" 2>/dev/null; }}; then
    rm -rf "$EXCL" 2>/dev/null || true
  fi
fi

END_TS="$(date +%s)"
if [ -n "$JOB_SNAPSHOT" ]; then
  ST_TS="$(printf '%s' "$JOB_SNAPSHOT" | sed -n 's/.*"started_at"[[:space:]]*:[[:space:]]*\\([0-9][0-9]*\\).*/\\1/p' | head -n 1)"
  [ -z "$ST_TS" ] && ST_TS="$END_TS"
  DUR=$((END_TS - ST_TS))
  if [ ! -f "$RESF" ]; then
    mkdir -p "$STATE/results"
    chmod 700 "$STATE/results" 2>/dev/null || true
    if command -v python3 >/dev/null 2>&1; then
      python3 - "$RESF" "$JOB_SNAPSHOT" "$END_TS" "$DUR" "$OUTD" <<'__FLEET_KILL_RES__' || true
import json, os, sys
resf, snap, end_s, dur_s, outd = sys.argv[1:6]
meta = json.loads(snap)
meta.update({{
    "schema_version": 1,
    "finished_at": int(end_s),
    "duration_s": int(dur_s),
    "exit_code": 137,
    "out_dir": outd,
    "result": resf,
    "artifacts": [],
}})
tmp = resf + ".tmp." + str(os.getpid())
with open(tmp, "w", encoding="utf-8") as f:
    print(json.dumps(meta, ensure_ascii=False, separators=(",", ":")), file=f)
os.chmod(tmp, 0o600)
os.replace(tmp, resf)
__FLEET_KILL_RES__
    fi
  fi
  if ! grep -Fq "\\"$JOB_ID\\"" "$HIST" 2>/dev/null; then
    SNAP_PRE="$(printf '%s' "$JOB_SNAPSHOT" | sed 's/}}$//')"
    printf '%s,"finished_at":%s,"duration_s":%s,"exit_code":137}}\\n' "$SNAP_PRE" "$END_TS" "$DUR" >> "$HIST"
  fi
fi

rm -f "$JF" "$PF" "$SF" "$RF" 2>/dev/null || true
echo "KILLED=pid:${{JPID:-none}},pgid:${{CPGID:-none}},docker:${{DOCKER_REMOVED}}"
'''
    rc, out, err, _ = remote_exec(host, kill_sh, timeout=12)
    return rc, out, err


def cmd_kill(args: argparse.Namespace, hosts: list[dict[str, Any]]) -> int:
    host, job_id, _ = resolve_job_ref(
        hosts, args.ref, use_last=args.last, require_session_for_last=True, json_mode=args.json,
    )
    rc, out, _ = _kill_job_remote(host, job_id)
    if rc != 0:
        die(f"Job {job_id} not found on {host['name']}", json_mode=args.json)
    if args.json:
        print(json.dumps({"ok": True, "host": host["name"], "job_id": job_id, "detail": out.strip()}, ensure_ascii=False))
    else:
        print(f"Killed {job_id} on {host['name']} ({out.strip()})")
    return 0


def _sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fp:
        while True:
            chunk = fp.read(65536)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def _verify_pull_dir(target: Path, artifacts: list[dict[str, Any]]) -> tuple[bool, str]:
    root_resolved = target.resolve()
    for art in artifacts:
        rel = str(art.get("path", ""))
        fp = target / rel
        if fp.is_symlink():
            return False, f"symlink found at {rel}"
        if not fp.is_file():
            return False, f"missing file {rel}"
        try:
            fp.resolve().relative_to(root_resolved)
        except ValueError:
            return False, f"path escapes target: {rel}"
        exp_size = art.get("size")
        if exp_size is not None and fp.stat().st_size != int(exp_size):
            return False, f"size mismatch for {rel}"
        exp_sha = art.get("sha256")
        if exp_sha and _sha256_file(fp) != str(exp_sha):
            return False, f"sha256 mismatch for {rel}"
    return True, ""


def pull_artifacts(
    host: dict[str, Any],
    job_id: str,
    *,
    dest: str = "fleet-out",
    max_mb: int = 500,
    overwrite: bool = False,
    json_mode: bool = False,
) -> dict[str, Any]:
    """Download and verify a job's $FLEET_OUT files. Returns the result payload."""
    q_jid = shlex.quote(job_id)
    fetch_sh = f'''STATE="$HOME/.local/state/fleet"
JOB_ID={q_jid}
RESF="$STATE/results/$JOB_ID.json"
OUTD="$STATE/out/$JOB_ID"
if [ -f "$RESF" ]; then
  cat "$RESF"
  exit 0
fi
if [ -d "$OUTD" ]; then
  python3 - "$JOB_ID" "$OUTD" <<'__FLEET_PULL_SCAN__'
import hashlib, json, os, sys
job_id, out_dir = sys.argv[1], sys.argv[2]
artifacts = []
for root, dirnames, filenames in os.walk(out_dir, followlinks=False):
    dirnames[:] = sorted(d for d in dirnames if not os.path.islink(os.path.join(root, d)))
    for fn in sorted(filenames):
        full = os.path.join(root, fn)
        if os.path.islink(full) or not os.path.isfile(full):
            continue
        rel = os.path.relpath(full, out_dir).replace(os.sep, "/")
        h = hashlib.sha256()
        size = 0
        with open(full, "rb") as fp:
            while True:
                chunk = fp.read(65536)
                if not chunk:
                    break
                h.update(chunk)
                size += len(chunk)
        artifacts.append({{"path": rel, "size": size, "sha256": h.hexdigest()}})
print(json.dumps({{"schema_version": 1, "id": job_id, "out_dir": out_dir, "artifacts": artifacts}}, ensure_ascii=False))
__FLEET_PULL_SCAN__
  exit 0
fi
echo "NOT_FOUND" >&2
exit 2'''

    rc, out, err, _ = remote_exec(host, fetch_sh, timeout=12)
    if rc != 0:
        die(
            f"No result manifest or artifact directory found for {job_id} on {host['name']} ({err.strip() or 'not found'})",
            json_mode=json_mode,
        )
    try:
        manifest = json.loads(out.strip())
    except Exception as exc:
        die(f"Invalid result manifest for {job_id} on {host['name']}: {exc}", json_mode=json_mode)

    raw_artifacts = manifest.get("artifacts")
    if not isinstance(raw_artifacts, list):
        raw_artifacts = []

    artifacts: list[dict[str, Any]] = []
    total_bytes = 0
    artifact_paths_set: set[str] = set()
    for item in raw_artifacts:
        if not isinstance(item, dict):
            continue
        rel = str(item.get("path", "")).strip()
        if (
            not rel
            or rel in (".", "..")
            or rel.startswith("/")
            or rel.startswith("~")
            or "\x00" in rel
            or "\\" in rel
        ):
            die(f"Unsafe artifact path rejected: {rel!r}", json_mode=json_mode)
        parts = PurePosixPath(rel).parts
        if any(p in ("..", "", "/") for p in parts):
            die(f"Unsafe artifact traversal path rejected: {rel!r}", json_mode=json_mode)
        size = int(item.get("size", 0))
        total_bytes += max(0, size)
        artifact_paths_set.add(rel)
        artifacts.append({
            "path": rel,
            "size": size,
            "sha256": str(item.get("sha256", "")),
        })

    max_mb = int(max_mb)
    if max_mb > 0 and total_bytes > max_mb * 1024 * 1024:
        die(
            f"Total artifact size {total_bytes / (1024 * 1024):.1f} MB exceeds --max-mb {max_mb} (pass --max-mb 0 to disable limit)",
            json_mode=json_mode,
        )

    base = Path(dest or "fleet-out").expanduser().resolve()
    dest_dir = base / host["name"] / job_id
    manifest_name = "fleet-result.json" if "result.json" in artifact_paths_set else "result.json"

    if dest_dir.exists():
        ok_match, reason = _verify_pull_dir(dest_dir, artifacts)
        has_manifest = (dest_dir / manifest_name).is_file() or (dest_dir / "result.json").is_file()
        if ok_match and (artifacts or has_manifest) and not overwrite:
            payload = {
                "ok": True,
                "host": host["name"],
                "job_id": job_id,
                "dest": str(dest_dir),
                "files": len(artifacts),
                "bytes": total_bytes,
                "reused": True,
                "manifest": str(dest_dir / manifest_name),
            }
            return payload
        if not overwrite:
            die(
                f"Destination already exists and differs ({reason or 'existing files'}): {dest_dir}. Preserved existing copy; pass --overwrite to replace.",
                json_mode=json_mode,
            )

    dest_dir.parent.mkdir(parents=True, exist_ok=True)
    staging_dir = dest_dir.parent / f".{job_id}.tmp.{os.getpid()}.{secrets.token_hex(2)}"
    staging_dir.mkdir(parents=True, exist_ok=False)
    try:
        if artifacts:
            nul_payload = b"\x00".join(a["path"].encode("utf-8") for a in artifacts) + b"\x00"
            rsync_cmd = [
                RSYNC_BIN,
                "-az",
                "--no-links",
                "--files-from=-",
                "--from0",
                "-e",
                _rsync_ssh_arg(),
                f"{host['ssh']}:.local/state/fleet/out/{job_id}/",
                f"{staging_dir}/",
            ]
            rr = subprocess.run(rsync_cmd, input=nul_payload, capture_output=True)
            if rr.returncode != 0:
                err_msg = (rr.stderr or rr.stdout).decode("utf-8", errors="replace").strip()[:400]
                raise RuntimeError(f"rsync pull failed: {err_msg}")
            ok_v, v_reason = _verify_pull_dir(staging_dir, artifacts)
            if not ok_v:
                raise RuntimeError(f"SHA-256 verification failed after pull: {v_reason}")

        (staging_dir / manifest_name).write_text(
            json.dumps(manifest, ensure_ascii=False, indent=2) + "\n",
            encoding="utf-8",
        )

        if dest_dir.exists():
            backup_dir = dest_dir.parent / f".{job_id}.old.{os.getpid()}.{secrets.token_hex(2)}"
            dest_dir.rename(backup_dir)
            try:
                staging_dir.rename(dest_dir)
            except Exception:
                backup_dir.rename(dest_dir)
                raise
            shutil.rmtree(backup_dir, ignore_errors=True)
        else:
            staging_dir.rename(dest_dir)
    except Exception as exc:
        shutil.rmtree(staging_dir, ignore_errors=True)
        die(str(exc), json_mode=json_mode)

    payload = {
        "ok": True,
        "host": host["name"],
        "job_id": job_id,
        "dest": str(dest_dir),
        "files": len(artifacts),
        "bytes": total_bytes,
        "reused": False,
        "manifest": str(dest_dir / manifest_name),
    }
    return payload


def cmd_pull(args: argparse.Namespace, hosts: list[dict[str, Any]]) -> int:
    host, job_id, extra = resolve_job_ref(hosts, args.ref, use_last=args.last, max_extra=1, json_mode=args.json)
    if args.dest and extra:
        die("Give the destination once: either --to DEST or the positional dest", json_mode=args.json, code=2)
    payload = pull_artifacts(
        host,
        job_id,
        dest=args.dest or (extra[0] if extra else "fleet-out"),
        max_mb=args.max_mb,
        overwrite=args.overwrite,
        json_mode=args.json,
    )
    if args.json:
        print(json.dumps(payload, ensure_ascii=False))
    elif payload["reused"]:
        print(f"Already up to date (verified SHA-256): {payload['dest']} ({payload['files']} file(s))")
    else:
        total_bytes = int(payload["bytes"])
        size_s = f"{total_bytes / (1024 * 1024):.2f} MB" if total_bytes >= 1024 * 1024 else f"{total_bytes / 1024:.1f} KB"
        print(f"Pulled {payload['files']} file(s) ({size_s}) from {host['name']}:{job_id} -> {payload['dest']}")
    return 0


def _sync_excludes(*, git_tree: bool, include_env: bool) -> list[str]:
    patterns = SECRET_SYNC_EXCLUDES if git_tree else DEFAULT_SYNC_EXCLUDES
    return [pat for pat in patterns if not (include_env and pat in DOTENV_PATTERNS)]


def _matches_sync_pattern(rel_path: str, patterns: list[str]) -> bool:
    parts = PurePosixPath(rel_path).parts
    base = parts[-1] if parts else rel_path
    for raw in patterns:
        pat = raw.rstrip("/")
        if not pat:
            continue
        anchored = pat.startswith("/")
        pat_clean = pat.lstrip("/")
        if anchored:
            if fnmatch.fnmatch(rel_path, pat_clean) or fnmatch.fnmatch(rel_path, f"{pat_clean}/*"):
                return True
        else:
            if fnmatch.fnmatch(base, pat_clean) or fnmatch.fnmatch(rel_path, pat_clean):
                return True
            if any(fnmatch.fnmatch(p, pat_clean) for p in parts):
                return True
    return False


def _is_broad_remote_path(remote_dir: str) -> bool:
    norm = remote_dir.strip().rstrip("/") or "/"
    if norm in {"/", "~", "$HOME", "~/fleet-work", ".", ".."}:
        return True
    if norm.startswith(("/home/", "/Users/")):
        parts = [p for p in norm.split("/") if p]
        if len(parts) <= 2:
            return True
        if len(parts) == 3 and parts[2] == "fleet-work":
            return True
    return False


def _rsync_stats(text: str) -> str:
    picked = []
    for line in text.splitlines():
        # openrsync (the stock macOS rsync) prints "Number of files transferred:".
        if (
            "Number of regular files transferred:" in line
            or "Number of files transferred:" in line
            or "Total transferred file size:" in line
        ):
            picked.append(line.strip())
    return "; ".join(picked)


def _rsync_ssh_arg() -> str:
    return f"{shlex.quote(SSH_BIN)} -o BatchMode=yes -o ConnectTimeout=5"


SYNC_PLAN_MAX_FILES = 200


def _rsync_planned_files(text: str) -> list[str]:
    """File names from `rsync --dry-run --out-format=%n` output (the lines before the statistics)."""
    names: list[str] = []
    for line in text.splitlines():
        line = line.rstrip("\r")
        if line.startswith("Number of files"):
            break
        if not line.strip() or line.endswith("/") or line.startswith(("sending ", "building ", "created ")):
            continue
        names.append(line)
    return names


# Removes files that an earlier `--git` sync put on the worker and that no longer exist locally.
# Only paths recorded in the previous manifest are touched, so build output and caches survive.
PRUNE_SCRIPT = r'''
case "$RDIR" in "~") RDIR="$HOME" ;; "~/"*) RDIR="$HOME/${RDIR#"~/"}" ;; esac
MDIR="$HOME/.local/state/fleet/sync"
mkdir -p "$MDIR"
chmod 700 "$MDIR" 2>/dev/null || true
OLD="$MDIR/$MKEY.list"
NEW="$MDIR/$MKEY.new.$$"
LC_ALL=C sort -u > "$NEW"
REMOVED=0
if [ -f "$OLD" ] && [ -d "$RDIR" ]; then
  LC_ALL=C comm -23 "$OLD" "$NEW" > "$NEW.gone"
  while IFS= read -r f; do
    case "$f" in ""|/*|*..*) continue ;; esac
    if [ -f "$RDIR/$f" ] || [ -L "$RDIR/$f" ]; then
      rm -f -- "$RDIR/$f" && REMOVED=$((REMOVED + 1))
    fi
  done < "$NEW.gone"
  rm -f "$NEW.gone"
fi
mv -f "$NEW" "$OLD"
echo "PRUNED=$REMOVED"
'''


def sync_tree(
    *,
    local: Path,
    host: dict[str, Any],
    remote_dir: str,
    isolated: bool = False,
    git: bool = False,
    ref: str = "",
    delete: bool = False,
    force: bool = False,
    include_env: bool = False,
    no_default_excludes: bool = False,
    exclude: list[str] | None = None,
    init_cache: bool = False,
    dry_run: bool = False,
    json_mode: bool = False,
) -> dict[str, Any]:
    """Copy a local tree to a worker. Shared by `fleet sync` and `fleet run --sync`."""
    if git and ref:
        die("Cannot combine --git and --ref", json_mode=json_mode)
    if git and delete:
        die("Cannot combine --git with --delete (use --isolated or standard sync --delete)", json_mode=json_mode)

    if isolated:
        suffix = f"{datetime.datetime.now().strftime('%H%M%S')}-{secrets.token_hex(2)}"
        remote_dir = f"{remote_dir.rstrip('/')}-{suffix}"

    if delete:
        if _is_broad_remote_path(remote_dir):
            die(f"Refusing --delete on broad remote path: {remote_dir}", json_mode=json_mode)
        if not isolated and not force:
            st = probe_host(host, include_rex=False, timeout=5)
            if st["reachable"] and st["state"] == "exclusive":
                die(
                    f"Host {host['name']} has an active exclusive lock; refusing --delete on shared dir {remote_dir}. Use --isolated or --force.",
                    json_mode=json_mode,
                )

    # Honest --dry-run: do not create remote directories during a dry run.
    # When the worker has no copy yet, compare against an empty local directory instead.
    remote_abs = ""
    remote_exists = True
    dry_tmp: tempfile.TemporaryDirectory[str] | None = None
    if dry_run:
        q_rdir = shlex.quote(remote_dir)
        chk_cmd = (
            f'RDIR={q_rdir}; '
            'case "$RDIR" in "~") RDIR="$HOME";; "~/"*) RDIR="$HOME/${RDIR#"~/"}";; esac; '
            'if [ -d "$RDIR" ]; then printf "FLEET_RDIR=%s\\n" "$RDIR"; else echo FLEET_RDIR_MISSING; fi'
        )
        rc, chk_out, err, _ = remote_exec(host, chk_cmd, timeout=8)
        if rc != 0:
            die(f"Failed to check remote dir {remote_dir} on {host['name']}: {err.strip()}", json_mode=json_mode)
        m_abs = re.search(r"^FLEET_RDIR=(/.*)$", chk_out, re.M)
        remote_abs = m_abs.group(1).rstrip("\r") if m_abs else ""
        remote_exists = bool(m_abs)
        if not remote_exists:
            dry_tmp = tempfile.TemporaryDirectory(prefix="fleet-dry-")
    if not dry_run:
        q_rdir = shlex.quote(remote_dir)
        mk_cmd = (
            f'RDIR={q_rdir}; '
            'case "$RDIR" in "~") RDIR="$HOME";; "~/"*) RDIR="$HOME/${RDIR#"~/"}";; esac; '
            'mkdir -p "$RDIR" && printf "FLEET_RDIR=%s\\n" "$RDIR"'
        )
        if init_cache:
            mk_cmd += ' && mkdir -p "$HOME/fleet-cache/bundle" "$HOME/fleet-cache/npm" "$HOME/fleet-cache/uv"'
        rc, mk_out, err, _ = remote_exec(host, mk_cmd, timeout=8)
        if rc != 0:
            die(f"Failed to prepare remote dir {remote_dir} on {host['name']}: {err.strip()}", json_mode=json_mode)
        m_abs = re.search(r"^FLEET_RDIR=(/.*)$", mk_out, re.M)
        remote_abs = m_abs.group(1).rstrip("\r") if m_abs else ""

    # Expand leading ~/ for rsync path
    rsync_remote = remote_dir[2:] if remote_dir.startswith("~/") else remote_dir
    rsync_dest = f"{dry_tmp.name}/" if dry_tmp is not None else f"{host['ssh']}:{rsync_remote}/"
    dry_flags = ["--dry-run", "--out-format=%n"] if dry_run else []
    planned: list[str] = []

    excludes = [] if no_default_excludes else _sync_excludes(git_tree=git or bool(ref), include_env=include_env)
    excludes.extend(exclude or [])

    t0 = time.monotonic()
    sync_mode = "ref" if ref else ("git" if git else "rsync")
    ref_sha = ""
    transferred = ""
    pruned = 0

    if ref:
        rev = subprocess.run(
            ["git", "-C", str(local), "rev-parse", "--verify", f"{ref}^{{commit}}"],
            capture_output=True,
            text=True,
        )
        if rev.returncode != 0:
            die(f"Invalid git ref {ref!r} in {local}: {(rev.stderr or rev.stdout).strip()}", json_mode=json_mode)
        ref_sha = rev.stdout.strip()

        with tempfile.TemporaryDirectory(prefix="fleet-ref-") as tmpdir:
            arch = subprocess.Popen(
                ["git", "-C", str(local), "archive", "--format=tar", ref_sha],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            )
            tar_p = subprocess.Popen(
                ["tar", "-xf", "-", "-C", tmpdir],
                stdin=arch.stdout,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            )
            assert arch.stdout is not None
            arch.stdout.close()
            _, tar_err = tar_p.communicate()
            arch_err = arch.stderr.read() if arch.stderr else b""
            arch_rc = arch.wait()
            if arch_rc != 0 or tar_p.returncode != 0:
                msg = (arch_err + tar_err).decode("utf-8", errors="replace").strip()
                die(f"git archive failed for {ref}: {msg}", json_mode=json_mode)

            cmd = [RSYNC_BIN, "-az", "--stats"]
            if delete:
                cmd.append("--delete")
            cmd.extend(dry_flags)
            for pat in [".git", *excludes]:
                cmd.extend(["--exclude", pat])
            cmd.extend(["-e", _rsync_ssh_arg()])
            cmd.extend([f"{tmpdir}/", rsync_dest])
            r = subprocess.run(cmd, capture_output=True, text=True)
            if r.returncode != 0:
                die(
                    f"rsync failed: {(r.stderr or r.stdout).strip()[:400]}",
                    json_mode=json_mode,
                    extra={"rsync_exit": r.returncode},
                )
            transferred = _rsync_stats(r.stdout)
            planned = _rsync_planned_files(r.stdout) if dry_run else []
    elif git:
        chk = subprocess.run(
            ["git", "-C", str(local), "rev-parse", "--is-inside-work-tree"],
            capture_output=True,
            text=True,
        )
        if chk.returncode != 0:
            die(f"--git requires a git repository: {local}", json_mode=json_mode)
        ls = subprocess.run(
            ["git", "-C", str(local), "ls-files", "-z", "--cached", "--others", "--exclude-standard"],
            capture_output=True,
        )
        if ls.returncode != 0:
            die(f"git ls-files failed: {ls.stderr.decode('utf-8', errors='replace').strip()}", json_mode=json_mode)
        filter_pats = [".git", *excludes]
        selected_files: list[bytes] = []
        for raw_entry in ls.stdout.split(b"\x00"):
            if not raw_entry:
                continue
            rel = raw_entry.decode("utf-8", errors="surrogateescape")
            if rel == ".git" or rel.startswith(".git/"):
                continue
            if _matches_sync_pattern(rel, filter_pats):
                continue
            full_p = local / rel
            if not (full_p.exists() or full_p.is_symlink()):
                continue
            selected_files.append(raw_entry)

        if selected_files:
            cmd = [RSYNC_BIN, "-az", "--stats", "--files-from=-", "--from0"]
            cmd.extend(dry_flags)
            cmd.extend(["-e", _rsync_ssh_arg()])
            cmd.extend([f"{local}/", rsync_dest])
            r = subprocess.run(cmd, input=b"\x00".join(selected_files) + b"\x00", capture_output=True)
            stdout_t = r.stdout.decode("utf-8", errors="replace")
            stderr_t = r.stderr.decode("utf-8", errors="replace")
            if r.returncode != 0:
                die(
                    f"rsync --git failed: {(stderr_t or stdout_t).strip()[:400]}",
                    json_mode=json_mode,
                    extra={"rsync_exit": r.returncode},
                )
            transferred = _rsync_stats(stdout_t)
            planned = _rsync_planned_files(stdout_t) if dry_run else []
        else:
            transferred = "Number of regular files transferred: 0"

        if not isolated and not dry_run:
            manifest = b"\n".join(f for f in selected_files if b"\n" not in f) + b"\n"
            mkey = hashlib.sha1(f"{local}\x00{remote_dir}".encode("utf-8", errors="surrogateescape")).hexdigest()[:20]
            prune = f"RDIR={shlex.quote(remote_dir)}\nMKEY={mkey}\n" + PRUNE_SCRIPT
            prc, pout, perr, _ = remote_exec(host, prune, timeout=20, input_data=manifest)
            if prc != 0:
                die(f"Failed to update sync manifest on {host['name']}: {perr.strip()}", json_mode=json_mode)
            m = re.search(r"PRUNED=(\d+)", pout)
            pruned = int(m.group(1)) if m else 0
    else:
        cmd = [RSYNC_BIN, "-az", "--stats"]
        if delete:
            cmd.append("--delete")
        cmd.extend(dry_flags)
        for pat in excludes:
            cmd.extend(["--exclude", pat])
        cmd.extend(["-e", _rsync_ssh_arg()])
        cmd.extend([f"{local}/", rsync_dest])
        r = subprocess.run(cmd, capture_output=True, text=True)
        if r.returncode != 0:
            die(
                f"rsync failed: {(r.stderr or r.stdout).strip()[:400]}",
                json_mode=json_mode,
                extra={"rsync_exit": r.returncode},
            )
        transferred = _rsync_stats(r.stdout)
        planned = _rsync_planned_files(r.stdout) if dry_run else []

    if dry_tmp is not None:
        dry_tmp.cleanup()

    payload: dict[str, Any] = {
        "ok": True,
        "host": host["name"],
        "local": str(local),
        # Absolute path on the worker (falls back to the ~ form on --dry-run).
        "remote": remote_abs or remote_dir,
        "mode": sync_mode,
        "isolated": bool(isolated),
        "duration_s": round(time.monotonic() - t0, 2),
        "dry_run": dry_run,
        "stats": transferred,
        "pruned": pruned,
    }
    if ref_sha:
        payload["ref_sha"] = ref_sha
    if dry_run:
        payload["remote_exists"] = remote_exists
        payload["files_count"] = len(planned)
        payload["files"] = planned[:SYNC_PLAN_MAX_FILES]
    return payload


def cmd_sync(args: argparse.Namespace, hosts: list[dict[str, Any]]) -> int:
    local = Path(args.local_dir).expanduser().resolve()
    if not local.is_dir():
        die(f"Local directory does not exist: {local}", json_mode=args.json)

    if ":" in args.target:
        host_tok, remote_dir = args.target.split(":", 1)
    else:
        host_tok = args.target
        remote_dir = f"~/fleet-work/{local.name}"

    host = resolve_host(hosts, host_tok)
    if not host:
        die(f"Unknown host: {host_tok}", json_mode=args.json)
    assert host is not None

    payload = sync_tree(
        local=local,
        host=host,
        remote_dir=remote_dir,
        isolated=args.isolated,
        git=args.git,
        ref=args.ref or "",
        delete=args.delete,
        force=args.force,
        include_env=args.include_env,
        no_default_excludes=args.no_default_excludes,
        exclude=args.exclude or [],
        init_cache=args.init_cache,
        dry_run=args.dry_run,
        json_mode=args.json,
    )

    if args.json:
        print(json.dumps(payload, ensure_ascii=False))
    else:
        mode_bits = [payload["mode"]]
        if payload["isolated"]:
            mode_bits.append("isolated")
        if payload["dry_run"]:
            mode_bits.append("dry-run")
        if payload.get("ref_sha"):
            mode_bits.append(payload["ref_sha"][:8])
        print(f"Synced {local} -> {host['name']}:{payload['remote']} in {payload['duration_s']}s ({', '.join(mode_bits)})")
        if payload["stats"]:
            print(f"  {payload['stats']}")
        if payload["pruned"]:
            print(f"  Removed {payload['pruned']} file(s) deleted locally")
    return 0


def scan_mutagen() -> list[dict[str, Any]]:
    if not MUTAGEN_BIN:
        return []
    try:
        r = subprocess.run([MUTAGEN_BIN, "sync", "list"], capture_output=True, text=True, timeout=5)
        if r.returncode != 0:
            return []
        sessions: list[dict[str, Any]] = []
        cur: dict[str, Any] = {}
        for line in r.stdout.splitlines():
            s = line.strip()
            if s.startswith("Name:"):
                if cur:
                    sessions.append(cur)
                cur = {"name": s.split(":", 1)[1].strip(), "conflicts": 0, "status": "", "connected": True}
            elif s.startswith("Conflicts:") and cur:
                try:
                    cur["conflicts"] = int(s.split(":", 1)[1].strip())
                except ValueError:
                    pass
            elif s.startswith("Status:") and cur:
                cur["status"] = s.split(":", 1)[1].strip()
            elif s.startswith("Connected: No") and cur:
                cur["connected"] = False
        if cur:
            sessions.append(cur)
        return sessions
    except Exception:
        return []


def _audit_host_storage(host: dict[str, Any], timeout: int = 6) -> tuple[dict[str, Any] | None, list[dict[str, Any]]]:
    script = r'''STATE="$HOME/.local/state/fleet"
WORK="$HOME/fleet-work"
echo "===STATE_DU==="
if [ -d "$STATE" ]; then
  du -sk "$STATE" 2>/dev/null | awk '{print "total\t"$1}' || true
  [ -d "$STATE/logs" ] && du -sk "$STATE/logs" 2>/dev/null | awk '{print "logs\t"$1}' || true
  [ -d "$STATE/out" ] && du -sk "$STATE/out" 2>/dev/null | awk '{print "out\t"$1}' || true
fi
echo "===WORK_DU==="
if [ -d "$WORK" ]; then
  for d in "$WORK"/*; do
    [ -e "$d" ] || continue
    du -sk "$d" 2>/dev/null || true
  done | sort -rn | head -n 10
fi'''
    rc, out, _, _ = remote_exec(host, script, timeout=timeout)
    if rc != 0:
        return None, []
    sec = ""
    state_kb: dict[str, int] = {}
    work_dirs: list[dict[str, Any]] = []
    for line in out.splitlines():
        s = line.strip()
        if s == "===STATE_DU===":
            sec = "STATE"
            continue
        if s == "===WORK_DU===":
            sec = "WORK"
            continue
        if not s:
            continue
        parts = s.split(None, 1)
        if len(parts) != 2:
            continue
        if sec == "STATE":
            try:
                state_kb[parts[0]] = int(parts[1])
            except ValueError:
                pass
        elif sec == "WORK":
            try:
                kb = int(parts[0])
                p_name = Path(parts[1]).name
                work_dirs.append({
                    "host": host["name"],
                    "path": f"~/fleet-work/{p_name}",
                    "size_mb": round(kb / 1024.0, 1),
                })
            except ValueError:
                pass
    state_entry = None
    if state_kb:
        state_entry = {
            "host": host["name"],
            "total_mb": round(state_kb.get("total", 0) / 1024.0, 1),
            "logs_mb": round(state_kb.get("logs", 0) / 1024.0, 1),
            "out_mb": round(state_kb.get("out", 0) / 1024.0, 1),
        }
    return state_entry, work_dirs


_SIZE_UNITS_GB = {"B": 1e-9, "KB": 1e-6, "MB": 1e-3, "GB": 1.0, "TB": 1e3}


def _size_to_gb(text: str) -> float:
    m = re.search(r"([\d.]+)\s*([kKMGT]?B)", text or "")
    if not m:
        return 0.0
    try:
        return float(m.group(1)) * _SIZE_UNITS_GB.get(m.group(2).upper(), 0.0)
    except ValueError:
        return 0.0


def parse_docker_df(text: str) -> list[dict[str, Any]]:
    """Parse `docker system df --format '{{.Type}}\t{{.Size}}\t{{.Reclaimable}}'`."""
    rows: list[dict[str, Any]] = []
    for line in text.splitlines():
        parts = line.rstrip("\r").split("\t")
        if len(parts) != 3 or not parts[0].strip():
            continue
        rows.append({
            "type": parts[0].strip(),
            "size": parts[1].strip(),
            "reclaimable": parts[2].strip(),
            "reclaimable_gb": round(_size_to_gb(parts[2]), 2),
        })
    return rows


def _audit_host_docker(host: dict[str, Any], timeout: int = 20) -> list[dict[str, Any]]:
    script = (
        'export PATH="/opt/homebrew/bin:/usr/local/bin:$PATH"\n'
        "command -v docker >/dev/null 2>&1 || exit 0\n"
        "docker system df --format '{{.Type}}\t{{.Size}}\t{{.Reclaimable}}' 2>/dev/null || true\n"
    )
    rc, out, _, _ = remote_exec(host, script, timeout=timeout)
    if rc != 0:
        return []
    return [{"host": host["name"], **row} for row in parse_docker_df(out)]


def cmd_container(args: argparse.Namespace, hosts: list[dict[str, Any]]) -> int:
    """Revalidate the immutable selection immediately before applying an explicit action."""
    targets = [h for h in hosts if h["ssh"] == args.host]
    if len(targets) != 1 or args.host.startswith("-"):
        die("Container target is missing or ambiguous", json_mode=args.json)
    ids = list(dict.fromkeys(args.ids))
    if not all(re.fullmatch(r"[a-f0-9]{64}", cid) for cid in ids):
        die("Expected full container IDs", json_mode=args.json)
    removing = args.action == "remove"
    if removing and not args.confirm:
        die("Removal requires a separate confirmation", json_mode=args.json)
    host = targets[0]
    status = probe_host(host, include_rex=False)
    allowed = {c["id"] for c in status["containers"] if not c["protected"] and c["stale"] == removing}
    if not status["reachable"] or not set(ids).issubset(allowed):
        die("Container selection changed, refresh and select again", json_mode=args.json)
    verb = "rm -f" if removing else "stop"
    script = f'{REMOTE_PATH_EXPORT}\ndocker {verb} ' + " ".join(ids)
    rc, _, err, _ = remote_exec(host, script, timeout=30)
    if rc:
        die(err.strip() or f"docker {verb} failed", json_mode=args.json)
    print(json.dumps({"ok": True, "count": len(ids)}) if args.json else len(ids))
    return 0


def _mutagen_issues() -> list[dict[str, Any]]:
    return [m for m in scan_mutagen() if m["conflicts"] > 0 or not m["connected"]]


def cmd_clean(args: argparse.Namespace, hosts: list[dict[str, Any]]) -> int:
    if args.mutagen_only:
        if not args.json or args.hosts:
            die("--mutagen-only requires --json without host filters", json_mode=args.json, code=2)
        print(json.dumps({"ok": True, "mutagen_issues": _mutagen_issues()}, ensure_ascii=False))
        return 0
    selected = resolve_hosts_arg(hosts, args.hosts)
    results = probe_all(selected, include_rex=False, timeout=args.timeout)
    mutagen_issues = _mutagen_issues()

    reachable_hosts = [
        h for h in selected
        if any(r["name"] == h["name"] and r["reachable"] for r in results)
    ]
    state_usage: list[dict[str, Any]] = []
    work_dirs: list[dict[str, Any]] = []
    docker_usage: list[dict[str, Any]] = []
    if reachable_hosts:
        with concurrent.futures.ThreadPoolExecutor(max_workers=len(reachable_hosts) * 2) as ex:
            futs = [ex.submit(_audit_host_storage, h, args.timeout) for h in reachable_hosts]
            dfuts = [ex.submit(_audit_host_docker, h) for h in reachable_hosts]
            for f in futs:
                se, wds = f.result()
                if se:
                    state_usage.append(se)
                work_dirs.extend(wds)
            for df in dfuts:
                docker_usage.extend(df.result())

    findings: dict[str, Any] = {
        "ok": True,
        "stale_containers": [],
        "disk_warnings": [],
        "mutagen_issues": mutagen_issues,
        "state_usage": state_usage,
        "work_dirs": work_dirs,
        "docker_usage": docker_usage,
    }
    for r in results:
        if not r["reachable"]:
            continue
        for c in r["stale_containers"]:
            docker_cmd = (
                f"PATH=/opt/homebrew/bin:/usr/local/bin:$PATH docker rm -f {shlex.quote(c['name'])}"
                if r["os"] == "macos"
                else f"docker rm -f {shlex.quote(c['name'])}"
            )
            findings["stale_containers"].append({
                "id": c["id"],
                "host": r["name"],
                "name": c["name"],
                "status": c["status"],
                "age_hours": c["age_hours"],
                "suggested_cmd": f"ssh {r['ssh']} '{docker_cmd}'",
            })
        if r["disk_free_gb"] < 25.0:
            findings["disk_warnings"].append({
                "host": r["name"],
                "disk_free_gb": r["disk_free_gb"],
                "disk_used_pct": r["disk_used_pct"],
            })

    if args.json:
        print(json.dumps(findings, ensure_ascii=False, indent=2))
        return 0

    print(colorize("FLEET HYGIENE AUDIT (read-only)", "bold"))
    print()

    if findings["stale_containers"]:
        print("Stale non-protected Docker containers (>24h):")
        for c in findings["stale_containers"]:
            print(f"  {c['host']:<8} {c['name']:<30} {c['status']}")
            print(f"           -> {c['suggested_cmd']}")
    else:
        print("Stale Docker containers: none")

    print()
    if mutagen_issues:
        print("Mutagen sync issues (local MacBook):")
        for m in mutagen_issues:
            print(f"  {m['name']:<28} conflicts={m['conflicts']} connected={m['connected']} status={m['status']}")
    else:
        print("Mutagen sync issues: none")

    if findings["disk_warnings"]:
        print()
        print("Low disk space (<25 GB free):")
        for d in findings["disk_warnings"]:
            print(f"  {d['host']:<8} {d['disk_free_gb']}G free ({d['disk_used_pct']}% used)")

    if state_usage:
        print()
        print("Fleet state usage (~/.local/state/fleet):")
        for s in state_usage:
            print(f"  {s['host']:<8} total={s['total_mb']:.1f}MB (logs={s['logs_mb']:.1f}MB, out={s['out_mb']:.1f}MB)")

    if work_dirs:
        print()
        print("Workspace directories (~/fleet-work):")
        for w in sorted(work_dirs, key=lambda x: (-x["size_mb"], x["host"]))[:15]:
            print(f"  {w['host']:<8} {w['size_mb']:>7.1f}MB  {w['path']}")

    big_docker = [d for d in docker_usage if d["reclaimable_gb"] >= 1.0]
    if big_docker:
        print()
        print("Docker space that can be freed (1 GB or more):")
        for d in sorted(big_docker, key=lambda x: (x["host"], -x["reclaimable_gb"])):
            print(f"  {d['host']:<8} {d['type']:<14} {d['reclaimable']:<18} of {d['size']}")
        print("  Free it on the host: `docker builder prune` (build cache), `docker image prune -a` (unused images).")

    return 0


DOCTOR_TOOLS: list[tuple[str, str]] = [
    ("node", "node -v"),
    ("yarn", "yarn -v"),
    ("pnpm", "pnpm -v"),
    ("bun", "bun --version"),
    ("python3", "python3 --version"),
    ("uv", "uv --version"),
    ("ruby", "ruby -v"),
    ("bundle", "bundle -v"),
    ("cargo", "cargo --version"),
    ("rg", "rg --version"),
    ("jq", "jq --version"),
    ("git", "git --version"),
    ("rsync", "rsync --version"),
    ("docker", "docker --version"),
    ("psql", "psql --version"),
    ("redis-cli", "redis-cli --version"),
    ("gh", "gh --version"),
    ("glab", "glab --version"),
]


def _extract_version_short(raw: str) -> str:
    m = re.search(r"v?(\d+\.\d+(?:\.\d+)?)", raw)
    return m.group(1) if m else (raw.strip().split()[0][:14].rstrip(":") if raw.strip() else "ok")


# Tools with several compatible implementations (rsync 3.x and openrsync): no drift report.
DOCTOR_NO_DRIFT = {"rsync"}


def check_local_rsync() -> dict[str, Any]:
    """Run the local rsync with the flags that `fleet sync` uses, between two temporary directories.

    A functional check, not a version check: the stock macOS openrsync passes it, and an rsync
    that lacks one of the flags fails it with the rsync error text.
    """
    info: dict[str, Any] = {"path": RSYNC_BIN, "version": "", "ok": False, "error": ""}
    try:
        ver = subprocess.run([RSYNC_BIN, "--version"], capture_output=True, text=True, timeout=5)
        lines = (ver.stdout or ver.stderr).strip().splitlines()
        info["version"] = " ".join(lines[0].split()) if lines else ""
    except Exception as exc:
        info["error"] = f"cannot run {RSYNC_BIN}: {exc}"
        return info
    try:
        with tempfile.TemporaryDirectory(prefix="fleet-rsync-") as td:
            src, dst_a, dst_b = Path(td) / "src", Path(td) / "a", Path(td) / "b"
            (src / "sub").mkdir(parents=True)
            dst_a.mkdir()
            dst_b.mkdir()
            (src / "sub" / "f.txt").write_text("x\n", encoding="utf-8")
            (src / ".env").write_text("SECRET=1\n", encoding="utf-8")
            (dst_b / "stale.txt").write_text("old\n", encoding="utf-8")
            checks = [
                # `fleet run --sync` in a git repository
                (["-az", "--stats", "--files-from=-", "--from0"], dst_a, b"sub/f.txt\x00"),
                # `fleet sync --delete` and the default secret excludes
                (["-az", "--stats", "--delete", "--exclude", ".env*"], dst_b, None),
                # `--dry-run` file list
                (["-az", "--stats", "--dry-run", "--out-format=%n"], dst_a, None),
            ]
            for flags, dst, stdin in checks:
                r = subprocess.run(
                    [RSYNC_BIN, *flags, f"{src}/", f"{dst}/"], input=stdin, capture_output=True, timeout=20
                )
                if r.returncode != 0:
                    msg = (r.stderr or r.stdout).decode("utf-8", errors="replace").strip()[:300]
                    info["error"] = f"`rsync {' '.join(flags)}` failed (exit {r.returncode}): {msg}"
                    return info
            if not (dst_a / "sub" / "f.txt").is_file():
                info["error"] = "`--files-from=- --from0` did not copy the listed file"
            elif (dst_b / ".env").exists():
                info["error"] = "`--exclude` did not skip the excluded file"
            elif (dst_b / "stale.txt").exists():
                info["error"] = "`--delete` did not remove the stale file"
            else:
                info["ok"] = True
    except Exception as exc:
        info["error"] = f"rsync self-test failed: {exc}"
    return info


def _doctor_probe_host(host: dict[str, Any], timeout: int = 8) -> dict[str, Any]:
    lines = [
        'export PATH="$HOME/.local/share/mise/shims:/opt/homebrew/bin:/usr/local/bin:$HOME/.local/bin:$HOME/.cargo/bin:$HOME/.rbenv/shims:$HOME/.bun/bin:$PATH"',
    ]
    for name, cmd in DOCTOR_TOOLS:
        bin_name = cmd.split()[0]
        lines.append(
            f'if command -v {bin_name} >/dev/null 2>&1; then '
            f'V="$({cmd} 2>&1 | head -n 1 | tr "\\n" " ")"; '
            f'printf "%s=%s\\n" "{name}" "$V"; '
            f'else printf "%s=__MISSING__\\n" "{name}"; fi'
        )
    lines.append(
        'if command -v docker >/dev/null 2>&1; then '
        'docker info >/dev/null 2>&1 && echo "docker_daemon=up" || echo "docker_daemon=down"; '
        'else echo "docker_daemon=none"; fi'
    )
    script = "\n".join(lines)
    rc, out, err, _ = remote_exec(host, script, timeout=timeout)
    if rc != 0:
        return {"name": host["name"], "reachable": False, "error": err.strip() or f"exit {rc}", "tools": {}}

    raw_map: dict[str, str] = {}
    for line in out.splitlines():
        if "=" not in line:
            continue
        k, v = line.split("=", 1)
        raw_map[k.strip()] = v.strip()

    tools_out: dict[str, dict[str, Any]] = {}
    docker_daemon = raw_map.get("docker_daemon", "none")
    for name, _ in DOCTOR_TOOLS:
        val = raw_map.get(name, "__MISSING__")
        if val == "__MISSING__" or not val:
            tools_out[name] = {"installed": False, "version": None, "raw": ""}
        else:
            ver = _extract_version_short(val)
            entry: dict[str, Any] = {"installed": True, "version": ver, "raw": val}
            if name == "docker":
                entry["daemon"] = docker_daemon
            tools_out[name] = entry
    return {"name": host["name"], "reachable": True, "error": None, "tools": tools_out, "docker_daemon": docker_daemon}


def cmd_doctor(args: argparse.Namespace, hosts: list[dict[str, Any]]) -> int:
    selected = resolve_hosts_arg(hosts, args.hosts)
    with concurrent.futures.ThreadPoolExecutor(max_workers=len(selected) or 1) as ex:
        futs = [ex.submit(_doctor_probe_host, h, args.timeout) for h in selected]
        rows = [f.result() for f in futs]
    local_rsync = check_local_rsync()

    reachable = [r for r in rows if r["reachable"]]
    tool_names = [t[0] for t in DOCTOR_TOOLS]

    missing_by_host: dict[str, list[str]] = {}
    for r in reachable:
        miss = [t for t in tool_names if not r["tools"].get(t, {}).get("installed")]
        if miss:
            missing_by_host[r["name"]] = miss

    drift: dict[str, dict[str, str]] = {}
    for t in tool_names:
        vers_mm: set[str] = set()
        per_host: dict[str, str] = {}
        for r in reachable:
            info = r["tools"].get(t, {})
            if info.get("installed") and info.get("version"):
                v = str(info["version"])
                per_host[r["name"]] = v
                mm = ".".join(v.split(".")[:2])
                vers_mm.add(mm)
        if len(vers_mm) > 1 and t not in DOCTOR_NO_DRIFT:
            drift[t] = per_host

    if args.json:
        print(json.dumps({
            "ok": True,
            "tools": tool_names,
            "hosts": rows,
            "missing": missing_by_host,
            "drift": drift,
            "client": {"rsync": local_rsync},
        }, ensure_ascii=False, indent=2))
        return 0

    print(colorize("FLEET DOCTOR (toolchain parity audit)", "bold"))
    print()
    col_w = 15
    header = f"{'TOOL':<11}" + "".join(f"{r['name']:<{col_w}}" for r in rows)
    print(header)
    print("-" * len(header))
    for t in tool_names:
        cells = [f"{t:<11}"]
        for r in rows:
            if not r["reachable"]:
                cells.append(f"{'offline':<{col_w}}")
                continue
            info = r["tools"].get(t, {})
            if not info.get("installed"):
                cells.append(f"{'-':<{col_w}}")
            else:
                ver = str(info.get("version") or "ok")
                if t == "docker":
                    dstat = info.get("daemon", "")
                    if dstat == "down":
                        ver = f"{ver} (down)"
                cells.append(f"{ver:<{col_w}}")
        print("".join(cells))

    if missing_by_host:
        print()
        print("Missing tools:")
        for hname, miss in missing_by_host.items():
            print(f"  {hname:<8} {', '.join(miss)}")

    if drift:
        print()
        print("Major/minor version drift:")
        for t, per_h in drift.items():
            summary = ", ".join(f"{h}={v}" for h, v in per_h.items())
            print(f"  {t:<11} {summary}")
    elif reachable:
        print()
        print("Major/minor version drift: none")

    print()
    rs_label = f"{local_rsync['version'] or 'unknown version'} ({local_rsync['path']})"
    if local_rsync["ok"]:
        print(f"Local rsync: {rs_label} - sync flags work")
    else:
        print(colorize(f"Local rsync: {rs_label} - FAILED", "exclusive"))
        print(f"  {local_rsync['error']}")
        print("  Install rsync 3 (`brew install rsync`) or set FLEET_RSYNC to a working rsync.")

    return 0


# ---------- Pinned toolchain (mise) ----------

TOOLCHAIN_MARKER = "# Managed by `fleet toolchain`"

TOOLCHAIN_STATUS_SCRIPT = r"""
export PATH="$HOME/.local/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"
CFG="$HOME/.config/mise/config.toml"
if command -v mise >/dev/null 2>&1; then
  echo "MISE=$(mise --version 2>/dev/null | head -n 1)"
else
  echo "MISE=__MISSING__"
fi
if [ -f "$CFG" ]; then
  echo "CFG_BEGIN"
  cat "$CFG"
  echo
  echo "CFG_END"
fi
if command -v mise >/dev/null 2>&1 && [ -f "$CFG" ]; then
  cd "$HOME" || exit 0
  echo "MISSING_BEGIN"
  if mise ls --missing 2>/dev/null; then echo "MISSING_END"; else echo "MISSING_FAILED"; fi
fi
"""

# stdin: the new config. Writes the config first, then installs mise when it is absent.
TOOLCHAIN_STAGE_SCRIPT = r"""
export PATH="$HOME/.local/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"
CFG="$HOME/.config/mise/config.toml"
if [ -f "$CFG" ] && [ "$TC_FORCE" != "1" ] && ! head -n 1 "$CFG" | grep -qF "$TC_MARKER"; then
  echo "FLEET_FOREIGN_CONFIG" >&2
  exit 3
fi
mkdir -p "$HOME/.config/mise" || exit 1
cat > "$CFG.tmp.$$" && mv -f "$CFG.tmp.$$" "$CFG" || exit 1
if ! command -v mise >/dev/null 2>&1; then
  command -v curl >/dev/null 2>&1 || { echo "curl is required to install mise" >&2; exit 4; }
  curl -fsSL https://mise.run | sh >&2 || exit 4
fi
mise --version | head -n 1
"""

# Runs as a tracked fleet job: precompiled Ruby only, so a worker needs no build toolchain.
TOOLCHAIN_INSTALL_CMD = (
    'export PATH="$HOME/.local/bin:$PATH"; cd "$HOME" && '
    "MISE_RUBY_COMPILE=false mise install --yes && mise reshim && mise ls"
)


def load_toolchain(json_mode: bool = False) -> tuple[Path, str]:
    path = get_toolchain_path()
    if not path.is_file():
        die(
            f"Toolchain file not found: {path}. Create it (see toolchain/mise.toml in the fleet repository) "
            "or set FLEET_TOOLCHAIN.",
            json_mode=json_mode,
        )
    text = path.read_text(encoding="utf-8")
    if not text.startswith(TOOLCHAIN_MARKER):
        die(f"Toolchain file {path} must start with the line: {TOOLCHAIN_MARKER}", json_mode=json_mode)
    return path, text if text.endswith("\n") else text + "\n"


def _toolchain_probe_host(host: dict[str, Any], want: str, timeout: int = 12) -> dict[str, Any]:
    row: dict[str, Any] = {
        "name": host["name"], "reachable": False, "error": None, "mise": None,
        "config": "missing", "missing": [], "in_sync": False,
    }
    rc, out, err, _ = remote_exec(host, TOOLCHAIN_STATUS_SCRIPT, timeout=timeout)
    if rc != 0:
        row["error"] = err.strip() or f"exit {rc}"
        return row
    row["reachable"] = True
    m = re.search(r"^MISE=(.*)$", out, re.M)
    mise_raw = m.group(1).strip() if m else "__MISSING__"
    row["mise"] = None if mise_raw == "__MISSING__" else (mise_raw.split()[0] if mise_raw else "unknown")
    cfg = re.search(r"^CFG_BEGIN\n(.*?)\n?CFG_END$", out, re.M | re.S)
    if cfg:
        have = cfg.group(1)
        if have.strip() == want.strip():
            row["config"] = "current"
        elif have.startswith(TOOLCHAIN_MARKER):
            row["config"] = "outdated"
        else:
            row["config"] = "foreign"
    miss = re.search(r"^MISSING_BEGIN\n(.*?)^MISSING_(END|FAILED)$", out, re.M | re.S)
    missing_known = False
    if miss:
        missing_known = miss.group(2) == "END"
        for line in miss.group(1).splitlines():
            parts = line.split()
            if len(parts) >= 2:
                row["missing"].append(f"{parts[0]}@{parts[1]}")
    row["in_sync"] = bool(row["mise"] and row["config"] == "current" and missing_known and not row["missing"])
    return row


def _toolchain_state_text(row: dict[str, Any]) -> str:
    if not row["reachable"]:
        return "offline"
    if row["in_sync"]:
        return "in sync"
    if not row["mise"]:
        return "mise is not installed"
    if row["config"] != "current":
        return f"config {row['config']}"
    if row["missing"]:
        return f"{len(row['missing'])} tool(s) not installed"
    return "unknown (could not list tools)"


def cmd_toolchain(args: argparse.Namespace, hosts: list[dict[str, Any]]) -> int:
    path, text = load_toolchain(json_mode=args.json)

    if args.action == "status":
        selected = resolve_hosts_arg(hosts, args.hosts)
        with concurrent.futures.ThreadPoolExecutor(max_workers=len(selected) or 1) as ex:
            rows = list(ex.map(lambda h: _toolchain_probe_host(h, text), selected))
        all_ok = all(r["in_sync"] for r in rows)
        if args.json:
            print(json.dumps({"ok": all_ok, "file": str(path), "hosts": rows}, ensure_ascii=False, indent=2))
        else:
            print(colorize(f"FLEET TOOLCHAIN ({path})", "bold"))
            print()
            for r in rows:
                line = f"  {r['name']:<10} {_toolchain_state_text(r)}"
                if r["mise"]:
                    line += f"  (mise {r['mise']})"
                print(line)
                for t in r["missing"]:
                    print(f"             missing: {t}")
            if not all_ok:
                print()
                print("Apply the file: fleet toolchain apply <host>")
        return 0 if all_ok else 1

    # apply
    if not args.hosts:
        die("Name the hosts: fleet toolchain apply <host> [<host> ...]", json_mode=args.json, code=2)
    selected = resolve_hosts_arg(hosts, args.hosts)
    results: list[dict[str, Any]] = []
    for host in selected:
        stage = f"TC_FORCE={'1' if args.force else '0'}\nTC_MARKER={shlex.quote(TOOLCHAIN_MARKER)}\n" + TOOLCHAIN_STAGE_SCRIPT
        rc, out, err, _ = remote_exec(host, stage, timeout=180, input_data=text.encode("utf-8"))
        if rc == 3:
            die(
                f"{host['name']} has its own ~/.config/mise/config.toml (not written by fleet). "
                "Move it away, or pass --force to replace it.",
                json_mode=args.json,
                extra={"host": host["name"]},
            )
        if rc != 0:
            die(
                f"Failed to prepare mise on {host['name']}: {err.strip()[-400:] or f'exit {rc}'}",
                json_mode=args.json,
                extra={"host": host["name"]},
            )
        if not args.json:
            print(colorize(f"[fleet] {host['name']}: config written, mise {out.strip().split()[0] if out.strip() else '?'}; installing tools...", "dim"), file=sys.stderr)
        run_cmd = [
            sys.executable, str(Path(__file__).resolve()), "run", "--host", host["name"],
            "--label", "toolchain", "--timeout", str(args.timeout), "--no-profile",
        ]
        if args.json:
            run_cmd += ["--json", "--tail", "40"]
        run_cmd += ["--", TOOLCHAIN_INSTALL_CMD]
        r = subprocess.run(run_cmd, capture_output=args.json, text=True)
        entry: dict[str, Any] = {"host": host["name"], "exit_code": r.returncode}
        if args.json:
            try:
                entry["job"] = json.loads(r.stdout)
            except Exception:
                entry["output"] = (r.stdout or r.stderr)[-800:]
        if r.returncode == 0:
            entry["status"] = _toolchain_probe_host(host, text)
        results.append(entry)
        if r.returncode != 0:
            break

    ok = all(e["exit_code"] == 0 and e.get("status", {}).get("in_sync") for e in results) and len(results) == len(selected)
    if args.json:
        print(json.dumps({"ok": ok, "file": str(path), "hosts": results}, ensure_ascii=False, indent=2))
    else:
        print()
        for e in results:
            state = _toolchain_state_text(e["status"]) if "status" in e else f"install failed (exit {e['exit_code']})"
            print(f"  {e['host']:<10} {state}")
        skipped = [h["name"] for h in selected[len(results):]]
        if skipped:
            print(f"  not started: {', '.join(skipped)}")
    return 0 if ok else 1


# ---------- Light exec, host catalog, garbage collection ----------

EXEC_SCRIPT = r'''
if [ -n "$X_CWD" ]; then
  case "$X_CWD" in "~") X_CWD="$HOME" ;; "~/"*) X_CWD="$HOME/${X_CWD#"~/"}" ;; esac
  cd "$X_CWD" || { echo "fleet: cannot cd to $X_CWD" >&2; exit 2; }
fi
if [ "${X_TIMEOUT:-0}" -le 0 ] || ! command -v python3 >/dev/null 2>&1; then
  exec sh -c "$X_CMD"
fi
# The command gets its own process group so a timeout stops its children too.
exec python3 -c '
import os, signal, subprocess, sys
limit, cmd = float(sys.argv[1]), sys.argv[2]
proc = subprocess.Popen(["/bin/sh", "-c", cmd], start_new_session=True)
try:
    rc = proc.wait(timeout=limit)
except subprocess.TimeoutExpired:
    for sig in (signal.SIGTERM, signal.SIGKILL):
        try:
            os.killpg(proc.pid, sig)
        except ProcessLookupError:
            break
        try:
            proc.wait(timeout=2)
            break
        except subprocess.TimeoutExpired:
            pass
    sys.stderr.write("fleet: exec timed out after %ss\n" % sys.argv[1])
    sys.exit(124)
sys.exit(128 - rc if rc < 0 else rc)
' "$X_TIMEOUT" "$X_CMD"
'''


def cmd_exec(args: argparse.Namespace, hosts: list[dict[str, Any]]) -> int:
    """Run a short command on a worker without a slot, lock, log, or history entry."""
    raw_cmd = args.cmd
    if raw_cmd and raw_cmd[0] == "--":
        raw_cmd = raw_cmd[1:]
    if not raw_cmd:
        die("Command is required after `--`")
    cmd_str = raw_cmd[0] if len(raw_cmd) == 1 else " ".join(shlex.quote(x) for x in raw_cmd)

    if args.host.lower() == "auto":
        winner, _, reason = pick_best_host(hosts, needs=args.need or [])
        if not winner:
            die(f"No suitable host available ({reason})")
        assert winner is not None
        host = resolve_host(hosts, winner["name"])
    else:
        host = resolve_host(hosts, args.host)
        if not host:
            die(f"Unknown host: {args.host}. Known: {', '.join(x['name'] for x in hosts)}")
    assert host is not None

    timeout = max(0, int(args.timeout))
    script = (
        f"{REMOTE_PATH_EXPORT}\n"
        f"X_CWD={shlex.quote(args.cwd or '')}\n"
        f"X_TIMEOUT={timeout}\n"
        f"X_CMD={shlex.quote(cmd_str)}\n"
    ) + EXEC_SCRIPT
    ssh_cmd = [
        SSH_BIN,
        "-o", "BatchMode=yes",
        "-o", "ConnectTimeout=5",
        "-o", "ServerAliveInterval=15",
        host["ssh"],
        f"sh -c {shlex.quote(script)}",
    ]
    try:
        p = subprocess.run(ssh_cmd, stdin=None if args.stdin else subprocess.DEVNULL)
    except KeyboardInterrupt:
        return 130
    return p.returncode


def cmd_hosts(args: argparse.Namespace, hosts: list[dict[str, Any]]) -> int:
    """Print the worker catalog from hosts.json (no network access)."""
    if args.json:
        print(json.dumps({"ok": True, "config": str(get_config_path()), "hosts": hosts}, ensure_ascii=False, indent=2))
        return 0

    def hardware(h: dict[str, Any]) -> str:
        bits = [str(h.get("cpu_model", "")).strip(), str(h.get("os", "")).strip(), str(h.get("arch", "")).strip()]
        return " ".join(b for b in bits if b)

    def protected(h: dict[str, Any]) -> str:
        items = list(h.get("protected_containers", []) or []) + list(h.get("protected_services", []) or [])
        return ", ".join(items) if items else "-"

    if args.md:
        print("| Host | Aliases | Hardware | Slots | Docker | Capabilities | Role | Do not touch |")
        print("|---|---|---|---|---|---|---|---|")
        for h in hosts:
            caps = ", ".join(h.get("capabilities", []) or []) or "-"
            aliases = ", ".join(h.get("aliases", []) or []) or "-"
            prot = protected(h)
            prot_md = ", ".join(f"`{x.strip()}`" for x in prot.split(",")) if prot != "-" else "-"
            print(
                f"| `{h['name']}` | {aliases} | {hardware(h) or '-'} | {max(1, int(h.get('max_jobs', 2)))} "
                f"| {h.get('docker') or '-'} | {caps} | {h.get('role') or '-'} | {prot_md} |"
            )
        return 0

    print(colorize(f"FLEET HOSTS  ({get_config_path()})", "bold"))
    print()
    for h in hosts:
        primary = " (primary)" if h.get("primary") else ""
        print(f"{h['name']}{primary}  ssh={h['ssh']}  slots={max(1, int(h.get('max_jobs', 2)))}  {hardware(h)}")
        if h.get("role"):
            print(f"    role:         {h['role']}")
        print(f"    capabilities: {', '.join(h.get('capabilities', []) or []) or '-'}")
        if h.get("docker"):
            print(f"    docker:       {h['docker']}")
        if h.get("aliases"):
            print(f"    aliases:      {', '.join(h['aliases'])}")
        print(f"    do not touch: {protected(h)}")
    return 0


# Lists (and with GC_APPLY=1 removes) finished-job files and one-off `--isolated` work dirs.
# Active jobs and their working directories are always skipped.
GC_SCRIPT = r'''
STATE="$HOME/.local/state/fleet"
WORK="$HOME/fleet-work"
AGE=""
if [ "$GC_DAYS" -gt 0 ]; then AGE="-mmin +$((GC_DAYS * 1440))"; fi
ACTIVE_IDS=" "
ACTIVE_CWDS=""
if [ -d "$STATE/jobs" ]; then
  for f in "$STATE/jobs"/*.json; do
    [ -f "$f" ] || continue
    JPID="$(sed -n 's/.*"pid"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p' "$f" | head -n 1)"
    if [ -n "$JPID" ] && kill -0 "$JPID" 2>/dev/null; then
      ACTIVE_IDS="$ACTIVE_IDS$(basename "$f" .json) "
      JCWD="$(sed -n 's/.*"cwd"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$f" | head -n 1)"
      case "$JCWD" in "~") JCWD="$HOME" ;; "~/"*) JCWD="$HOME/${JCWD#"~/"}" ;; esac
      ACTIVE_CWDS="$ACTIVE_CWDS
$JCWD"
    fi
  done
fi
is_active_id() { case "$ACTIVE_IDS" in *" $1 "*) return 0 ;; esac; return 1; }
is_active_dir() {
  printf '%s\n' "$ACTIVE_CWDS" | {
    while IFS= read -r c; do
      case "$c" in "$1"|"$1"/*) exit 0 ;; esac
    done
    exit 1
  }
}
gc_item() {
  KB="$(du -sk "$2" 2>/dev/null | awk '{print $1}')"
  printf '%s\t%s\t%s\n' "$1" "${KB:-0}" "$2"
  [ "$GC_APPLY" = "1" ] || return 0
  case "$2" in
    "$STATE/logs/"?*|"$STATE/results/"?*) rm -f -- "$2" ;;
    "$STATE/out/"?*) rm -rf -- "$2" ;;
    "$WORK/"?*)
      rm -rf -- "$2" 2>/dev/null || true
      if [ -e "$2" ] && command -v docker >/dev/null 2>&1; then
        # Containers may leave root-owned files that the user cannot delete.
        docker run --rm --network none -v "$WORK:/fw" alpine rm -rf -- "/fw/$(basename "$2")" >/dev/null 2>&1 || true
      fi
      ;;
  esac
  if [ -e "$2" ]; then printf 'FAILED\t0\t%s\n' "$2"; fi
}
if [ -d "$STATE/logs" ]; then
  find "$STATE/logs" -maxdepth 1 -type f $AGE 2>/dev/null | while IFS= read -r p; do
    b="$(basename "$p")"; id="${b%.log}"; id="${id%.rc}"; id="${id%.run.sh}"
    is_active_id "$id" && continue
    gc_item LOG "$p"
  done
fi
if [ -d "$STATE/results" ]; then
  find "$STATE/results" -maxdepth 1 -type f -name '*.json' $AGE 2>/dev/null | while IFS= read -r p; do
    b="$(basename "$p")"
    is_active_id "${b%.json}" && continue
    gc_item RESULT "$p"
  done
fi
if [ -d "$STATE/out" ]; then
  find "$STATE/out" -mindepth 1 -maxdepth 1 -type d $AGE 2>/dev/null | while IFS= read -r p; do
    is_active_id "$(basename "$p")" && continue
    gc_item OUT "$p"
  done
fi
if [ -d "$WORK" ]; then
  find "$WORK" -mindepth 1 -maxdepth 1 -type d \
    -name '*-[0-9][0-9][0-9][0-9][0-9][0-9]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]' $AGE 2>/dev/null | while IFS= read -r p; do
    is_active_dir "$p" && continue
    gc_item WORK "$p"
  done
fi
if [ -f "$STATE/history.jsonl" ]; then
  HL="$(wc -l < "$STATE/history.jsonl" | tr -d ' ')"
  if [ "$HL" -gt "$GC_KEEP_HIST" ]; then
    printf 'HIST\t%s\t%s\n' "$((HL - GC_KEEP_HIST))" "$STATE/history.jsonl"
    if [ "$GC_APPLY" = "1" ]; then
      tail -n "$GC_KEEP_HIST" "$STATE/history.jsonl" > "$STATE/history.jsonl.gc.$$" \
        && mv -f "$STATE/history.jsonl.gc.$$" "$STATE/history.jsonl"
    fi
  fi
fi
'''


def cmd_gc(args: argparse.Namespace, hosts: list[dict[str, Any]]) -> int:
    selected = resolve_hosts_arg(hosts, args.hosts)
    days = max(0, int(args.older_than))
    apply = bool(args.apply)
    script = f"GC_DAYS={days}\nGC_APPLY={'1' if apply else '0'}\nGC_KEEP_HIST={max(1, int(args.keep_history))}\n" + GC_SCRIPT

    def run_one(h: dict[str, Any]) -> dict[str, Any]:
        rc, out, err, _ = remote_exec(h, script, timeout=120)
        row: dict[str, Any] = {
            "host": h["name"],
            "reachable": rc == 0,
            "error": None if rc == 0 else (err.strip() or f"exit {rc}"),
            "logs": 0,
            "results": 0,
            "out_dirs": 0,
            "work_dirs": [],
            "history_lines": 0,
            "freed_mb": 0.0,
            "failed": [],
        }
        if rc != 0:
            return row
        total_kb = 0
        for line in out.splitlines():
            parts = line.split("\t", 2)
            if len(parts) != 3:
                continue
            kind, num_s, path = parts
            try:
                num = int(num_s)
            except ValueError:
                continue
            if kind == "HIST":
                row["history_lines"] = num
                continue
            if kind == "FAILED":
                row["failed"].append(f"~/fleet-work/{Path(path).name}")
                continue
            total_kb += num
            if kind == "LOG":
                row["logs"] += 1
            elif kind == "RESULT":
                row["results"] += 1
            elif kind == "OUT":
                row["out_dirs"] += 1
            elif kind == "WORK":
                row["work_dirs"].append({"path": f"~/fleet-work/{Path(path).name}", "size_mb": round(num / 1024.0, 1)})
        row["freed_mb"] = round(total_kb / 1024.0, 1)
        return row

    with concurrent.futures.ThreadPoolExecutor(max_workers=len(selected) or 1) as ex:
        rows = list(ex.map(run_one, selected))

    if args.json:
        print(json.dumps({"ok": True, "applied": apply, "older_than_days": days, "hosts": rows}, ensure_ascii=False, indent=2))
        return 0

    verb = "Removed" if apply else "Would remove"
    print(colorize(f"FLEET GC ({'applied' if apply else 'dry run'}, older than {days} day(s))", "bold"))
    print()
    for row in rows:
        if not row["reachable"]:
            print(f"{row['host']:<8} unreachable: {row['error']}")
            continue
        print(
            f"{row['host']:<8} {verb.lower()}: {row['logs']} log file(s), {row['results']} result(s), "
            f"{row['out_dirs']} artifact dir(s), {len(row['work_dirs'])} isolated work dir(s), "
            f"{row['history_lines']} history line(s) — {row['freed_mb']:.1f} MB"
        )
        for w in row["work_dirs"]:
            print(f"         {w['size_mb']:>8.1f} MB  {w['path']}")
        for f in row["failed"]:
            print(f"         not removed (permission denied, likely root-owned files): {f}")
    if not apply:
        print()
        print("Dry run: nothing was deleted. Pass --apply to delete.")
    return 0


# ---------- CLI entry point ----------

def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(
        prog="fleet",
        description="Inspect and offload heavy operations to remote SSH worker machines.",
    )
    sub = p.add_subparsers(dest="subcmd", required=True)

    # init
    ini = sub.add_parser("init", help="Create a starter ~/.config/fleet/hosts.json config")
    ini.add_argument("--force", action="store_true", help="Overwrite existing hosts.json")
    ini.add_argument("--json", action="store_true", help="Output JSON")

    # hosts
    hs = sub.add_parser("hosts", help="Print the worker catalog from hosts.json (no network)")
    hs.add_argument("--md", action="store_true", help="Output a Markdown table")
    hs.add_argument("--json", action="store_true", help="Output JSON")

    # status
    s = sub.add_parser("status", help="Show live load, RAM, Docker, Rex blocks, and fleet jobs")
    s.add_argument("hosts", nargs="*", help="Filter to specific hosts (default: all)")
    s.add_argument("--host", dest="host_opt", action="append", default=[], metavar="HOST", help="Same as a positional host (repeatable)")
    s.add_argument("--json", action="store_true", help="Output JSON (skips the Rex check unless --rex)")
    s.add_argument("--compact", action="store_true", help="With --json: output concise single-line JSON for agents")
    s.add_argument("--stream", action="store_true", help="With --json: emit a line per completed host, then a done line")
    s.add_argument("--defer-offline", nargs=2, action="append", default=[], metavar=("NAME", "SSH"),
                   help="With --stream: keep this exact offline worker in the list without probing it")
    s.add_argument("--swiftbar", action="store_true", help="Output SwiftBar menu bar format")
    s.add_argument("--rex", action="store_true", help="With --json: also list Rex blocks (slower)")
    s.add_argument("--no-rex", action="store_true", help="Skip Rex block check (faster)")
    s.add_argument("--history", type=int, default=0, help="With --json: include last N completed jobs per host")
    s.add_argument("--timeout", type=int, default=6, help="Per-host probe timeout in seconds")

    # top / watch
    t = sub.add_parser("top", aliases=["watch"], help="Live refreshing terminal dashboard")
    t.add_argument("hosts", nargs="*", help="Filter to specific hosts")
    t.add_argument("-i", "--interval", type=float, default=3.0, help="Refresh interval in seconds")
    t.add_argument("--no-rex", action="store_true", help="Skip Rex block check")
    t.add_argument("--timeout", type=int, default=6, help="Per-host probe timeout")

    # pick
    pk = sub.add_parser("pick", help="Select the best available host for a task")
    pk.add_argument("--need", action="append", help="Required capability (docker, vpn, k8s, linux, macos, playwright, pg, heavy-ram)")
    pk.add_argument("--min-ram-gb", type=float, default=0.0, help="Minimum available RAM in GB")
    pk.add_argument("--fast-single", action="store_true", help="Prefer hosts with fast-single-core capability")
    pk.add_argument("--exclusive", action="store_true", help="Only consider workers with no active or starting jobs")
    pk.add_argument("--json", action="store_true", help="Output JSON")

    # run
    rn = sub.add_parser("run", help="Run a tracked command on a remote host")
    rn.add_argument("--host", default="auto", help="Target host name from hosts.json, or auto (default)")
    rn.add_argument("--label", "--tag", dest="label", default="", help="Short descriptive job label (default: derived from command)")
    rn.add_argument("--cwd", default="", help="Remote working directory (relative paths resolve inside the --sync dir)")
    rn.add_argument("--sync", nargs="?", const=".", default=None, metavar="DIR", help="Copy DIR (default: .) to the chosen host first and run inside it")
    rn.add_argument("--ref", default="", help="With --sync: copy a clean snapshot of a git commit or branch (implies --isolated)")
    rn.add_argument("--isolated", action="store_true", help="With --sync: use a unique one-off remote directory (removed after a successful job)")
    rn.add_argument("--keep", action="store_true", help="With --isolated/--ref: keep the one-off directory after a successful job")
    rn.add_argument("--timeout", type=int, default=None, metavar="SEC", help="Stop the job after SEC seconds and exit 124 (0 = no limit; default: profile `timeout`)")
    rn.add_argument("--allow-mac-paths", action="store_true", help="Run a command that references /Users/... on a Linux host unchanged")
    rn.add_argument("--pull", nargs="?", const="", default=None, metavar="DEST", help="Foreground only: download $FLEET_OUT artifacts when the job ends (default dest: ./fleet-out)")
    rn.add_argument("--tail", type=int, default=None, metavar="N", help="Foreground only: do not stream; print only the last N log lines at the end")
    rn.add_argument("--cache", action="store_true", help="Point bundler/npm/yarn/uv/pip/cargo caches at ~/fleet-cache on the worker")
    rn.add_argument("--exclusive", action="store_true", help="Acquire host-wide exclusive lock (benchmarks / shared DB)")
    rn.add_argument("--wait-lock", nargs="?", const=600, type=int, default=0, help="Wait up to N seconds if host is busy or locked (default 600 when flag passed)")
    rn.add_argument("--bg", action="store_true", help="Run detached (Rex session 'fleet' when configured) and return immediately")
    rn.add_argument("--no-rex", action="store_true", help="With --bg, use detached nohup instead of Rex")
    rn.add_argument("--need", action="append", help="With --host auto: required capability")
    rn.add_argument("--min-ram-gb", type=float, default=0.0, help="With --host auto: minimum available RAM in GB")
    rn.add_argument("--fast-single", action="store_true", help="With --host auto: prefer fast-single-core hosts")
    rn.add_argument("--project", default="", help="Project name metadata (default: git repository name)")
    rn.add_argument("--branch", default="", help="Git branch metadata (default: auto-detect)")
    rn.add_argument("--caller", default="", help="Caller metadata: claude|codex|agy|user (default: auto-detect)")
    rn.add_argument("--no-profile", action="store_true", help="Ignore .fleet.json in the project")
    rn.add_argument("--no-setup", action="store_true", help="With --sync: skip the profile `setup` command")
    rn.add_argument("--force", action="store_true", help="Bypass exclusive lock / busy checks")
    rn.add_argument("--dry-run", action="store_true", help="Show the chosen host, the files to copy, and the command; copy and start nothing")
    rn.add_argument("--quiet", action="store_true", help="Suppress fleet notes on stderr")
    rn.add_argument("--json", action="store_true", help="Output JSON (foreground: one result object after the job ends)")
    rn.add_argument("cmd", nargs=argparse.REMAINDER, help="Command to execute (put after --)")

    # exec
    ex = sub.add_parser("exec", help="Run a short command on a host without a slot, log, or history entry")
    ex.add_argument("--host", default="auto", help="Target host name from hosts.json, or auto (default)")
    ex.add_argument("--cwd", default="", help="Remote working directory")
    ex.add_argument("--timeout", type=int, default=60, help="Kill the command after N seconds (0 = no limit)")
    ex.add_argument("--need", action="append", help="With --host auto: required capability")
    ex.add_argument("--stdin", action="store_true", help="Forward local stdin to the command")
    ex.add_argument("cmd", nargs=argparse.REMAINDER, help="Command to execute (put after --)")

    # jobs
    jb = sub.add_parser("jobs", help="List active and recent fleet jobs")
    jb.add_argument("hosts", nargs="*", help="Filter to specific hosts")
    jb.add_argument("--host", dest="host_opt", action="append", default=[], metavar="HOST", help="Same as a positional host (repeatable)")
    jb.add_argument("--history", "--limit", dest="history", type=int, default=0, help="Also show last N completed jobs per host")
    jb.add_argument("--mine", action="store_true", help="Only jobs started by the current agent session")
    jb.add_argument("--id-only", action="store_true", help="Print only active job IDs (one per line)")
    jb.add_argument("--json", action="store_true", help="Output JSON")

    # logs
    lg = sub.add_parser("logs", help="Read or follow a job's log output")
    lg.add_argument("ref", nargs="*", metavar="[host] job_id", help="Job ID, optionally preceded by the host name")
    lg.add_argument("--last", action="store_true", help="Use the most recent job started from this session")
    lg.add_argument("-n", "--lines", "--tail", dest="lines", type=int, default=80, help="Lines to show")
    lg.add_argument("-f", "--follow", action="store_true", help="Follow the log until the job finishes")
    lg.add_argument("--grep", default="", metavar="REGEX", help="Only lines matching this extended regex")

    # wait
    wt = sub.add_parser("wait", help="Wait for a fleet job to finish")
    wt.add_argument("ref", nargs="*", metavar="[host] job_id", help="Job ID, optionally preceded by the host name")
    wt.add_argument("--last", action="store_true", help="Use the most recent job started from this session")
    wt.add_argument("--timeout", type=int, default=600, help="Timeout in seconds (0 = infinite)")
    wt.add_argument("--tail", type=int, default=20, help="Log lines to include in the result")
    wt.add_argument("--interval", type=float, default=0.0, help=argparse.SUPPRESS)
    wt.add_argument("--verbose", action="store_true", help="With --json: include the artifact list with SHA-256")
    wt.add_argument("--json", action="store_true", help="Output JSON")

    # kill
    kl = sub.add_parser("kill", help="Stop an active fleet job")
    kl.add_argument("ref", nargs="*", metavar="[host] job_id", help="Job ID, optionally preceded by the host name")
    kl.add_argument("--last", action="store_true", help="Stop this session's most recent job (requires a session ID)")
    kl.add_argument("--json", action="store_true", help="Output JSON")

    # pull
    pl = sub.add_parser("pull", help="Download verified $FLEET_OUT artifacts for a job")
    pl.add_argument("ref", nargs="*", metavar="[host] job_id [dest]", help="Job ID, optionally preceded by the host name and followed by a local base dir (default: ./fleet-out)")
    pl.add_argument("--last", action="store_true", help="Use the most recent job started from this session")
    pl.add_argument("--to", "--out", "--dest", dest="dest", default="", metavar="DEST", help="Local base dir (same as the positional dest)")
    pl.add_argument("--max-mb", type=int, default=500, help="Maximum total artifact size in MB (0 = unlimited)")
    pl.add_argument("--overwrite", action="store_true", help="Overwrite existing destination directory if contents differ")
    pl.add_argument("--json", action="store_true", help="Output JSON")

    # sync
    sy = sub.add_parser("sync", help="Rsync a local directory to a worker host")
    sy.add_argument("local_dir", help="Local directory path")
    sy.add_argument("target", help="Target host or host:remote_dir (default dir: ~/fleet-work/<name>)")
    sy.add_argument("--isolated", action="store_true", help="Sync into a unique remote directory (<dir>-HHMMSS-hex)")
    sy.add_argument("--git", action="store_true", help="Sync only git-tracked + untracked non-ignored files")
    sy.add_argument("--ref", default="", help="Sync a clean snapshot of a git commit or branch via git archive")
    sy.add_argument("--delete", action="store_true", help="Delete extra files on target")
    sy.add_argument("--force", action="store_true", help="Override --delete exclusive-lock guard")
    sy.add_argument("--include-env", action="store_true", help="Include .env and .env.* only. Other .env* files remain excluded")
    sy.add_argument("--no-default-excludes", action="store_true", help="Disable default exclude list")
    sy.add_argument("--exclude", action="append", help="Additional rsync exclude pattern")
    sy.add_argument("--init-cache", action="store_true", help="Also create ~/fleet-cache/{bundle,npm,uv}")
    sy.add_argument("--dry-run", action="store_true", help="Show what would be synced without changing files")
    sy.add_argument("--json", action="store_true", help="Output JSON")

    # clean
    container = sub.add_parser("container", help="Stop temporary containers or remove confirmed stale ones")
    container.add_argument("action", choices=("stop", "remove"))
    container.add_argument("host", help="SSH alias of exactly one configured worker")
    container.add_argument("ids", nargs="+", help="Full container IDs from status --json")
    container.add_argument("--confirm", action="store_true")
    container.add_argument("--json", action="store_true")

    cl = sub.add_parser("clean", help="Audit stale Docker containers, mutagen conflicts, disk, and workspace usage")
    cl.add_argument("hosts", nargs="*", help="Filter to specific hosts")
    cl.add_argument("--timeout", type=int, default=6, help="Per-host probe timeout")
    cl.add_argument("--mutagen-only", action="store_true", help="With --json: check local Mutagen sessions only, no SSH")
    cl.add_argument("--json", action="store_true", help="Output JSON")

    # gc
    gc = sub.add_parser("gc", help="Remove old job logs, results, artifacts, and one-off isolated work dirs (dry run by default)")
    gc.add_argument("hosts", nargs="*", help="Filter to specific hosts")
    gc.add_argument("--older-than", type=int, default=7, metavar="DAYS", help="Only items older than DAYS (default 7)")
    gc.add_argument("--keep-history", type=int, default=500, metavar="LINES", help="History lines to keep per host (default 500)")
    gc.add_argument("--apply", action="store_true", help="Actually delete (without it, only report)")
    gc.add_argument("--json", action="store_true", help="Output JSON")

    # doctor
    dr = sub.add_parser("doctor", help="Audit installed toolchains and version parity across hosts")
    dr.add_argument("hosts", nargs="*", help="Filter to specific hosts (default: all)")
    dr.add_argument("--timeout", type=int, default=8, help="Per-host probe timeout")
    dr.add_argument("--json", action="store_true", help="Output JSON")

    # toolchain
    tc = sub.add_parser("toolchain", help="Pin tool versions on workers from one mise config file")
    tc.add_argument("action", choices=["status", "apply"], help="status: compare workers with the file (read-only); apply: copy the file and install the tools")
    tc.add_argument("hosts", nargs="*", help="Hosts (status: default all; apply: required)")
    tc.add_argument("--force", action="store_true", help="apply: replace a mise config that fleet did not write")
    tc.add_argument("--timeout", type=int, default=3600, help="apply: stop the install job after SEC seconds")
    tc.add_argument("--json", action="store_true", help="Output JSON")

    p.set_defaults(_subparsers=sub.choices)
    return p


def unknown_args_message(subparser: argparse.ArgumentParser, extra: list[str]) -> str:
    """Explain unknown arguments with the closest known flags and the subcommand usage line."""
    known = sorted({o for a in subparser._actions for o in a.option_strings if o.startswith("--")})
    lines = [f"unknown argument(s) for `{subparser.prog}`: {' '.join(extra)}"]
    for tok in extra:
        if not tok.startswith("-"):
            continue
        flag = tok.split("=", 1)[0]
        close = difflib.get_close_matches(flag, known, n=2, cutoff=0.6)
        if close:
            lines.append(f"  {flag}: did you mean {' or '.join(close)}?")
    lines.append(subparser.format_usage().strip())
    return "\n".join(lines)


def main() -> int:
    parser = build_parser()
    args, extra = parser.parse_known_args()
    if extra:
        subparser = args._subparsers.get(args.subcmd, parser)
        die(unknown_args_message(subparser, extra), json_mode=bool(getattr(args, "json", False)), code=2)
    if getattr(args, "host_opt", None):
        args.hosts = list(args.hosts or []) + list(args.host_opt)

    # In a Next checkout this file is the internal driver for contract tests.
    # Never silently discover a real catalog, state directory or SSH executable.
    if __name__ == "__main__" and Path(__file__).with_name("fleet-next").is_file():
        required = ["FLEET_CONFIG"]
        if args.subcmd not in ("init", "hosts"):
            required.extend(["FLEET_STATE_DIR", "FLEET_SSH"])
        if not all(os.environ.get(key, "").strip() for key in required):
            die("Fleet Next: use ./cli/fleet-next for offline work", json_mode=getattr(args, "json", False), code=2)

    if args.subcmd == "init":
        return cmd_init(args)
    if args.subcmd == "clean" and args.mutagen_only:
        # The local-only audit also works before the first worker is configured.
        return cmd_clean(args, [])

    hosts = load_hosts(json_mode=bool(getattr(args, "json", False)))

    dispatch = {
        "hosts": cmd_hosts,
        "status": cmd_status,
        "top": cmd_top,
        "watch": cmd_top,
        "pick": cmd_pick,
        "run": cmd_run,
        "exec": cmd_exec,
        "jobs": cmd_jobs,
        "logs": cmd_logs,
        "wait": cmd_wait,
        "kill": cmd_kill,
        "pull": cmd_pull,
        "sync": cmd_sync,
        "container": cmd_container,
        "clean": cmd_clean,
        "gc": cmd_gc,
        "doctor": cmd_doctor,
        "toolchain": cmd_toolchain,
    }
    return dispatch[args.subcmd](args, hosts)


def _entry() -> int:
    try:
        rc = main()
        sys.stdout.flush()
    except BrokenPipeError:
        rc = 141
    if rc == 141:
        # The reader of our stdout is gone (`fleet ... | head`): keep the interpreter from
        # printing a traceback when it flushes stdout at exit.
        try:
            os.dup2(os.open(os.devnull, os.O_WRONLY), sys.stdout.fileno())
        except (OSError, ValueError):
            pass
    return rc


if __name__ == "__main__":
    sys.exit(_entry())
