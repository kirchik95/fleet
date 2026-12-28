# Fleet

**Build on a Linux PC and run tests on a Mac mini from the same laptop.** Fleet connects your computers over SSH. Pick a worker or let Fleet find one with room for the job. Keep working on your laptop while the other machines run your commands.

[Try the demo](https://kirchik95.github.io/fleet/?lang=en#demo) · [Download stable 0.24.0](https://github.com/kirchik95/fleet/releases/tag/v0.24.0) · [Quick start](docs/quick-start.md) · [Command reference](docs/commands.md) · [Русский](README.ru.md)

**New in 0.24.0** · [Machine search and settings in groups](docs/fleet-settings.md#settings) · [Fixes in the app and the CLI](CHANGELOG.md) · [Changelog](CHANGELOG.md) · [Compare versions](https://kirchik95.github.io/fleet/changelog/?lang=en)

> **In development.** [Test summaries, worker groups and other upcoming features](CHANGELOG.md#unreleased) require a build from this branch. They are unavailable in 0.24.0.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/map-dark.png">
  <img alt="Fleet map with two jobs running and a Mac mini ready for work" src="docs/screenshots/map-light.png" width="100%">
</picture>

**Fleet 0.24.0** gives you two views of the same workers. **Map** shows where jobs are running and which machines are free. **Machines** shows processes, containers, memory use and the selected job’s log. Switching views keeps the same machine selected. [Choose a machine icon](docs/screenshots/icons.png) in **Settings → Machines**.

Run this example from a Rust project directory. Fleet picks a worker, copies the project into a separate directory and runs the tests there.

```sh
fleet run --host auto --sync --isolated -- cargo test --workspace
```

The `fleet` CLI, the **Fleet Next Live** macOS app and the **remote-hosts** agent skill share one worker catalog.
[Monitoring](docs/monitoring.md) · [Settings](docs/fleet-settings.md) · [Development](docs/development.md)

## Quick start

**Download for your computer** · [macOS on Apple Silicon · ZIP](https://github.com/kirchik95/fleet/releases/download/v0.24.0/fleet-0.24.0-macos-arm64.zip) · [Linux x86-64 · TAR.GZ](https://github.com/kirchik95/fleet/releases/download/v0.24.0/fleet-0.24.0-linux-x86_64.tar.gz) · [SHA256SUMS](https://github.com/kirchik95/fleet/releases/download/v0.24.0/SHA256SUMS)

On Fleet 0.8.0 through 0.23.0, open **Settings → Updates**. For 0.7.0 or earlier, upgrade from the archive. [Upgrade notes](MIGRATION.md)

1. **Install Fleet.** The [script](landing/install.sh) downloads the archive for your system, checks its SHA-256 and installs Fleet in your home folder. It preserves existing settings and custom skills.

   ```sh
   curl -fsSL https://kirchik95.github.io/fleet/install.sh | sh
   ```

2. **Add a worker.** Edit `~/.config/fleet/hosts.json` or open **Settings → Machines** in Fleet Next Live. The worker needs SSH access without a password prompt.

   ```json
   [{ "name": "builder", "ssh": "linux-box", "os": "linux", "max_jobs": 2, "capabilities": ["linux", "docker"] }]
   ```

   By default the worker accepts any project. To [limit project sync](docs/infrastructure.md#project-sync), open **Manage → Projects** or run `fleet policy builder --allow-project "$PWD"` in the project directory.

3. **Run a command.** Start the last one in a project directory.

   ```sh
   fleet status --direct
   fleet run -- uname -sm
   fleet run --sync -- cargo test
   ```

[The full guide](docs/quick-start.md) has the commands for each system, the requirements and the build from source. [Sample catalog](hosts.example.json)

## Parallel jobs

Use `fleet run --sync --isolated -- cargo test` for independent tests. Each run has its own working copy. A project can set `"resource_env": ["TEST_DB_NAME", "CACHE_PREFIX"]` in `.fleet.json` to [name resources per job](docs/operations.md#per-job-resource-names). The project manages those resources. List a project's Docker images under [`images`](docs/operations.md#project-images), and each worker builds a missing image from the synced copy. Automatic selection prefers a worker that already holds them. Set [`"cpus"`](docs/operations.md#cpu-cores-per-job) to give each job a share of the cores. Pass [`--join`](docs/operations.md#share-one-run-between-identical-launches) to attach to an identical running job instead of starting a second one.

When jobs share a database on a worker, pass `--lock test-db` to every job using it. In **New task**, separate resource names with commas. [Named locks](docs/operations.md#reserve-resources-on-one-worker) coordinate jobs on one worker that request the same name. Other jobs can use the remaining slots.

Reserve a worker with `--exclusive` for benchmarks or jobs that require the whole machine. **Reserved** means Fleet blocks other launches on this worker even when CPU usage is low. Hover over the status to see the job and slot usage.

## The remote-hosts skill

Fleet ships a shared guide in `~/.agents/skills/remote-hosts/SKILL.md`. Put your machine preferences and project restrictions in `LOCAL.md` in the same directory. The guide tells agents to read this file before selecting a worker. [Worker controls and the macOS menu](docs/infrastructure.md)

Install with `--skill` to register the skill. After upgrading through an older app or CLI, check the guide once.

1. Run `fleet skill status --json`. A `current` guide needs no action.
2. For `outdated`, run `fleet skill sync`. For `missing`, use the installer with `--skill` if you want to add the skill.
3. For `custom` with `local=false`, run `fleet skill migrate`. Fleet backs up the old guide, copies its text to a new `LOCAL.md` and installs the shared guide. Keep only personal rules in the local file.

For `custom` with `local=true`, migration stops and preserves both files. Back them up separately. Merge your rules into `LOCAL.md`, move the edited `SKILL.md` to a separate backup path, then run `fleet skill sync`. Future upgrades refresh stock guides and preserve local files and per-agent overrides.

[Local MCP access](docs/commands.md#local-mcp-server) lets an AI client read machine status, jobs and test counts for one project. Enable **Settings → Integrations → MCP** and configure the client to run `fleet mcp --project DIR`. Sharing log tails requires the additional `--logs` option.

## Keep track of a job

### Read test results from the job log

```sh
fleet run --host auto --sync --isolated --json -- cargo test --workspace
```

The foreground command waits for completion. Check `exit_code` and the optional [`tests` summary](docs/commands.md#test-summary). A filter can exclude every test even when the command exits with 0. If `tests.no_tests` is true, no tests ran. If `tests` is absent, the counts are unknown.

### Save the test output in a file

```sh
fleet run --host auto --sync --isolated --bg --json -- \
  'cargo test --workspace > "$FLEET_OUT/tests.log" 2>&1'
```

The background response confirms acceptance. Save `host` and `job_id` from that response, including when you use `--join`. Replace `HOST` and `JOB_ID` below with those values. The remote job keeps running if your laptop sleeps. After reconnecting, check the original job before starting another copy.

```sh
fleet wait HOST JOB_ID --timeout 600 --json
```

If `wait` returns `status=timeout`, repeat the wait. Download the file once the job finishes.

```sh
fleet pull HOST JOB_ID
```

Fleet verifies downloaded files with SHA-256. In this example redirection keeps test output out of the job log. Read `fleet-out/HOST/JOB_ID/tests.log` to verify the counts.

For a summary in the final `wait --json` response, omit the redirection. You can also follow the job with `fleet logs HOST JOB_ID -f`.
To wait for one line, such as a server's ready message, use `fleet logs HOST JOB_ID --until 'Listening on' --timeout 120`. Exit code 0 means Fleet found the line, 1 means the job ended first, and 124 means the time ran out.

If the SSH connection drops during launch, `fleet run --json` returns `"unconfirmed":true` with `host` and `job_id`. The job may be running. Check it with `fleet wait HOST JOB_ID` before you start it again.

| Goal | Command |
| --- | --- |
| Check slots and memory | `fleet status --compact --json` |
| Run a clean copy of a commit | `fleet run --sync --ref HEAD -- cargo test` |
| Require Docker | `fleet run --sync --need docker -- docker compose build` |
| Build only on workers assigned to Home in Settings → Machines | `fleet run --group home --sync -- cargo build` |
| Reserve a worker for a benchmark | `fleet run --sync --exclusive --wait-lock 300 -- cargo bench` |
| Reserve a local shared database | `fleet run --sync --isolated --lock test-db --wait-lock 120 -- cargo test` |
| [Review remote formatting](docs/commands.md#review-source-changes) in a separate folder | `fleet run --sync --isolated --capture-changes --pull -- cargo fmt` |
| Check disk space without occupying a slot | `fleet exec --host builder -- df -h` |
| List active jobs | `fleet jobs --json` |
| Open a running job's web service on this computer | `fleet forward HOST JOB_ID 5173` |
| Stop one job and its process group | `fleet kill HOST JOB_ID` |
| Inspect old containers and disk usage | `fleet clean` |
| Preview old job data eligible for removal | `fleet gc` |

[Job profiles, sync rules and recovery](docs/operations.md) · [Agent skill](skill/SKILL.md)

## Rust worker agents

In Fleet Next Live, open **Settings → Machines → Add machine**. Enter the SSH address and turn on **Set up the agent after adding this worker**. Click **Check SSH**, review the settings and click **Add and set up**. Verify the target in **Monitoring** before you click **Install**. For an existing agent, use [Settings → Updates](docs/fleet-settings.md#update-fleet) or the [CLI](docs/worker-agent.md#upgrade-or-stop).

Fleet runs without Python on the client and workers. A worker can run jobs over plain SSH. For streaming updates, install `fleet-agent` on that worker. It samples the machine once for all connected clients and pauses sampling when the last one disconnects.

Use a [prebuilt agent](docs/worker-agent.md#install-a-matching-binary) from the release or build the agent on a machine with the worker's OS and CPU architecture. Use a matching binary from the same Fleet version. Replace `builder` with a name from `fleet hosts`. [Build for a different platform](docs/worker-agent.md)

```sh
cargo build --locked --release --bin fleet-agent
fleet agent install builder --binary ./target/release/fleet-agent
fleet agent start builder
fleet agent status builder --json
```

On the client, enable **Settings → Monitoring → Background monitoring** or run `fleet daemon start`. The app and CLI use the same local daemon.

With a daemon and agent running 0.5.0 or later, `jobs`, `logs`, `wait` and the manifest lookup for `pull` reuse the open SSH connection. These requests read current job files. The daemon accepts no job submissions. The CLI sends each launch over a separate SSH connection and checks file hashes after download. Older workers keep working over SSH. [Protocol and performance measurements](docs/agent-protocol.md)

```text
fleet status / fleet top / Fleet Next Live
                 |
          local Unix socket
                 |
            fleet daemon
             /        \
          SSH          SSH
          /              \
   fleet-agent       fleet-agent
     Linux              macOS
```

```sh
fleet daemon status --json   # Connection, RPC requests and bytes per worker
fleet daemon events --json   # Watch changes until Ctrl-C
fleet status --direct        # Get a new reading over SSH
fleet daemon stop            # Leave running jobs alone
```

If a reading expires, Fleet falls back to direct SSH for that worker. Scheduling and cleanup checks always use fresh probes. After a client reboot, restart the local daemon. After a worker reboot, the next stream starts an enabled agent. Use `fleet agent stop builder` to disable it. [How monitoring works](docs/monitoring.md)

## Fleet Next Live for macOS

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/main-dark.png">
  <img alt="Fleet Machines view with Linux resource usage and the integration test log" src="docs/screenshots/main-light.png" width="100%">
</picture>

The app renders these screenshots with demo data. [Light theme](docs/screenshots/main-light.png) · [Dark theme](docs/screenshots/main-dark.png)

- **Inspect a job.** Click **Open log** on its card in Map. To open a worker’s details, click the selected worker again.
- **Run a job.** Press `⌘N` or click **Configure run** in Map. Choose a worker or **Auto**. Enter the command. To send your local project, turn on **Copy project** and enter its folder on this Mac. Review the command and click **Run**.
- **Stop a job.** Click **Stop**. Check the worker name and job ID in the [confirmation dialog](docs/screenshots/stop-confirm.png) and click **Stop job**.
- **Remove old containers.** Press `⌘K`, select containers and click **Continue**. [Check the worker and container names](docs/screenshots/clean-confirm.png) before confirming removal.

Use `⌘,` for settings. `⌘P` pauses the window's automatic updates. `⌘R` refreshes the window. `⌘T` changes the theme and `⌘L` switches English and Russian.

| Run a task | Review cleanup |
| --- | --- |
| <picture><source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/run-task.png"><img alt="Target selection and command preview" src="docs/screenshots/run-task-light.png" width="100%"></picture> | <picture><source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/clean-hygiene-dark.png"><img alt="Review old containers before removal" src="docs/screenshots/clean-hygiene.png" width="100%"></picture> |
| **Background monitoring** | **Native macOS notifications** |
| <picture><source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/monitoring.png"><img alt="Per-worker connections and reading ages" src="docs/screenshots/monitoring-light.png" width="100%"></picture> | <picture><source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/notifications-dark.png"><img alt="Notifications turned off in Settings" src="docs/screenshots/notifications.png" width="100%"></picture> |

**Notifications are off by default.** Choose **Settings → Notifications → Show macOS notifications** to request permission. Fleet uses Apple's notification center for jobs that run for at least 20 seconds. In-app messages remain visible with the switch off.

<details>
<summary>Menu bar view and shortcuts</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/menu-bar-popover.png">
  <img alt="Worker capacity and two active jobs in the menu bar" src="docs/screenshots/menu-bar-popover-light.png" width="386">
</picture>

Group tasks by AI agent session or by project. Click **Log** to open a task's output. Fleet asks for confirmation before stopping the selected job.

Use `⌘0` to bring back the main window and `Esc` to dismiss a sheet. Start the installed app with `--silent` for the menu bar only. Closing the window keeps the app running. Quitting the app leaves remote jobs and a running daemon intact.

</details>

## Diagnostics, updates and statistics

Open **Settings → Machines** to diagnose a connection. **Updates** checks the app, CLI and installed agents. Background installation is opt-in. **Statistics** compares machine load and job outcomes over 24 hours, 7 days or 30 days.

Open [Statistics → Analytics](docs/fleet-settings.md#job-analytics) to compare phase timings and agent results.
Use `fleet stats HOST --job JOB_ID --json` for one job.
Run `fleet stats --days 7 --compare` to compare wait times, CPU usage and peak parallel jobs across two consecutive weeks.

[Guide and screenshots](docs/fleet-settings.md) · [Diagnostics](docs/screenshots/diagnostics.png) · [Updates](docs/screenshots/updates.png) · [Statistics](docs/screenshots/statistics.png)

## Build and contribute

- [Design system and component catalog](docs/design-system.md)
- [Development guide](docs/development.md) covers Rust workspace checks, packaging and reproducible screenshots.
- [AGENTS.md](AGENTS.md) explains the repository layout and test boundaries.
- [Offline simulator](RUST-CLI.md) uses its own data. Run `./Packaging/build-app.sh --preview` to build it.
- [Migration guide](MIGRATION.md) covers existing installations and rollback.

[MIT license](LICENSE)
