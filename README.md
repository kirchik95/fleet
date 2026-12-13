# Fleet

> The Rust `fleet` command and Fleet Next Live share one worker catalog and job index. Read the [migration guide](MIGRATION.md) before upgrading. Run `./Packaging/build-app.sh --preview` to build the [simulator](RUST-CLI.md).

**Offload heavy builds, test suites, benchmarks, and Docker workloads from your laptop to your remote SSH machines — with zero background daemons.**

[Русская версия (README.ru.md)](README.ru.md)

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/main-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/main-light.png">
    <img alt="Fleet Next Live.app — native macOS GPUI monitor" src="docs/screenshots/main-dark.png" width="100%">
  </picture>
</p>

Fleet combines three lightweight pieces in one repository:

1. **`fleet`** — the Rust CLI in `crates/cli/` selects workers, syncs code, launches tracked jobs, checks tool versions and verifies downloaded artifacts with SHA-256.
2. **`skill/SKILL.md`** gives coding agents instructions for offloading work with `fleet run --sync -- <command>`.
3. **`Fleet Next Live.app`** — native macOS Menu Bar + desktop monitor built in Rust + [GPUI (`gpui-kit`)](https://crates.io/crates/gpui-kit) with light/dark themes, live logs, task launcher, and two-step hygiene cleanup.

## Architecture

```text
Laptop (IDE, git, coding agents, Fleet Next Live.app)
  │
  ├─ fleet run --sync -- <cmd>            one call: pick ▶ sync ▶ run ▶ result
  │     ├──▶ pick: one SSH probe per worker (ControlMaster socket, ~25–35 ms)
  │     ├──▶ sync: rsync over SSH (no .git, no secrets, prunes deleted files)
  │     └──▶ run:  the job starts detached on the worker; the client only
  │                watches it and re-attaches if the connection drops
  │
  ├─ fleet run --bg  ▶  fleet wait --last
  │     ├──▶ Rex remote session `fleet` (live observable tab, survives sleep)
  │     └──▶ fallback: detached process (when Rex is not configured)
  │
  └─ fleet status / jobs / logs / kill / pull / exec / clean / gc / doctor
        └──▶ plain SSH; job state lives in ~/.local/state/fleet on the worker
```

## Features

- **Zero daemons on workers:** plain SSH + POSIX `/bin/sh` wrappers + JSON files in `~/.local/state/fleet/`.
- **One-call offload (`fleet run --sync`):** picks a worker, copies the working tree, runs the command inside the copy, and returns its exit code. `--tail N` and `--json` keep the output short for agents; `--pull` downloads the artifacts.
- **Smart auto-routing (default):** picks the best idle worker based on slots, CPU, available RAM, disk space, and capabilities (`--need docker`, `--need heavy-ram`, `--fast-single`). It prefers a worker that already holds a copy of the project and moves to the next worker if the first one fills up.
- **Jobs survive the client:** a foreground job runs detached on the worker. `Ctrl-C` stops it; a tool timeout or a dropped connection does not — `fleet wait --last` picks it up again.
- **Project profile (`.fleet.json`):** per-repository defaults for capabilities, environment, cache, setup command, job timeout, and sync excludes.
- **Atomic concurrency control:** worker-side admission lock (`admit.lock`), slot limits (`max_jobs`), `--exclusive` host locks for benchmarks/shared DBs, and `--wait-lock SEC`.
- **Clean termination (`fleet kill`):** kills the entire job process group (no orphan grandchildren), removes containers tagged `label=fleet.job=$FLEET_JOB_ID`, and releases locks.
- **Code sync (`fleet run --sync`, `fleet sync`):** tracked + untracked non-ignored files by default, `--isolated` (unique directory per run, removed after a successful job), `--ref <sha|branch>` (`git archive`), secret excludes (`.env*`, `*.pem`, `*.key`, `*.p12`), and broad-path `--delete` protection.
- **Verified artifacts (`$FLEET_OUT` + `fleet pull`):** every job gets a private `$FLEET_OUT` directory and atomic `results/<job_id>.json` with SHA-256 hashes; `fleet pull` verifies hashes, skips symlinks, and never clobbers modified local files without `--overwrite`.
- **Results tied to the code.** After `--sync`, the job manifest records `commit` and `dirty`. On failure, check the `stage` field in the JSON output. The job reports `run` or `setup`. Fleet reports `validate`, `select`, `sync`, `launch`, `wait` or `pull`.
- **Toolchain parity (`fleet doctor`) & hygiene (`fleet clean`, `fleet gc`):** read-only audits for tool versions, the local `rsync` (a functional test of the sync flags), stale containers (>24h), Mutagen conflicts, and `~/fleet-work` disk usage. `fleet gc` removes old logs, results, artifacts, and one-off work dirs (dry run unless `--apply`).
- **Native macOS UI (`Fleet Next Live.app`):** Menu Bar icon with live hover summary (`PC:ok M1:1j M2:ok`), streamed log viewer, a notification when a long job ends, adaptive idle polling, EN/RU localization, and two-step stale container cleanup.

## Quick Start

### 1. Install the CLI (and optionally the agent skill & macOS app)

Use a stable Rust toolchain from the project root. Workers need Python 3 and rsync.

```bash
# CLI + starter ~/.config/fleet/hosts.json
./install.sh

# Quit Fleet Next Live before installing the skill and the app on macOS
./install.sh --skill --app
```

`--skill` installs `remote-hosts` in `~/.agents/skills/`, where Codex reads it. It links the shared skill into existing Claude Code, Cursor, Gemini, Grok, Zcode and OMP profiles. Existing agent overrides stay in place.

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
# Pick a free worker, copy the working tree, run the tests, stream the output
fleet run --sync -- cargo test --workspace

# Same, but print only the last 40 lines and the result (short output for agents)
fleet run --sync --tail 40 -- cargo test --workspace

# A clean snapshot of a commit in a one-off directory
fleet run --sync --ref HEAD -- cargo test --workspace

# Stop a command that may hang after 15 minutes (exit code 124)
fleet run --sync --timeout 900 -- cargo test --workspace

# Show the plan only: chosen worker, files to copy, commit, final command
fleet run --sync --dry-run -- cargo test --workspace

# Run a background benchmark with an exclusive lock and save an artifact
fleet run --sync --need heavy-ram --exclusive --wait-lock 300 --bg --json \
  -- 'pytest --json-report --json-report-file="$FLEET_OUT/report.json"'

# Wait for the latest job of this session and pull its verified artifacts
fleet wait --last --json
fleet pull --last                      # into ./fleet-out/<host>/<job_id>/

# Look around without taking a slot
fleet status --json --compact          # 1-line JSON for agents
fleet exec --host linux-box -- 'df -h ~ | tail -1'
fleet hosts                            # worker catalog from hosts.json
fleet gc                               # what old job data could be removed (dry run)
```

### Pinned tool versions (`fleet toolchain`)

Keep one [mise](https://mise.jdx.dev) config for all workers. The file is `~/.config/fleet/mise.toml` (or `$FLEET_TOOLCHAIN`); [toolchain/mise.toml](toolchain/mise.toml) is an example.

```bash
fleet toolchain status          # compare the workers with the file (read-only)
fleet toolchain apply mac-worker # install tools using mise already present on the worker
```

`apply` writes `~/.config/mise/config.toml` on the worker and runs `mise install` as a tracked job. It keeps a mise config that it did not write (`--force` replaces it). Every job gets `~/.local/share/mise/shims` first in `PATH`, so jobs use the pinned versions. Tools from the OS package manager (Docker, PostgreSQL, git) stay as they are; `fleet doctor` reports them.

### Project profile (`.fleet.json`)

Put the defaults of a project next to its code. `fleet run` reads the file from the repository root; command-line flags win.

```json
{
  "need": ["docker"],
  "cache": true,
  "env": {"RAILS_ENV": "test"},
  "setup": "bundle install --quiet",
  "sync": {"exclude": ["tmp/", "log/"]}
}
```

`setup` runs before the command on every `--sync` run. `"timeout": 900` stops a job after 900 seconds. `cache` points Bundler, npm, Yarn, uv, pip, and Cargo caches at `~/fleet-cache` on the worker.

## macOS App (`Fleet Next Live.app`)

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
# Build the CLI alongside the debug app
cargo build --locked --bin fleet
cargo run -p fleet-app

# Menu bar only (no initial main window)
cargo run -p fleet-app -- --silent

# Build and open the live app
./Packaging/build-app.sh
open "dist/compat/Fleet Next Live.app"

# Package a binary that was built elsewhere (for example on a worker)
FLEET_APP_BINARY=/path/to/FleetLive FLEET_NATIVE_BINARY=/path/to/fleet ./Packaging/build-app.sh
```

### Notifications

Fleet shows an in-app result when a job finishes after at least 20 seconds.
macOS notifications are off by default. Open **Settings** (`⌘,`) → **Notifications** and enable **Show macOS notifications**.
macOS asks for permission the first time you enable this option. If you previously denied permission, allow Fleet Next Live in **System Settings → Notifications**, then check the switch in Fleet.
Turning off the switch keeps the in-app result visible.

### Keyboard Shortcuts

- `⌘R` — refresh status, history, and hygiene audit
- `⌘P` — pause / resume adaptive polling
- `⌘N` — open `Run Task` sheet
- `⌘K` — open `Clean & Hygiene` sheet
- `⌘,` — open machine and notification settings
- `⌘T` — cycle theme (`Auto` / `Light` / `Dark`)
- `⌘L` — switch language (`EN` / `RU`)
- `⌘0` — open main window
- `Esc` — close active modal

## Repository Layout

```text
.
├── cli/
│   ├── fleet                  # Rust CLI launcher
│   ├── reference.py           # Python reference for compatibility tests
│   └── tests/test_fleet.py    # Offline unit + integration tests (fake SSH)
├── skill/
│   └── SKILL.md               # Generic AI coding agent skill
├── crates/
│   ├── cli/                   # Rust worker CLI and simulator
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
