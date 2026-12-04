---
name: remote-hosts
description: "Offload heavy operations (tests, builds, benchmarks, Docker Compose, Playwright, linters, kubectl) to remote SSH worker machines via `fleet`. Use for checking worker load, RAM, or disk, picking a free host, syncing code (`fleet sync`), pulling verified artifacts (`fleet pull`), auditing hygiene (`fleet clean`), and checking toolchain parity (`fleet doctor`)."
---

# Remote Worker Pool (`fleet`)

Offload heavy operations — tests, builds (`cargo`, `dotnet`, `yarn build`, `rspec`, `pytest`), benchmarks, Docker stacks, and Playwright — to your remote SSH workers configured in `~/.config/fleet/hosts.json`. Keep code editing, `git`, and coding agents on your laptop.

**Transport & sandbox:** `fleet` runs over `ssh` (fast with `ControlMaster`), `rsync`, and optionally `rex` for live background tabs (`--bg`). If your agent sandbox blocks SSH or network sockets, request unsandboxed execution or escalation for `fleet` commands.

## 1. Host Selection

1. Default to `--host auto`. `fleet` picks the best free worker using slots, CPU, available RAM, disk free space, and capabilities from `~/.config/fleet/hosts.json`.
2. Add `--need <cap>` only for hard physical constraints (for example `docker`, `heavy-ram`, `linux`, `macos`, `vpn`, `k8s`, `playwright`).
3. Add `--fast-single` for quick single-threaded checks (linters, `tsc`, unit tests) when you have fast-single-core workers.
4. Keep short commands (<15–20 s), editing, `git`, and local UI work on the laptop.
5. Never pass macOS `/Users/...` paths to a Linux worker. Use `~` or `$HOME`.

## 2. Checking Load & Concurrency

Inspect worker availability with compact single-line JSON:

```bash
fleet status --no-rex --json --compact
fleet pick --need docker --json
fleet pick --fast-single --json
```

- If a host is busy or holds an `exclusive` lock, pass `--wait-lock 300` instead of writing a `sleep` loop, or use `--host auto`.
- Always pass `--exclusive` for performance benchmarks and tests that share a single database.
- Never run heavy builds/tests over raw `ssh` or `rex` bypassing `fleet`, or slot accounting and locks will drift.
- Never poll remote logs in a `ssh ... tail` loop. Use `fleet run --bg` followed by `fleet wait`.

## 3. Core Commands & JSON Contracts

| Command | Purpose |
|---|---|
| `fleet status [hosts] [--no-rex] [--json] [--compact]` | Live CPU, RAM, disk, job slots, Docker containers, and Rex tabs (`--compact`: 1-line JSON) |
| `fleet pick [--need CAP] [--min-ram-gb N] [--fast-single] [--json]` | Choose the best free worker |
| `fleet run --host <host\|auto> [--label NAME] [--cwd DIR] [--exclusive] [--wait-lock SEC] -- <cmd>` | Streaming tracked run with `$FLEET_OUT` exported |
| `fleet run --host <host\|auto> [--label NAME] --bg [--no-rex] [--exclusive] [--wait-lock SEC] --json -- <cmd>` | Detached background run (live Rex tab when configured, else `nohup`) returning `job_id` |
| `fleet jobs [hosts] [--id-only] [--history 5] [--json]` | Active and recent completed jobs |
| `fleet logs <host> <job_id> [-n 80 \| --tail 80] [-f]` | Read or follow a job log |
| `fleet wait <host> <job_id> [--timeout 600] [--json]` | Wait for a background job and return exit code, artifact count, and log tail |
| `fleet kill <host> <job_id> [--json]` | Terminate the whole job process group, remove `label=fleet.job=<id>` containers, and release locks |
| `fleet pull <host> <job_id> [dest] [--max-mb 500] [--overwrite] [--json]` | Download regular files from `$FLEET_OUT` with SHA-256 verification (skips symlinks) |
| `fleet sync <dir> <host>[:dir] [--isolated] [--git \| --ref REF] [--delete] [--init-cache] [--dry-run] [--json]` | Sync code via `rsync` to `~/fleet-work/...` excluding `.git` and secret files |
| `fleet clean [hosts] [--json]` | Read-only audit: stale containers (>24h), Mutagen conflicts, disk warnings, and workspace usage |
| `fleet doctor [hosts] [--json]` | Read-only audit of installed toolchains and version drift across workers |

**Exit codes & JSON:**
- `fleet run --bg --json` returns `{"ok": true, "host", "job_id", "log", "out_dir", "result"}`.
- `fleet run` returns exit code `75` with `"status": "busy"` when slots are full or an exclusive lock is held.
- `fleet wait --json` returns the job's exit code on completion with `"status": "finished"`, `"artifacts_count"`, `"out_dir"`, `"job"`, `"tail"`.
- `fleet wait --json` returns exit code `124` with `{"ok": true, "status": "timeout", ...}` on timeout while the job keeps running.

## 4. Code Sync & Artifacts

1. **Isolated one-off runs (default for agents):** sync a clean isolated snapshot so parallel runs never collide:
   ```bash
   HOST="$(fleet pick --json | jq -r .host)"
   DIR="$(fleet sync . "$HOST" --isolated --git --json | jq -r .remote)"
   fleet run --host "$HOST" --cwd "$DIR" -- <command>
   ```
   Use `--ref HEAD` instead of `--git` when you want a clean committed tree without uncommitted edits.
2. **Persistent dev stands:** if a repo has `AGENTS.local.md` or `CLAUDE.local.md` with dedicated Mutagen/dev-stand commands, follow it and wrap long runs in `fleet run`.
3. **Artifacts (`$FLEET_OUT` + `fleet pull`):** write reports, screenshots, or dumps into `$FLEET_OUT`. Pull them back with `fleet pull <host> <job_id>`. Existing local files that differ are preserved unless `--overwrite` is passed.
4. **Secrets:** `fleet sync` excludes `.git`, `.env`, `.env.*`, `*.pem`, `*.key`, and `*.p12` by default. Pass `--include-env` only for a trusted worker when strictly required.

## 5. Hygiene & Diagnostics

- Run `fleet doctor` to inspect toolchain parity across workers.
- Tag temporary Docker containers with `--label fleet.job=$FLEET_JOB_ID` so `fleet kill` cleans them automatically.
- Never stop or remove containers listed in `protected_containers` in `~/.config/fleet/hosts.json`.
- Report `fleet clean` findings to the user instead of deleting unknown containers or directories without confirmation.
