# Fleet

**Run a build on another machine and keep working on your laptop.** Fleet picks a Linux or macOS worker over SSH, copies your project, and streams the output. If your laptop sleeps, the job keeps running. Use the same job ID to read its log or download the result.

[Русский](README.ru.md) · [Quick start](#quick-start) · [Monitoring](docs/monitoring.md) · [Command reference](skill/SKILL.md) · [Development](docs/development.md)

[Fleet 0.8.0](https://github.com/kirchik95/fleet/releases/tag/v0.8.0) adds [connection diagnostics, optional background updates and 30 days of local statistics](docs/fleet-settings.md). If you run 0.7.0 or earlier, install this release from the archive once. Future updates are available in **Settings → Updates**.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/main-dark.png">
  <img alt="Fleet monitoring integration tests on a Linux worker alongside two Macs" src="docs/screenshots/main-light.png" width="100%">
</picture>

```sh
fleet run --host auto --sync --isolated -- cargo test --workspace
```

The Rust CLI, the **Fleet Next Live** macOS app and the **remote-hosts** agent skill share one worker catalog. The screenshots use demo data rendered by the app. [Light theme](docs/screenshots/main-light.png) · [Dark theme](docs/screenshots/main-dark.png)

## Quick start

1. **Install the CLI.** For a prebuilt CLI, unpack the [release archive](https://github.com/kirchik95/fleet/releases/tag/v0.8.0) and run `./install.sh --from-dist --skill` in its top directory. Add `--app` on macOS to install Fleet Next Live. To build from source, use stable Rust and the commands below. The app needs macOS 14 or later. Workers need non-interactive SSH, a POSIX shell, Bash and either sha256sum or shasum. Install rsync on both ends for file transfers.

   ```sh
   git clone https://github.com/kirchik95/fleet.git
   cd fleet
   ./install.sh
   ```

   On macOS, use `./install.sh --app --skill` to include the app and agent instructions. Quit Fleet Next Live first. The installer preserves existing settings and custom skills. [Upgrade notes](MIGRATION.md)

2. **Choose workers.** Edit `~/.config/fleet/hosts.json` or open **Settings → Machines** in Fleet Next Live. Match each `ssh` value to a working SSH alias. Set `max_jobs` to the number of tasks that may run together. See [the sample catalog](hosts.example.json).

   ```json
   [
     {
       "name": "builder",
       "ssh": "linux-box",
       "os": "linux",
       "arch": "x86_64",
       "max_jobs": 2,
       "capabilities": ["linux", "docker"],
       "protected_containers": ["dev-postgres"]
     }
   ]
   ```

3. **Check the connection.** Run the last command inside a project that has Rust tests. Review its plan before removing `--dry-run`.

   ```sh
   fleet status --direct
   fleet doctor
   fleet run --host auto --sync --isolated --dry-run -- cargo test
   ```

## Keep track of a job

```sh
fleet run --host auto --sync --isolated --bg --json -- \
  'cargo test --workspace > "$FLEET_OUT/tests.log" 2>&1'
```

Save `host` and `job_id` from the response. Replace `HOST` and `JOB_ID` below with those values. If the connection drops, check the original job before starting another copy.

```sh
fleet wait HOST JOB_ID --timeout 600 --json
fleet pull HOST JOB_ID
```

Fleet verifies downloaded files with SHA-256 and writes them under `fleet-out/HOST/JOB_ID/`. In this example the test output goes to the artifact. For live output, omit the redirection and use `fleet logs HOST JOB_ID -f`.

| Goal | Command |
| --- | --- |
| Check slots and memory | `fleet status --compact --json` |
| Run a clean copy of a commit | `fleet run --sync --ref HEAD -- cargo test` |
| Require Docker | `fleet run --sync --need docker -- docker compose build` |
| Reserve a worker for a benchmark | `fleet run --sync --exclusive --wait-lock 300 -- cargo bench` |
| Check disk space without occupying a slot | `fleet exec --host builder -- df -h` |
| List active jobs | `fleet jobs --json` |
| Stop one job and its process group | `fleet kill HOST JOB_ID` |
| Inspect old containers and disk usage | `fleet clean` |
| Preview old job data eligible for removal | `fleet gc` |

[Job profiles, sync rules and recovery](docs/operations.md) · [Agent skill](skill/SKILL.md)

## Rust worker agents

In Fleet Next Live, open **Settings → + Add**, enable **Set up the agent after adding this worker** and check SSH. Verify the target before you click **Install**. For an existing agent, use [Settings → Updates](docs/fleet-settings.md#update-fleet) or the [CLI](docs/worker-agent.md#upgrade-or-stop).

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

Use `⌘,` for settings, `⌘N` to launch a job and `⌘K` to review cleanup. `⌘P` pauses the window's automatic updates. `⌘R` refreshes the dashboard. `⌘T` changes the theme and `⌘L` switches English and Russian.

| Background monitoring | Native macOS notifications |
| --- | --- |
| [![Per-worker connections and reading ages](docs/screenshots/monitoring.png)](docs/screenshots/monitoring.png) | [![Notifications turned off in Settings](docs/screenshots/notifications.png)](docs/screenshots/notifications.png) |
| **Run a task** | **Review cleanup** |
| [![Target selection and command preview](docs/screenshots/run-task.png)](docs/screenshots/run-task.png) | [![Review old containers before removal](docs/screenshots/clean-hygiene.png)](docs/screenshots/clean-hygiene.png) |

**Notifications are off by default.** Choose **Settings → Notifications → Show macOS notifications** to request permission. Fleet uses Apple's notification center for jobs that run for at least 20 seconds. In-app messages remain visible with the switch off.

<details>
<summary>Menu bar view and shortcuts</summary>

<img src="docs/screenshots/menu-bar-popover.png" alt="Worker capacity and two active jobs in the menu bar" width="360">

Use `⌘0` to bring back the main window and `Esc` to dismiss a sheet. Start the installed app with `--silent` for the menu bar only. Closing the window keeps the app running. Quitting the app leaves remote jobs and a running daemon intact.

</details>

## Diagnostics, updates and statistics

Open **Settings → Machines** to diagnose a connection. **Updates** checks the app, CLI and installed agents. Background installation is opt-in. **Statistics** compares machine load and job outcomes over 24 hours, 7 days or 30 days.

[Guide and screenshots](docs/fleet-settings.md) · [Diagnostics](docs/screenshots/diagnostics.png) · [Updates](docs/screenshots/updates.png) · [Statistics](docs/screenshots/statistics.png)

## Build and contribute

- [Development guide](docs/development.md) covers Rust workspace checks, packaging and reproducible screenshots.
- [AGENTS.md](AGENTS.md) explains the repository layout and test boundaries.
- [Offline simulator](RUST-CLI.md) uses its own data. Run `./Packaging/build-app.sh --preview` to build it.
- [Migration guide](MIGRATION.md) covers existing installations and rollback.

[MIT license](LICENSE)
