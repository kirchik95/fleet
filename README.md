# Fleet

**Offload heavy builds, test suites, benchmarks, and Docker workloads from your laptop to your remote SSH machines — with zero background daemons.**

[Русская версия (README.ru.md)](README.ru.md)

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/main-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/main-light.png">
    <img alt="Fleet.app — native macOS GPUI monitor" src="docs/screenshots/main-dark.png" width="100%">
  </picture>
</p>

Fleet combines three lightweight pieces in one repository:

1. **`cli/fleet`** — single-file Python 3 CLI (stdlib only) for probing worker load, auto-picking a free machine, running tracked jobs with atomic locking, syncing isolated code snapshots, pulling SHA-256 verified artifacts, auditing Docker/Mutagen hygiene, and checking toolchain parity.
2. **`skill/SKILL.md`** — ready-to-use agent skill for Claude Code, Codex, Cursor, and Antigravity so coding agents automatically offload heavy commands via `fleet run --host auto`.
3. **`Fleet.app`** — native macOS Menu Bar + desktop monitor built in Rust + [GPUI (`gpui-kit`)](https://crates.io/crates/gpui-kit) with light/dark themes, live logs, task launcher, and two-step hygiene cleanup.

## Architecture

```text
Laptop (IDE, git, coding agents, Fleet.app)
  │
  ├─ fleet status / pick / wait / logs / kill / clean / doctor
  │     └──▶ SSH (reuses ControlMaster socket, ~25–35 ms)
  │
  ├─ fleet sync (--isolated --git | --ref) & fleet pull ($FLEET_OUT)
  │     └──▶ rsync over SSH (excludes .git & secrets, verifies SHA-256)
  │
  └─ fleet run --bg
        ├──▶ Rex remote session `fleet` (live observable tab, survives sleep)
        └──▶ fallback: detached SSH `nohup` (when Rex is not configured)
```

## Features

- **Zero daemons on workers:** plain SSH + POSIX `/bin/sh` wrappers + JSON files in `~/.local/state/fleet/`.
- **Smart auto-routing (`--host auto`):** picks the best idle worker based on slots, CPU, available RAM, disk space, and capabilities (`--need docker`, `--need heavy-ram`, `--fast-single`).
- **Atomic concurrency control:** worker-side admission lock (`admit.lock`), slot limits (`max_jobs`), `--exclusive` host locks for benchmarks/shared DBs, and `--wait-lock SEC`.
- **Clean termination (`fleet kill`):** kills the entire job process group (no orphan grandchildren), removes containers tagged `label=fleet.job=$FLEET_JOB_ID`, and releases locks.
- **Isolated code sync (`fleet sync`):** `--isolated` (unique directory per run), `--git` (tracked + untracked non-ignored files), `--ref <sha|branch>` (`git archive`), secret excludes (`.env*`, `*.pem`, `*.key`, `*.p12`), and broad-path `--delete` protection.
- **Verified artifacts (`$FLEET_OUT` + `fleet pull`):** every job gets a private `$FLEET_OUT` directory and atomic `results/<job_id>.json` with SHA-256 hashes; `fleet pull` verifies hashes, skips symlinks, and never clobbers modified local files without `--overwrite`.
- **Toolchain parity (`fleet doctor`) & hygiene (`fleet clean`):** read-only audits for tool versions, stale containers (>24h), Mutagen conflicts, and `~/fleet-work` disk usage.
- **Native macOS UI (`Fleet.app`):** live Menu Bar summary (`PC:ok M1:1j M2:ok`), pinned log viewer, adaptive idle polling, EN/RU localization, and two-step stale container cleanup.

## Quick Start

### 1. Install the CLI (and optionally the agent skill & macOS app)

```bash
git clone https://github.com/kirchik95/fleet.git
cd fleet

# CLI + starter ~/.config/fleet/hosts.json
./install.sh

# Or also install the agent skill and build dist/Fleet.app on macOS:
./install.sh --skill --app
```

### 2. Configure your workers

Edit `~/.config/fleet/hosts.json` (created from [hosts.example.json](hosts.example.json)) to match your `~/.ssh/config` host aliases:

```json
[
  {
    "name": "linux-box",
    "short_name": "LNX",
    "primary": true,
    "ssh": "linux-box",
    "rex": "",
    "os": "linux",
    "arch": "x86_64",
    "docker": "native",
    "capabilities": ["linux", "x86_64", "docker", "heavy-ram"],
    "protected_containers": ["dev-postgres", "dev-redis"],
    "max_jobs": 4,
    "overflow_priority": 10
  }
]
```

### 3. Enable fast SSH multiplexing for workers (recommended)

Create `~/.ssh/cm` (`chmod 700`) and add a scoped block to `~/.ssh/config` for your worker aliases only (not `Host *`):

```sshconfig
Host linux-box mac-worker
  ControlMaster auto
  ControlPath ~/.ssh/cm/%C
  ControlPersist 300
  ServerAliveInterval 15
  ServerAliveCountMax 2
```

This drops round-trip probe latency from ~600 ms to ~30 ms and speeds up `rsync` as well.

### 4. Verify your fleet

```bash
fleet status
fleet doctor
fleet clean
```

## Common CLI Usage

<p align="center">
  <img alt="Fleet CLI — status, isolated sync, background run, wait, and SHA-256 artifact pull" src="docs/screenshots/cli-terminal.png" width="100%">
</p>

```bash
# Compact 1-line JSON status (ideal for AI agents)
fleet status --no-rex --json --compact

# Pick a worker, sync an isolated git snapshot, and run tests
HOST="$(fleet pick --json | jq -r .host)"
DIR="$(fleet sync . "$HOST" --isolated --git --json | jq -r .remote)"
fleet run --host "$HOST" --cwd "$DIR" -- cargo test --workspace

# Run a background benchmark with an exclusive lock and save an artifact
fleet run --host auto --need heavy-ram --exclusive --wait-lock 300 --bg --json \
  -- 'pytest --json-report --json-report-file="$FLEET_OUT/report.json"'

# Wait for completion and pull verified artifacts into ./fleet-out/<host>/<job_id>/
fleet wait linux-box <job_id> --json
fleet pull linux-box <job_id>
```

## macOS App (`Fleet.app`)

Requires macOS 14+ and a stable Rust toolchain.

### Screenshots

<table>
  <tr>
    <td width="50%" align="center">
      <img alt="Main Window — Dark theme" src="docs/screenshots/main-dark.png" width="100%"><br>
      <sub><b>Main Window (Dark)</b> — host metrics, active job, Docker &amp; history</sub>
    </td>
    <td width="50%" align="center">
      <img alt="Main Window — Light theme" src="docs/screenshots/main-light.png" width="100%"><br>
      <sub><b>Main Window (Light)</b> — pinned live log viewer &amp; exclusive lock status</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img alt="Run Task sheet" src="docs/screenshots/run-task.png" width="100%"><br>
      <sub><b>Run Task (<code>⌘N</code>)</b> — auto-routing, Rex background tab, exclusive lock &amp; sync</sub>
    </td>
    <td width="50%" align="center">
      <img alt="Clean and Hygiene sheet" src="docs/screenshots/clean-hygiene.png" width="100%"><br>
      <sub><b>Clean &amp; Hygiene (<code>⌘K</code>)</b> — stale Docker (&gt;24h), Mutagen conflicts &amp; disk usage</sub>
    </td>
  </tr>
</table>

<p align="center">
  <img alt="Menu Bar Popover" src="docs/screenshots/menu-bar-popover.png" width="360"><br>
  <sub><b>Menu Bar Popover</b> — live fleet summary (<code>LNX:EXCL M3:ok M1:ok M2:1j</code>), active jobs &amp; quick actions</sub>
</p>

```bash
# Debug run
cargo run -p fleet-app

# Menu bar only (no initial main window)
cargo run -p fleet-app -- --silent

# Build release bundle dist/Fleet.app
./Packaging/build-app.sh
open dist/Fleet.app
```

### Keyboard Shortcuts

- `⌘R` — refresh status, history, and hygiene audit
- `⌘P` — pause / resume adaptive polling
- `⌘N` — open `Run Task` sheet
- `⌘K` — open `Clean & Hygiene` sheet
- `⌘T` — cycle theme (`Auto` / `Light` / `Dark`)
- `⌘L` — switch language (`EN` / `RU`)
- `⌘0` — open main window
- `Esc` — close active modal

## Repository Layout

```text
.
├── cli/
│   ├── fleet                  # Self-contained Python 3 CLI (stdlib only)
│   └── tests/test_fleet.py    # Offline unit tests
├── skill/
│   └── SKILL.md               # Generic AI coding agent skill
├── crates/
│   ├── core/                  # JSON models, scoring, async CLI client
│   ├── macos/                 # NSStatusItem menu bar, defaults, workspace helpers
│   └── app/                   # GPUI desktop UI & menu bar popover
├── Packaging/                 # Info.plist, AppIcon.icns, build-app.sh
├── docs/screenshots/          # Showcase screenshots for README
├── hosts.example.json         # Starter worker pool template
└── install.sh                 # Local installer script
```

## License

[MIT](LICENSE)
