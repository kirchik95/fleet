# <img src="landing/fleet.svg" width="28" height="28" alt=""> Fleet

**Run builds and tests on your other computers over SSH.** When several coding agents run checks at once, they can use up your laptop’s CPU and memory. Fleet picks a free Linux or macOS machine and runs your command there.

[Website](https://kirchik95.github.io/fleet/?lang=en) · [Documentation](https://kirchik95.github.io/fleet/docs/) · [Demo](https://kirchik95.github.io/fleet/?lang=en#demo) · [Install](#quick-start) · [Download 0.37.0](https://github.com/kirchik95/fleet/releases/tag/v0.37.0) · [Commands](docs/commands.md) · [AI agents](#the-remote-hosts-skill) · [New features](#new-features) · [Русский](README.ru.md)

```sh
fleet run --sync --isolated \
  -- cargo test
```

Fleet runs the tests in a separate copy of your project. You see the output and exit code in your terminal. Your local source files stay unchanged.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/map-dark.png">
  <img alt="Fleet map with two jobs running and a Mac mini ready for work" src="docs/screenshots/map-light.png" width="100%">
</picture>

*Fleet Next Live on macOS, with demo data.* Full-size map · [Light theme](docs/screenshots/map-light.png) · [Dark theme](docs/screenshots/map-dark.png)

**forge** runs the catalog tests, **studio** is reserved for a benchmark and **mini** is free. In the app, a dot pulses at the worker while a job runs. It travels back to the laptop when Fleet confirms the outcome. Click **Open log** on a job card to see its output.

## Quick start

The `fleet` CLI works on Apple Silicon Macs and Linux x86-64 PCs. The computer that runs your commands is a **worker**. It needs Bash and `sha256sum` or `shasum`. Install `rsync` on both computers to copy files.

1. **Check SSH.** Replace `linux-box` with the worker's SSH alias or `user@host`. On the first connection, compare the worker's key and answer `yes`. The second command must print `Linux` or `Darwin` without a question.

   ```sh
   ssh linux-box uname -s
   ssh -o BatchMode=yes linux-box uname -s
   ```

2. **Install Fleet on your computer.** The [installer](landing/install.sh) checks SHA-256, installs in your home directory and preserves existing settings. It includes the agent skill and, on macOS, Fleet Next Live.

   ```sh
   curl -fsSL https://kirchik95.github.io/fleet/install.sh | sh
   ```

3. **Add the worker.** On first launch, click **Add machine** in Fleet Next Live. Enter the SSH address from step 1, check the details and add the worker. Without the app, use the command below. It needs Fleet 0.33.0 or later. In an earlier version, [edit the list of workers](docs/quick-start.md#3-add-the-worker).

   ```sh
   fleet hosts add linux-box --name builder
   ```

4. **Run your first command.** Check the worker's load, then ask it for its operating system and CPU architecture.

   ```sh
   fleet status --direct
   fleet run -- uname -sm
   ```

   Example output on a Linux PC. The last line shows the exit code.

   ```text
   [fleet] builder 192952-uname--sm-207d6992
   Linux x86_64
   [fleet] 192952-uname--sm-207d6992 exit=0
   ```

> A job has all the rights of your SSH account on the worker. `--isolated` separates the files, not the rights. Connect only machines that you trust with your code. [What a job can access](docs/infrastructure.md#what-a-job-can-access)

[Setup guide and source build](docs/quick-start.md) · [Sample workers](hosts.example.json) · [Troubleshooting](docs/fleet-settings.md)

<details>
<summary>Downloads, system requirements and upgrades</summary>

| Platform | Stable 0.37.0 |
| --- | --- |
| macOS 14+ on Apple Silicon | [CLI and Mac app · ZIP](https://github.com/kirchik95/fleet/releases/download/v0.37.0/fleet-0.37.0-macos-arm64.zip) |
| Linux x86-64 with glibc 2.39+ | [CLI · TAR.GZ](https://github.com/kirchik95/fleet/releases/download/v0.37.0/fleet-0.37.0-linux-x86_64.tar.gz) |

[SHA256SUMS](https://github.com/kirchik95/fleet/releases/download/v0.37.0/SHA256SUMS) · [Changelog](CHANGELOG.md) · [Compare versions](https://kirchik95.github.io/fleet/changelog/?lang=en)

Apple has not notarized the app. For the CLI alone, use `curl -fsSL https://kirchik95.github.io/fleet/install.sh | sh -s -- --no-app --no-skill`. If the shell cannot find `fleet`, add `~/.local/bin` to `PATH`.

In Fleet 0.8.0 through 0.26.0, open **Settings → Updates**. For 0.7.0 or earlier, upgrade from the archive. [Upgrade notes](MIGRATION.md)

</details>

## Keep track of a job

Use Fleet to test changes before you commit them, even if your CI only runs after a push. For a short check, copying the project can take longer than running the check locally.

Open your project directory. This Rust example requires Cargo on the worker. Substitute your usual test command for `cargo test --workspace`. Check [`.fleet.json`](docs/operations.md#project-defaults) for setup commands before you run a new project.

Preview the plan with `--dry-run`. The second command copies the project into a separate directory and starts the tests. In a Git project, the copy includes local edits and untracked files that pass the [sync filters](docs/operations.md#choose-the-files-to-run).

```sh
fleet run --sync --isolated --dry-run -- cargo test --workspace
fleet run --sync --isolated --bg --json -- cargo test --workspace
```

Save **`host` and `job_id`** from the JSON response. A confirmed launch tells you the job started. The result comes later. You can close your laptop while the background job runs.

After reconnecting, substitute those two values for `HOST` and `JOB_ID`. Check the original job before starting another copy, even if the launch returned `"unconfirmed":true`.

```sh
fleet logs HOST JOB_ID
fleet wait HOST JOB_ID --timeout 600 --json
```

Check `exit_code` when the job finishes. If you see `status=timeout`, only the wait expired. Repeat `fleet wait`. If `timed_out=true`, the job itself reached its time limit.

### Save the test output in a file

For a downloadable report, redirect output to `$FLEET_OUT` on the worker. This sends test output to the file, so it won't appear in the job log.

```sh
fleet run --sync --isolated --bg --json -- \
  'cargo test --workspace > "$FLEET_OUT/tests.log" 2>&1'
```

After this job finishes, run `fleet pull HOST JOB_ID` with its own identifiers. Fleet checks the SHA-256 hashes and saves the report to `fleet-out/HOST/JOB_ID/tests.log`.

### Everyday commands

| Goal | Command |
| --- | --- |
| Preview a Linux worker without reserving it | `fleet pick --need linux` |
| List local [task templates](docs/commands.md#use-a-task-template) by name | `fleet templates --json` |
| Preview a command with the settings from template `NAME` | `fleet run --template NAME --dry-run -- cargo test` |
| [Estimate the time by worker](docs/commands.md#fleet-predict) without starting a job | `fleet predict --sync --isolated --json -- cargo test` |
| Preview [automatic selection with recent timings](docs/operations.md#use-recent-job-durations) | `fleet run --host auto --prefer-measured --sync --isolated --dry-run --json -- cargo test` |
| Check slots and memory | `fleet status --compact --json` |
| Test a commit without local edits | `fleet run --sync --ref HEAD -- cargo test` |
| Build on a worker with Docker | `fleet run --sync --need docker -- docker compose build` |
| Check disk space without occupying a slot | `fleet exec --host builder -- df -h` |
| Find active jobs | `fleet jobs --json` |
| Follow a log | `fleet logs HOST JOB_ID -f` |
| Wait for a server to start | `fleet logs HOST JOB_ID --until 'Listening on' --timeout 120` |
| Stop one job and its process group | `fleet kill HOST JOB_ID` |
| Inspect old containers and disk usage | `fleet clean` |
| Preview old job data eligible for removal | `fleet gc` |

Templates and `--prefer-measured` require Fleet CLI 0.29.0 or later. Always supply your own command after `--`. The CLI never runs a command saved in a template.

In Fleet CLI 0.30.0+, preview a run with `--host auto --dry-run --json`. Check [`pick_details.candidates`](docs/commands.md#explain-automatic-selection) for each worker’s score or reason for rejection. With `--prefer-measured`, check `pick_reason` in the launch reply to see whether recent runs changed the choice.

In Fleet CLI 0.34.0+, `fleet predict` uses [timings from similar runs](docs/operations.md#estimate-time-by-worker). The `host` field shows the usual choice. A faster alternative in `forecast.recommended` is optional. It never changes automatic selection.

In Fleet Next Live, [compare estimates](docs/fleet-settings.md#worker-forecast) before you run the job and [check the result](docs/fleet-settings.md#forecast-and-result) afterwards. Fleet can show the usual choice even when it lacks enough data for a forecast.

For `logs --until`, exit code 0 means Fleet found the line, 1 means the job ended first and 124 means the wait expired.

[Job profiles, sync rules and recovery](docs/operations.md) · [Commands and exit codes](docs/commands.md)

## Parallel jobs

| Situation | What to use |
| --- | --- |
| Two independent test runs | `fleet run --sync --isolated -- cargo test` gives each run its own files. |
| Two agents on this computer request the same check | Add [`--join`](docs/operations.md#share-one-run-between-identical-launches) to both runs. The second can reuse an identical running job. |
| Several jobs use one database on a worker | Give every user of the database the same [lock](docs/operations.md#reserve-resources-on-one-worker), e.g. `--lock test-db --wait-lock 120`. |
| A benchmark needs the whole worker | `fleet run --sync --exclusive --wait-lock 300 -- cargo bench` |

Separate copies can still share ports and databases. In `.fleet.json` you can set [per-job resource names](docs/operations.md#per-job-resource-names), [Docker images](docs/operations.md#project-images) and [CPU limits](docs/operations.md#cpu-cores-per-job). Your project creates and removes its resources.

**Queues and distributed tests.** [`fleet run --queue`](docs/commands.md#local-queue) waits for a worker to become available. [`fleet test`](docs/commands.md#tests-on-multiple-workers) runs the suites you specify on separate workers. In the app, choose a priority in New task. Launches skip the queue by default.

Select **2 workers** in the [browser demo](https://kirchik95.github.io/fleet/?lang=en#demo) and click **Run both suites**. You can check both results and retry just the failed `contracts` suite. The demo runs without connecting to your machines.

With Fleet CLI 0.27.0 or later, use `fleet test --bg --json` with your targets to get job IDs after submission. Check each test result with `fleet wait HOST JOB_ID --json`.

Click **Queue** on the map, then **Cancel** next to a waiting task to remove it.

In [**Machines → History**](docs/fleet-settings.md#filter-job-history), filter completed jobs by project, machine, agent and result. Click **Run again** for a task launched from this app session. Fleet keeps settings for up to 64 launches in memory. Running again syncs current files if copying was enabled.

The [task progress bar](docs/fleet-settings.md#job-progress) compares elapsed time with the usual duration on that worker. Fleet needs at least three comparable successful runs with similar durations to estimate the time left.

**Does splitting tests save time?** In [two trials with Fleet’s own tests](docs/experiments/test-split.md), we compared one remote Mac with two remote Macs. A script split the suite for the two-Mac runs. Fleet does not split commands automatically. Each Mac made two passes. On each pass it built the tests, listed them and ran the selected tests.

The two Macs finished 11.6% sooner in the first trial and 36.1% sooner in the second. Total worker time rose in both trials. We did not measure a local run on the laptop.

## The remote-hosts skill

The [remote-hosts skill](skill/SKILL.md) teaches coding agents how to run jobs with the `fleet` CLI. The web installer includes it by default. The Mac app and CLI share a worker catalog. Put personal rules in `~/.agents/skills/remote-hosts/LOCAL.md`. The skill tells agents to read them before choosing a worker.

Try this prompt in a Rust project with Fleet configured.

> Run `cargo test` through Fleet in an isolated copy on a free Linux worker. Save `host` and `job_id`. Wait for the result and report the exit code. If tests fail, show the error from the job log.

<details>
<summary>Update the skill and keep personal rules</summary>

Run `fleet skill status --json` and check the state of the installed guide.

| State | Action |
| --- | --- |
| `current` | The guide is up to date. |
| `outdated` | Run `fleet skill sync`. |
| `missing` | To install from an archive, add `--skill` to `./install.sh --from-dist`. |
| `custom` and `local=false` | Run `fleet skill migrate`. Fleet backs up the old guide and copies its text to a new `LOCAL.md`. Keep only personal rules there. |
| `custom` and `local=true` | Fleet leaves both files intact. Back them up, merge your rules into `LOCAL.md`, move the edited `SKILL.md` to a separate backup path and run `fleet skill sync`. |

Future upgrades preserve local files and per-agent overrides. [Migration guide](MIGRATION.md)

</details>

## Fleet Next Live for macOS

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/main-dark.png">
  <img alt="Fleet Machines view with Linux resource usage and the integration test log" src="docs/screenshots/main-light.png" width="100%">
</picture>

The app renders these screenshots with demo data. [Light theme](docs/screenshots/main-light.png) · [Dark theme](docs/screenshots/main-dark.png)

Press `⇧⌘P` to open the [command palette](docs/fleet-settings.md#command-palette). Type `queue` and press `Enter` to see queued tasks. The palette accepts English and Russian in either interface language.

Use `⌘F` to search your machines. Switching between **Map** and **Machines** keeps the selected worker. [Choose a machine icon](docs/screenshots/icons.png) in [Settings → Machines](docs/fleet-settings.md#settings).

Press `⌘N` to configure a task. Under **Auto**, click [**Why this worker?**](docs/fleet-settings.md#check-automatic-selection) to check the choice for your command. For repeated tasks, enable **Copy project**, then **Use past run times**. In [**Templates**](docs/fleet-settings.md#task-templates), find, edit or duplicate saved settings without starting a job.

<details>
<summary>Launch controls, logs, cleanup and notifications</summary>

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

**macOS notifications are off by default.** Open [Settings → Notifications](docs/fleet-settings.md#macos-notifications). Turn on either or both switches. **Task completion** alerts you when a job finishes after at least 20 seconds. **Machine back online** alerts you when Fleet reconnects to a worker after losing contact.

Allow notifications if macOS asks. In-app messages remain visible even with notifications off.

</details>

<details>
<summary>Menu bar view and shortcuts</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/menu-bar-popover.png">
  <img alt="Worker capacity and two active jobs in the menu bar" src="docs/screenshots/menu-bar-popover-light.png" width="386">
</picture>

Group tasks by AI agent session or by project. Click **Log** to open a task's output. Fleet asks for confirmation before stopping the selected job.

Use `⌘0` to bring back the main window and `Esc` to dismiss a sheet. Start the installed app with `--silent` for the menu bar only. Closing the window keeps the app running and leaves requests in the queue.

If this app session has queued requests, Fleet asks for confirmation when you press `⌘Q`. Choose **Keep waiting** to stay in the app. **Quit** cancels only this session’s requests that still need a worker. **Save and Quit** cancels them and saves [drafts without commands](docs/fleet-settings.md#return-to-a-queue-draft). To queue one again, enter the command and confirm before the original deadline.

A job marked **Submitting…** (`submitting`) can still start. Check the worker before submitting it again. Terminal requests remain queued. Remote jobs and the daemon keep running.

</details>

[Worker controls and the macOS menu](docs/infrastructure.md)

## Diagnostics, updates and statistics

Open **Settings → Machines** to diagnose a connection. **Updates** checks the app, CLI and installed agents. Background installation is opt-in. **Statistics** compares machine load and job outcomes over 24 hours, 7 days or 30 days.

Open [Statistics → Analytics](docs/fleet-settings.md#job-analytics) to compare phase timings and agent results.
Use `fleet stats HOST --job JOB_ID --json` for one job’s recorded phases.

In **Statistics → Compare**, choose [**Two workers**](docs/fleet-settings.md#compare-two-workers) to compare two jobs by phase. Check **B − A** to see how much longer or shorter the second job took. A dash means a measurement is missing.

To compare one job with a timed local run, choose [**This Mac**](docs/fleet-settings.md#compare-one-job) or run `fleet stats HOST --job JOB_ID --local-seconds 120 --json`. Replace `120` with your measured duration including setup.
Run `fleet stats --days 7 --compare` to compare wait times, CPU usage and peak parallel jobs across two consecutive weeks.

[Guide and screenshots](docs/fleet-settings.md) · [Diagnostics](docs/screenshots/diagnostics.png) · [Updates](docs/screenshots/updates.png) · [Statistics](docs/screenshots/statistics.png)

## Rust worker agents

Workers can run jobs over plain SSH. For [background monitoring](docs/monitoring.md), install `fleet-agent` on a worker. It samples the machine once for all connected clients and pauses sampling when the last one disconnects.

<details>
<summary>Install an agent and manage monitoring</summary>

In Fleet Next Live, open **Settings → Machines → Add machine**. Enter the SSH address and turn on **Set up the agent after adding this worker**. Click **Check SSH**, review the settings and click **Add and set up**. Verify the target in **Monitoring** before you click **Install**. For an existing agent, use [Settings → Updates](docs/fleet-settings.md#update-fleet) or the [CLI](docs/worker-agent.md#upgrade-or-stop).

Fleet runs without Python on the client and workers.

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

</details>

## New features

**Fleet 0.37.0** ties every click in the app to the container or job you pressed, also if the list changes at that moment. The map uses less CPU time. Jobs with a project image start faster if it has many input files.

**Fleet 0.36.1** finds a job by its ID faster in a long history. `fleet gc` counts old files faster. A copy fails about a minute after the worker goes silent.

**Fleet 0.36.0** shows an unreachable worker at once instead of after 5 seconds. Isolated copies with `--ref` send only the files that differ from the base on the worker. macOS workers copy large projects faster after you update the agent.

**Fleet 0.35.1** fixes `fleet sync --ref` for a directory that already exists on the worker, and copies after a lost SSH connection. The daemon also handles more than 64 workers.

**Fleet 0.35.0** shows how much confidence to place in each estimate. Check the number and spread of past timings in **New Task** or `fleet predict`. Fleet can account for changes in transfer speed and the presence of Cargo caches or container images.

Open [**Statistics → Analytics**](docs/fleet-settings.md#forecast-accuracy) or run `fleet stats` to see how close forecasts came to actual times. For comparable jobs, check how often an accepted recommendation was faster than **Auto**.

Fleet 0.34.0 estimates how long a repeated job could take on each available worker. [Compare the stages](docs/fleet-settings.md#worker-forecast) and [see the recommendation on the map](docs/fleet-settings.md#map-forecast). After a successful run, [check the estimate against the measured time](docs/fleet-settings.md#forecast-and-result).

| Worker forecast | Map | Forecast and result |
| --- | --- | --- |
| [Light](docs/screenshots/worker-forecast.png) · [Dark](docs/screenshots/worker-forecast-dark.png) | [Light](docs/screenshots/map-forecast.png) · [Dark](docs/screenshots/map-forecast-dark.png) | [Light](docs/screenshots/forecast-result.png) · [Dark](docs/screenshots/forecast-result-dark.png) |

In Fleet 0.33.0, `fleet hosts add` [checks a new worker over SSH](docs/quick-start.md#3-add-the-worker) and adds it to the list. A failed launch names the SSH problem and the next step.

In Fleet 0.32.0, [inspect one run](docs/fleet-settings.md#inspect-one-run) to see time spent preparing the request and waiting for SSH. [Compare submission times](docs/fleet-settings.md#submission-time-by-worker) across workers. Fleet can flag [a slow phase](docs/fleet-settings.md#slower-than-usual) when it has enough similar runs. [Isolated Git copies](docs/operations.md#isolated-git-copies) can reuse files restored to their committed contents.

| Goal | How it works |
| --- | --- |
| Choose where code goes | [Limit project sync](docs/infrastructure.md#project-sync) per worker. Use `fleet run --group home --sync -- cargo build` to select only the `home` group. |
| Open a remote service locally | [`fleet forward HOST JOB_ID 5173`](docs/commands.md#open-a-web-service) prints a local address for the running job's service. |
| Review remote edits before applying them | [`fleet run --sync --isolated --capture-changes --pull -- cargo fmt`](docs/commands.md#review-source-changes) downloads changes to a separate folder. The worker needs `fleet-agent` 0.25.0 or later. |
| Give an AI client read-only access to one project | Enable **Settings → Integrations → MCP** and configure [`fleet mcp --project DIR`](docs/commands.md#local-mcp-server). Log tails require `--logs`. |

**The local Model Context Protocol (MCP) server is off by default.** It lets an AI client check worker status and read jobs and test results for one project. The server cannot start or stop jobs. Agents with the `remote-hosts` skill can run jobs through the CLI without MCP.

### Read test results from the job log

```sh
fleet run --sync --isolated --json -- cargo test --workspace
```

Click a failed test in the app to jump to its output. In the final JSON from `run` or `wait`, check `exit_code` and the optional [`tests` summary](docs/commands.md#test-summary). A filter can exclude all tests even when the command exits with 0. If `tests.no_tests` is true, no tests ran. If `tests` is absent, the counts are unknown.

## Build and contribute

- [Design system and component catalog](docs/design-system.md)
- [Development guide](docs/development.md) covers Rust workspace checks, packaging and reproducible screenshots.
- [AGENTS.md](AGENTS.md) explains the repository layout and test boundaries.
- [Offline simulator](RUST-CLI.md) uses its own data. Run `./Packaging/build-app.sh --preview` to build it.
- [Migration guide](MIGRATION.md) covers existing installations and rollback.

[MIT license](LICENSE)
