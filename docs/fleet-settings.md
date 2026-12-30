# Fleet Next Live on macOS

[Back to Fleet](../README.md) · [Русский](fleet-settings.ru.md) · [Monitoring](monitoring.md)

## Machines and Map

Fleet Next Live 0.35.0 gives you two views of the same workers. Switch between them in the title bar. The screenshots use demo data.

| [Machines](screenshots/main-light.png) · [Dark](screenshots/main-dark.png) | [Map](screenshots/map-light.png) · [Dark](screenshots/map-dark.png) |
| --- | --- |
| [![CPU, memory, processes and job log](screenshots/main-light.png)](screenshots/main-light.png) | [![Workers, running jobs and free slots](screenshots/map-light.png)](screenshots/map-light.png) |

**Machines** shows processes, containers and the log for the selected worker. **Map** shows which workers are available and where jobs are running. Click a worker on the map to select it. Click the selected worker to return to **Machines**.

In **New task**, you can [compare a recommendation with Auto on the map](#map-forecast).

Press ⌘F to [find a machine](screenshots/main-filtered.png) by name, short code or SSH address. Combine the search with **Available** for free slots, **Running** for active jobs or **Offline** for unreachable machines. Filtering keeps the current selection.

Drag the divider up to [expand the log](screenshots/main-expanded-dark.png) or down to see more processes. Double-click the divider to restore the default height.

The map shows the stages Fleet can observe. When Fleet selects a worker or submits a request, a dot pulses on the laptop’s connection. With Reduce Motion enabled in macOS, Fleet shows labels and direction arrows without animation.

| What the dot does | What it means |
| --- | --- |
| Moves toward the worker | Fleet is syncing the project or starting a job. **Syncing** appears when you specify a worker folder and skip the queue. A combined `fleet run --sync` reports no separate copy stage. |
| Pulses at the worker | The worker is running a job. |
| Returns to the laptop | Fleet found a result for a job it saw running. **Completed**, **Failed** and **Stopped** report the outcome. **Downloading** means Fleet is retrieving changes for review. |

With more than four machines, Fleet places them on both sides of the laptop and scales the map to the window. To zoom, click **−** or **+**, pinch on the trackpad or scroll while holding ⌘. The middle button shows all machines again.

[Map with six machines](screenshots/map-fleet.png) · [Dark appearance](screenshots/map-fleet-dark.png)

In **Map**, Fleet pauses log streaming and Rex tab checks. Return to **Machines** to resume the selected panel. Jobs continue running in either view.

A slot is room for one job. The menu shows used slots and the machine list shows free slots.
**Reserved** means a job with `--exclusive` blocks other launches on this worker. For example, one job can occupy one of five slots and reserve the whole worker. CPU and memory still show actual usage. Hover over the status for the caller, project and elapsed time when available.

[Reservation example](screenshots/reserved-light.png) · [Dark appearance](screenshots/reserved-dark.png)

### Command palette

[![Command palette](screenshots/command-palette.png)](screenshots/command-palette-dark.png)

1. Press `⇧⌘P` or choose **Actions → Command Palette…**.
2. Type part of an action name in English or Russian. For example, `tests` and `тесты` both find **Parallel tests…**.
3. Use `↑` and `↓` to select an action. Press `Enter` or click the action. Press `Esc` to close the palette without choosing anything.

**New task…**, **Parallel tests…** and **Clean up…** open their usual forms for review. You can also switch views, inspect the queue or open settings. Use `⌘P` without Shift to pause or resume automatic refresh.

### Rename a machine

1. Open **Settings → Machines**.
2. Click the pencil icon next to the machine name.
3. Enter a name. Change the menu code if needed.
4. Click **Save**.

The new name appears in Machines, Map, the menu bar and notifications. The original name stays the same, so jobs, history and statistics are kept. Commands accept both names. To restore the original name, clear the **Name** field and save the form. Fleet rejects a name that already refers to another machine.

[Rename form](screenshots/rename-worker.png) · [Dark appearance](screenshots/rename-worker-dark.png)

### Change the machine order

Drag a machine to a new place in Machines, Map or **Settings → Machines**. In Settings, you can also click the arrows next to a machine. Fleet saves the order in `hosts.json`. The window, the menu bar and commands share it. If two workers suit a job equally well, `--host auto` picks the first one.

### Choose a machine icon

1. Open **Settings → Machines**.
2. Click **Icon** next to a machine.
3. Pick one of nine illustrations. Select **Auto** to let Fleet choose based on the operating system and model again.

Fleet saves the choice on this Mac immediately. The icon appears in Machines, Map, the menu bar panel, monitoring settings and the run form. Removing the machine from the catalog clears its icon preference.

[Icon picker](screenshots/icons.png) · [Dark](screenshots/icons-dark.png)

### Run a job

1. Click **New task** (⌘N). On the map, **Configure run** selects the highlighted worker if it has a free slot and its status is current. Otherwise, Fleet selects **Auto**.
2. Select a worker or leave [**Auto**](#check-automatic-selection) on. Enter the **Command**, such as `cargo test`. To transfer local changes first, turn on **Copy project** and enter the **Project folder on this Mac**. Leave **Folder on worker** empty to use the default location.
3. Review the **Fleet command** and click **Run**. In the demo, **Simulate run** leaves the worker untouched.

### Job progress

In **Machines**, the job card shows elapsed time. If the job usually takes two minutes on this worker, the bar is half full after one minute, regardless of how many tests have run. The bar disappears when the job reaches its usual duration. If the job runs longer, Fleet shows the time over the estimate.

Fleet looks for at least three comparable successful runs with similar durations in the past 30 days. It hides the estimate if there is too little history or the worker data is stale. **Last poll** shows the last known state. Resume automatic refresh with `⌘P` if you paused it.

### Run parallel tests

Click **Tests** in Fleet Next Live. This requires the app and CLI version 0.27.0 or later. Each target needs its own worker.

1. Enter the full path to the project folder on this Mac. Enter a command such as `cargo test --locked --test` and comma-separated targets such as `checkout, payments`.
2. Click **Check plan**. Fleet appends each target to the command as one argument. Review the worker assignments.
3. Click **Run**. Fleet selects available workers again and sends each one an isolated copy of the current project files.

Closing the sheet leaves running jobs alone. The counter on **Tests** shows how many suites have finished. For example, `2/2` can mean one pass and one failure. Interrupted suites also count as finished.

Click **Tests** again to see each suite’s status in the last batch from this app session. For running suites, Fleet shows elapsed time and an estimate when available. Click a job ID to copy `fleet wait HOST JOB_ID --json`. Check any unknown result before starting the job again.

Click **Retry failed** to preview only the targets marked **Failed**. Review the list and click **Retry**. Fleet copies current project files and keeps the other results. Click **Back** to return without starting anything.

### Task templates

1. In **New task**, give the task a unique name of up to 80 characters. Fill in the fields and click **Templates**.
2. Fleet leaves out the command by default. To include it, remove secrets first and turn on **Include command**. Click **Save**.
3. Click **Use template** to replace the current draft. Review the fields and enter a command if needed. Click **Run** to start the task.

In [**New task → Templates**](screenshots/task-templates.png), search by template name, worker or group. Search ignores case. Editing or copying a template leaves the current task unchanged.

| Action | What changes |
| --- | --- |
| **Edit** | Change the settings in a separate form. Under **Command**, **Keep** leaves the saved command hidden and unchanged. Choose **Edit** to change it or **Remove** to omit it. Click **Save**. |
| **Duplicate** | Check the suggested unique name. To reuse a saved command, select **Copy command**. The default is **No command**. Click **Save copy**. The original stays unchanged. |
| **Delete** | Click **Confirm delete** to remove the template. |

[![Edit a saved task template](screenshots/task-template-edit.png)](screenshots/task-template-edit-dark.png)

If another window changed or removed the original while you were editing, Fleet offers to save your edits as a copy. Select the command again if needed.

Fleet saves the name, worker, primary group, paths, resource names and settings for copying, reservation and Rex. Choose a fallback group, queue priority, source change capture and [use of past run times](#check-automatic-selection) separately for each run. The project keeps its own `.fleet.json`.

Fleet stores up to 32 templates in plain text on this Mac in `hosts.templates.json` next to `hosts.json`. At the limit, you can still edit an existing template. Only the file owner can read or write it. Fleet blocks some common credential patterns but cannot identify every secret. The demo keeps templates in memory.

Fleet CLI 0.29.0+ shares this list. Run `fleet templates` to see the names. Preview a [launch with a template](commands.md#use-a-task-template) using `fleet run --template NAME --dry-run --json -- cargo test`. Even if you turned on **Include command**, the CLI requires your own command after `--` and ignores the saved command.

If you saved **Copy project**, check `sync.local` in the preview. From outside the saved project, specify the intended folder with `--sync DIR` before launching. The app uses **Folder on worker** as the copy destination. The CLI uses `--cwd` as the working directory. If you saved both folders, set both paths explicitly, for example `--sync . --cwd backend` for the `backend` subfolder of the current project.

### Queue or rerun a task

To [queue a task](commands.md#local-queue), choose a priority in **New task**. Launches skip the queue by default. With **Copy project** enabled, Fleet copies files when the worker becomes available. This includes edits made while waiting. Click **Queue** on the map to view requests and launch errors. Click **Cancel** to remove a waiting request.

Closing the window leaves requests in the queue. To quit, press `⌘Q` or click **Quit** in the menu bar panel. If this app session has queued requests, Fleet shows how many and asks for confirmation.

- **Keep waiting** leaves the app open and preserves the queue.
- **Quit** cancels only requests from this session that are still waiting for a worker.
- **Save and Quit** also cancels waiting requests from this session. Fleet saves a draft only after it confirms cancellation.

Terminal requests remain queued and running jobs continue. A request marked **Submitting…** (`submitting`) can still start. Check the worker before submitting it again. Fleet also asks before quitting or updating if a direct launch has yet to be confirmed.

### Return to a queue draft

Use Fleet Next Live and CLI 0.30.0 or later together for queue drafts. Only **Save and Quit** creates drafts. Updating, quitting from the Dock, logging out or an app crash will not save waiting requests. A draft holds no place in the queue and never starts automatically.

```text
waiting -> Save and Quit -> draft -> Review + command -> Queue task
                              |
                              +-> Expired -> Delete
```

1. Reopen Fleet and go to **Queue → Drafts** before the deadline.
2. Click **Review**. Check the worker, groups, paths, reservations and priority in **Queue draft**. Enter the command again.
3. Click **Queue task** to submit a new request. Fleet removes the draft when the new request enters the queue.

[![Review or delete a saved queue draft](screenshots/queue-drafts.png)](screenshots/queue-drafts-dark.png)

The new request gets only the time left before the original deadline. For example, suppose you save a request with five minutes left. If you return two minutes later, you have three minutes to queue it and get a worker. **Review** is disabled on expired drafts. Choose **Delete** to discard an expired or unused draft.

Fleet stores task names, paths and options in plain text without the command in `hosts.queue-drafts.json` next to `hosts.json`. Only the owner can read or write the file. Keep secrets out of task names and paths. If Fleet cannot save every request, it keeps the app open. Check **Queue** and **Drafts** before trying again.

Fleet 0.34.0 keeps the [forecast choice](#worker-forecast) in a draft. It rechecks the worker before launch. If you return to 0.33.0, ordinary drafts still work. For a forecast choice, the older app shows an unavailable worker. Choose a worker or **Auto** again before submitting.

### Filter job history

Open **Machines → History**. Fleet searches the completed jobs currently loaded from all workers. Combine **Project**, **Machine**, **Agent** and **Result** to narrow the list. For example, choose the project and **Result → Failed** to see its failures across workers. A row must match every active filter.

[![Job history filtered by project and agent](screenshots/history-filters.png)](screenshots/history-filters-dark.png)

**Agent** uses the job’s `caller`. A blank caller appears as `user`. **Result** separates successful, failed, timed-out and stopped jobs. Click a row to read its log. The window keeps the filters when you switch tabs or workers and when data refreshes. **Reset** clears only the history filters. The `⌘F` machine search is independent.

Click **Run again** for a completed job launched in the current app session. Fleet keeps settings for the last 64 launches in memory. Running again copies the current project files if you enabled **Copy project**.

### Check automatic selection

**Auto** shows an estimate from the latest status readings. Hover over a worker on the map for its estimate. If no worker qualifies, the form shows the reasons. Click a worker name with an arrow to inspect its jobs.

1. In **New task**, choose **Auto**. Enter the command and set any project, group and resource requirements.
2. Click **Why this worker?** or, if there is no match, **Check selection**. Fleet asks the CLI to [preview this command](commands.md#explain-automatic-selection). This checks current conditions without copying files, reserving a slot or starting the job.
3. Review the selected worker, scores and reasons for rejection. Click **Check again** to refresh the result. Fleet checks again at launch, so the worker can change.

[![Automatic selection for the current task and reasons for rejection](screenshots/why-worker.png)](screenshots/why-worker-dark.png)

The check expires after one minute. Changing the command or its settings also clears the result. An older CLI may return only the chosen name. With **Copy project** and an explicit **Folder on worker**, Fleet chooses a worker before copying to that destination. The form shows only an estimate for this workflow.

#### Use past run times

Select **Auto** and turn on **Copy project**. Specify a local project folder, then turn on **Use past run times**. The app adds `--prefer-measured` for the preview and launch. This needs Fleet CLI 0.29.0 or later. Leave **Folder on worker** empty. Fleet creates an isolated copy for the job.

[![Automatic selection with recent timings enabled](screenshots/measured-pick.png)](screenshots/measured-pick-dark.png)

Fleet changes the choice only when [three comparable runs on each worker](operations.md#use-recent-job-durations) show a clear advantage. These timings exclude waiting and transfers. If there are too few observations, Fleet keeps its standard choice. Check the launch message to see whether past runs changed the selection.

The switch is off in a new form. Choosing a specific worker or applying a template also turns it off. **Run again** retains the original setting.

#### Worker forecast

The forecast requires Fleet Next Live and Fleet CLI 0.34.0 or later. A recommendation leaves **Auto** unchanged.

1. In **New task**, select **Auto** and enter your command. Click **Why this worker?**
2. Under **Provisional choice**, find the worker marked **Auto**. Compare each worker’s **Estimate**, **Range** and **Runs**. Click **Compare stages** to see where the time goes. **Execution** includes setup.
3. Keep **Auto** or click **Choose** next to a recommendation to set that worker in the form. With **Use past run times** on, the forecast only lets you compare workers. Fleet keeps automatic selection and the isolated project copy.

**Choose** sets the worker and shows **Forecast choice** in the form without starting the job. When copying the project, leave **Folder on worker** empty. Review the settings and confirm the launch. Immediately before launch, Fleet rechecks the project requirements and the chosen worker’s availability. If the worker no longer qualifies, Fleet will not switch to another worker on its own.

[![Time estimates and stages for two workers](screenshots/worker-forecast.png)](screenshots/worker-forecast-dark.png)

**Range** spans the shortest and longest qualifying runs. From 0.35.0, **Confidence** reflects [the sample size and spread](operations.md#estimate-time-by-worker). Even **High** confidence cannot predict future queue delays. The rating never changes automatic selection.

In this example, Fleet estimates 75 seconds on `mini` and 50 seconds on `forge`. The suggested 25 seconds are a possible gain. Actual times depend on the workload and cache state. While the panel is open, click **Check again** to refresh the forecast.

After a minute, Fleet closes the panel. For a new forecast, click **Why this worker?** If no worker qualifies, click **Check selection**.

Fleet needs at least three [comparable successful runs](operations.md#estimate-time-by-worker) per worker. **Too few runs** means there is no estimate for that worker. An older CLI may show only the selection. After a successful run, [check the forecast against the result](#forecast-and-result).

#### Map forecast

When Fleet recommends another worker, click **Show on map** in **Provisional choice** or press ⌘⇧M. **Forecast on map** highlights **Recommended** in green and **Auto** in blue. Compare the estimated times and the possible saving.

[![The recommended worker and the Auto choice on the map](screenshots/map-forecast.png)](screenshots/map-forecast-dark.png)

The map uses the same check, even with **Use past run times** on. Opening it leaves the form unchanged and starts no job. Click **Back to task** or press Esc to return.

If the forecast expired on the map, click **Why this worker?** when you return to the form. If no worker qualifies, click **Check selection**.

### Resource reservations

In **New task**, enter resource names separated by commas, such as `test-db, port-8080`. All jobs using the same service on that worker must request the same name. Other jobs can use the remaining slots. Use **Reserve entire worker** when a job needs the machine to itself.

[Run form](screenshots/run-task-light.png) · [Dark](screenshots/run-task.png) · [Job history](screenshots/history.png)

### Inspect or stop a job

On **Map**, click **Open log** beside a running job. You can also [open the menu bar panel](screenshots/menu-bar-popover-light.png) to check slot usage, read a job log or start a new task. Shift-click the refresh icon there to pause or resume automatic refresh.

To stop a job, click **Stop**. In the [confirmation dialog](screenshots/stop-confirm.png), check the worker and job ID before choosing **Stop job**. Fleet checks that the same job is still listed on that worker. **Cancel** leaves it running.

### Clean up temporary containers

Open **Clean** (⌘K). In the [cleanup panel](screenshots/clean-hygiene.png), select temporary containers older than 24 hours and click **Continue**. Check [the container names and workers](screenshots/clean-confirm.png) before confirming. Removal is permanent. Fleet excludes protected containers listed in `hosts.json`.

## Settings

Press Command-Comma to open Settings. Select a section in the sidebar. To add a worker to the [catalog](screenshots/workers.png), choose **Machines → Add machine**. Use the back arrow to return to the list. Open [Monitoring](monitoring.md) for connections and agents. Under [Appearance](screenshots/appearance.png), choose a language and theme. **System** follows the macOS theme.

In the [new machine form](screenshots/add-worker.png), enter the SSH address, name and slot count. Expand [**Advanced**](screenshots/add-worker-advanced.png) to adjust the system, Docker and Rex settings. Collapsing the section keeps your edits in the form.

To remove a machine from the catalog, click the trash icon next to its name. [Check the machine name](screenshots/remove-worker.png) and click **Remove**. Jobs and files stay on the machine.

### macOS notifications

Open [Settings → Notifications](screenshots/notifications.png). Both switches are off by default. You can turn on either or both.

- **Task completion** alerts you when a job finishes after at least 20 seconds. Fleet keeps your existing preference when you upgrade.
- **Machine back online** alerts you when a worker responds again after a failed check. The first check never triggers an alert. This switch stays off when you upgrade from 0.25.0.

Allow notifications if macOS asks. If macOS blocks them, allow Fleet in **System Settings → Notifications**. Fleet can send alerts while the app is running with its window closed. Turning off notifications leaves in-app messages visible.

### Give an AI client read-only access through MCP

MCP is off by default. To share data for one project, open **Settings → Integrations**. Turn on MCP before launching jobs, then [configure your client](commands.md#local-mcp-server). Turning off MCP blocks further data requests.

### Turn off Rex

If the Rex terminal is installed on this Mac, `fleet run --bg` opens a session named `fleet` on the worker and a tab for each job. The tabs only show the output. Jobs, logs and results do not need them.

1. Open [**Settings → Integrations**](screenshots/integrations.png).
2. Turn off **Rex**.

New background jobs then start over SSH. The window hides **Rex Tabs**, **Open Rex** and **Use Rex in background**. The CLI follows the same choice, including the jobs that agents start. Fleet leaves the sessions that are already open. Close them in Rex after their jobs finish.

Fleet saves the choice in `settings.json` next to `hosts.json`. Without the app, set `"rex": false` in `~/.config/fleet/settings.json`. Preserve the other keys. To skip Rex for one job, use `--no-rex`.

Diagnostics, statistics and updates are available from 0.8.0. On versions 0.8.0 through 0.34.0, use [Updates](#update-fleet) to install 0.35.0. From 0.7.0 or earlier, install the [0.35.0 archive](https://github.com/kirchik95/fleet/releases/tag/v0.35.0) directly. Replace `builder` with a name from `fleet hosts`.

## Check a worker

1. Open **Settings → Machines** and click **Diagnose** next to the worker.
2. Check the SSH target and the individual results. The SSH time includes running the probe.
3. After resolving the issue, click **Check again**.

[![Diagnostics for a demo worker](screenshots/diagnostics.png)](screenshots/diagnostics-dark.png)

| Finding | What to check |
| --- | --- |
| SSH failed | Verify network access and noninteractive SSH to the configured destination. Remote service checks require SSH. |
| Local daemon off | Fleet can still use direct SSH. Open **Monitoring and agent** for a persistent connection. |
| No stream | Check the local daemon and remote agent. Starting an agent requires separate confirmation. |
| Versions differ | Check **Updates**. Older agents may still support some protocol features. |
| Low space | Compare free space on the home volume with the configured floor. Diagnostics uses a minimum of 1 GiB. |
| Missing rsync | Check both ends. `fleet doctor builder` also tests the local transfer flags. |
| Docker unavailable | Check permissions. If Fleet offers to start Docker, review the target before confirming. |

`fleet diagnose builder --json` is read-only. The `ok` field indicates that Fleet produced a report. Look for an SSH failure under `ssh_error`. The `compatible` flag compares installed and running versions. It does not negotiate protocol features.

If `can_start_docker` is true, `fleet diagnose builder --start-docker-at SSH_TARGET` requests a start. Use the exact catalog name and the report's `ssh` value. Fleet rechecks the target and the service. Supported options are Colima, Docker Desktop on macOS and the native Docker service on Linux. Fleet never requests sudo. The service may need time to start.

## Update Fleet

[![Installed versions and settings](screenshots/updates.png)](screenshots/updates-dark.png)

1. Open **Settings → Updates**. Fleet checks the latest stable GitHub release and inspects worker agents over SSH.
2. Review worker names, targets and versions. Turn off **Also update agents** for a client-only update.
3. Click **Update Fleet…** or **Update agents…**. Review the changes, then click **Install**.

If the update needs to close the app while this session has [queued requests](#queue-or-rerun-a-task), Fleet asks for confirmation. Choose **Keep waiting** to postpone installation or **Quit and update** to cancel waiting requests and continue.

By default, the app checks GitHub at startup and once a day while running. Turn off automatic checks to check manually in **Updates**. Fleet does not send the worker list or job history to GitHub.

**Background installation is off by default.** To opt in, enable automatic checks and wait for every worker to respond. Turn on **Install updates in the background**, review the list and click **Allow**. Changes to worker names, SSH targets, agent platforms or which agents are installed require new approval.

```text
GitHub Releases -> version check -> worker checks
                                         |
                                         v
     restart <- installation <- archive verification
```

Leave Fleet in the menu bar, close its main window and keep data refresh enabled. Fleet waits for fresh readings from every worker. It performs direct checks before downloading and again before installation. An unreachable worker, active job, reserved slot or exclusive lock delays installation. These checks do not reserve capacity. Another client could start a job after the check.

### Source and recovery

Fleet downloads a [project release](https://github.com/kirchik95/fleet/releases) over HTTPS. It verifies the archive against the SHA-256 digest reported by GitHub and checks individual file hashes. It also checks the Mac app's signature and bundle identifier. **The ad hoc signature does not establish a publisher identity with Apple.** GitHub supplies both the archive and its digest. Enable background installation only if you trust that source.

The updater supports installations managed by `install.sh` on Apple Silicon Macs and x86-64 Linux. The Mac app quits after preparation and reopens after installation. Fleet restarts the local daemon if it was running and restarts upgraded, active agents. Use [Monitoring](monitoring.md#add-a-worker-and-install-the-agent) for first-time agent installation.

If startup fails, Fleet attempts to restore the previous client or agent. A failed worker upgrade leaves successful upgrades in place. Inspect **Updates** for the last result, fix the issue and check again. The default result path is `~/.local/state/fleet/last-update.json`. Previous CLI versions remain in `~/.local/share/fleet/releases/` and app backups in `~/.local/share/fleet/rollback/`. Workers retain their previous agent in `~/.local/share/fleet/agent/.previous.*/`.

### CLI updates

```sh
fleet update --json
fleet update --agents --json
```

Both commands are read-only. The second includes installed agents. To apply an update from the CLI, quit Fleet Next Live on macOS first. Replace `PLAN_ID` with the `plan` value from the second response.

```sh
fleet update --agents --apply --plan PLAN_ID --when-idle --json
```

`--when-idle` requires `--agents` and `--plan`. If a worker is busy, the command exits with an error. Check again later. Use `fleet update --apply --plan PLAN_ID` with the first response for just the client. A changed release or worker list invalidates the plan.

## Read the statistics

1. Open **Settings → Statistics**. Select 24 hours, 7 days or 30 days.
2. Select a machine to compare CPU and RAM over time and inspect failed job exit codes.
3. Compare counts, failures and mean duration by project. Click **Refresh** to read the latest samples.

[![Demo machine utilization and job outcomes](screenshots/statistics.png)](screenshots/statistics-dark.png)

```sh
fleet stats --days 1
fleet stats builder --days 7 --json
fleet stats --days 30 --json
```

The app and CLI read local SQLite data without contacting workers. The daemon samples its existing streams about every 30 seconds and on job changes. Direct mode uses SSH responses already received by the app. With the app closed, only a running daemon with active agent streams can collect new resource samples.

If a worker reports a finish time up to five seconds ahead of the client clock, Fleet counts the result when the client first receives it. A later `fleet wait` or `fleet pull` leaves that time unchanged. Fleet preserves the worker’s timestamps and job duration. A finish time further ahead stays out of the report until the client clock catches up.

| Metric | Interpretation |
| --- | --- |
| CPU, RAM, disk | Mean utilization over available samples. An empty bar represents missing data. |
| Idle | Share of samples without running or starting Fleet jobs. Other processes may still be busy. |
| Daemon stream | Observed monitoring bytes in both directions. Excludes rsync project and artifact traffic. |
| Failed | Completed jobs with nonzero exit codes. The CLI labels this column `NONZERO`. |
| Average duration | Mean duration of observed completions, including failures. |

The CLI report splits nonzero exits by code. `analytics.exit_codes` lists each code with its count. `analytics.exit_groups` sums them by shell convention.

| Group | Codes | Usual meaning |
| --- | --- | --- |
| `command` | 1–125 | The command reported its own result, such as failed tests. |
| `not_runnable` | 126–127 | The shell could not execute or find the command. |
| `signal` | 129–192 | A signal stopped the command. For example, 143 is SIGTERM. |
| `other` | all other nonzero codes | No convention applies. This group includes 128. |

A code does not prove the cause, because a command can return any of these codes itself. The groups add up to `analytics.failed`. Setup failures and timeouts stay in their own counters.

`analytics.host_choices` counts accepted launches per worker by who picked the worker. `auto` means Fleet picked it. `named` means the request named it with `--host`. Launches from older clients have no record, so compare the sum with `analytics.accepted`.

The report includes only jobs this client observed. A reading includes up to 12 recent results. Longer gaps can leave jobs out. Fleet deduplicates results by worker, job ID and completion time.

The database defaults to `~/.local/state/fleet/daemon/v1-*.sqlite3`. Each catalog and SSH executable path has a separate database. It stores a hash of the worker name and SSH target, resource measurements, job IDs, project names, completion times, durations and exit codes. It excludes commands, log contents and plaintext SSH destinations. On writes, Fleet rolls minute samples older than 48 hours into hourly summaries and prunes data over 30 days old once per hour.

On a local Linux disk, recent records stay in a second file, `v1-*.sqlite3-wal`, until it reaches about 2 MB. Fleet also creates `v1-*.sqlite3-shm`. Copy, move or delete all three files together while no Fleet process runs. A stopped process loses no records. A power loss can drop the newest ones, but the database stays valid. On macOS and on network file systems, Fleet uses only the main file.

### Job analytics

Open **Settings → Statistics → Analytics**, pick a period and click **Refresh** to reread the local report.

#### Forecast accuracy

[![Forecast accuracy and measured times for Auto and Recommended](screenshots/statistics-analytics.png)](screenshots/statistics-analytics-dark.png)

In Fleet 0.35.0+, **Forecast accuracy** compares [successful runs and saved forecasts](#forecast-and-result). Choose a period covering launch and completion. In the example, 42 of 50 runs (84%) fell within the forecast range, allowing one second at each end. The median absolute error was 1.24 seconds, measured without that allowance. Of the eight runs outside the extended range, three had large errors. Each missed the forecast by at least 5 seconds and at least 20%.

**Auto and Recommended** appears only for [matched pairs](operations.md#compare-worker-choices). In the example, Auto was faster in three pairs and the recommended worker in seven. The two other pairs differed by at most one second. The median difference of +3.4 seconds means Auto took longer. This comparison alone cannot establish savings.

#### Job counts and timings

Use the worker name and job ID returned by `fleet run --bg --json` for an individual job.

```sh
fleet stats --days 1 --json
fleet stats --days 7 --compare
fleet stats builder --job JOB_ID --days 7 --json
```

- **Accepted** counts confirmed submissions among local `fleet run` requests. Each request counts once across retries. Previews and `exec` are excluded. Filtered reports omit requests with no selected worker.
- **Waited** counts requests that paused before retrying. The mean includes zero waits. A constraint is the last observed obstacle to admission. The job may still have started.
- **Compute time** sums completed job durations. Busy time merges overlapping intervals inside the selected window. Peak concurrency uses the same intervals with one-second precision. Two concurrent one-minute jobs contribute two minutes of compute and one busy minute.
- **Idle and full** counts minutes with one idle worker and another with all slots occupied or the entire worker reserved. Samples may come from different seconds. A free worker may lack a required capability.
- **Success** means exit code zero. A test failure can occur on a healthy worker. The agent table counts local submissions separately from observed completions.
- **P95** is the smallest observed duration covering at least 95% of samples. Check sample counts before comparing phases. Remote runtime includes setup. Dashes and `null` mark missing observations. Only the first verified download counts toward bytes and transfer time.

Each submission's entire wait counts toward its last known constraint. New records distinguish a named resource (`resource`), a whole-worker reservation (`exclusive`) and full slots (`slots_full`). Legacy `slots` records cannot distinguish those causes. Reservations by source count completed jobs and their total runtime once per job, even when a job holds multiple resources. The report shows the number of jobs with known reservation status. The local statistics database retains the reservation type. Resource names appear in job metadata and worker history.

Use `--compare` with `--days 1` or `--days 7` for two adjacent periods. JSON contains both the `previous` and `current` reports. Check the observed minutes and sample counts before comparing. Filtered reports omit requests for which Fleet never selected a worker.

With the local monitor running, use `fleet stats --days 7 --compare --schedule --json` to save a single fleet-wide text report in one week. The response includes the Unix timestamp `due`, future report path `output` and request path `pending`. Remove only the pending file to cancel. Each catalog and SSH program can have one pending report. A sleeping Mac can save the report when monitoring resumes, using the original time boundary. This does not enable login items.

The CLI records submissions, results from `wait` and verified `pull` downloads even with the daemon off. Monitoring collects other background completions. Repeated observations of the same job count once.

The local database also stores caller categories, constraints, phase durations and downloaded byte counts. The new metrics exclude commands, program output, environment variables and session IDs. Earlier jobs may have an unknown caller.

**Remote runs** shows mean wait, sync and remote runtime for the same successful jobs (`analytics.offload`). Each needs one accepted launch with measured sync and submission, and one result on the same worker in the period. `joined_requests` counts observed attachments via `--join` separately, even if a caller later detaches. Older clients did not record attachments. A stopped job can lead to a separate launch.

### Submission time by worker

1. Open **Settings → Statistics → Submission**. Select a period.
2. Choose **Agent**, **Script** or **Unknown method**. Fleet initially selects the group with the most samples across all workers. It repeats this choice when you change the period.
3. Check the sample count next to each method. The chart and the **No samples** and **Small sample** labels refer to the selected method. The totals and the per-worker counts for **Excluded**, **Missing timings** and **Unconfirmed** cover all methods.

[![Median and P95 submission times by worker](screenshots/worker-performance.png)](screenshots/worker-performance-dark.png)

All workers share one scale in milliseconds. The blue bar shows the median submission time once the worker has at least five samples. With at least 20 samples, the line extends to P95. At least 95% of measured submissions took that long or less. **Gap** is P95 minus the median. A dash means there is too little data.

The chart is available only in the app. **Accepted** counts confirmed launches from this Mac. **Unknown method** includes accepted launches with a recorded time (`submit_ms`) but no recorded method. These samples contribute to that group’s statistics.

| Counter | Why the launch has no sample on the chart |
| --- | --- |
| Excluded | The client recorded a constraint during selection or submission, mixed methods or a repeated job ID on the same worker within the period. |
| Missing timings | The launch was accepted and passed the filters, but the client did not record submission time. |
| Unconfirmed | The client received no confirmation. Fleet counts these submissions separately from accepted launches. The job may already be running. |

Submission includes request preparation and the SSH exchange. It excludes queue time, sync and execution. The gap helps assess how consistent submission times were. It does not measure the worker’s computing speed.

### Inspect one run

1. Open **Settings → Statistics → Compare → One run**. Select a period that includes the launch.
2. Click a recent job or enter the `host` and `job_id` from the launch reply. For manual entry, click **Show** or press Enter.

[![Recorded phases and submission details for one job](screenshots/statistics-submission.png)](screenshots/statistics-submission-dark.png)

No local timing is needed. You can inspect a failed job. Fleet uses the recorded reason to distinguish a setup failure from a job timeout. If Fleet has yet to record a result, enter the worker and job ID manually.

When no forecast comparison is available, **Job timings** lists all six phases. **On worker** includes setup. A dash means no data, so check the period and the computer used to submit the job.

All three comparison modes show **Submission** when [`submit_details`](commands.md#job-submission-timings) is available. Check the submission method and request size in bytes. **Request preparation** and **SSH exchange** add up to the submission time. These measurements can include earlier attempts, including those on other workers. **After sync** shows a pause outside that sum. When only one of two jobs has submission details, the other row shows dashes.

#### Forecast and result

When a comparison is available in **One run**, **Forecast and result** replaces **Job timings**. It compares the estimate saved at launch with the measured phases. A bar to the right of zero means the phase took longer than expected. A bar to the left means it finished sooner.

[![Forecast and measured times for one successful job](screenshots/forecast-result.png)](screenshots/forecast-result-dark.png)

Here the phases took 104.32 seconds against a forecast of 98 seconds. The difference is +6.32 seconds (+6.4%). Submission accounted for the largest overrun at +4.22 seconds. The total excludes downloads and the pause after sync. The stage medians can add up to a different value from the [total estimate](operations.md#estimate-time-by-worker).

Fleet records worker time in whole seconds. For **On worker** and **Phase sum**, a difference of up to one second in either direction appears in a neutral color. For totals in that range Fleet also hides the percentage. **Largest overrun** ignores worker overruns of a second or less. Other phases still count even if they ran just a few milliseconds over. The CLI retains the differences and percentage in [`forecast_result`](commands.md#check-a-forecast).

On the submitting computer, choose a period covering both launch and completion. Fleet needs matching timings and exactly one launch and one successful result for that worker and ID in the last 30 days. A recorded constraint or mixed submission method prevents a comparison. If a preview used [older records](operations.md#estimate-time-by-worker), Fleet may still lack the three indexed runs needed to save a forecast at launch.

### Slower than usual

In **Statistics → Compare**, the **Slower than usual** card flags the phase that took the most extra time. Compare its duration with the median. Check how many similar runs Fleet found. The card does not diagnose the cause.

[![Delayed phase alongside its usual duration](screenshots/launch-delay.png)](screenshots/launch-delay-dark.png)

Fleet checks only the worker’s 12 most recent jobs, including the selected successful run. **Each phase** needs measurements from at least five similar successful runs in the selected period. Those runs must have finished before the selected job started.

Fleet matches the command, `caller`, project, branch, Git worktree and working directory. It skips commands of 300 characters or more. For isolated copies, Fleet can match the source folder and relative working directory across different job folders. The CPU count (`cpus`), reservations, timeout, change capture and presence of a setup timing must also match.

Fleet compares the source, cache setting and whether to keep the copy in `comparison_settings`. It omits this field for shared syncs and for profiles that use `env`, `resource_env`, `setup` or `images`, among other cases. If only one record has this field, the runs do not match. If both lack it, Fleet treats them as a match on this criterion and can miss a change to `--cache`.

| Phase | Which measurements qualify | Minimum increase over the median |
| --- | --- | --- |
| Worker selection or wait | Both runs must have the same recorded selection method. Missing selection records do not affect other phases. | 1 second |
| Sync | Fleet compares recorded sync times independently of the submission method. | 1 second |
| Pause after sync, request preparation or SSH exchange | Both runs used the same method (agent or script). Both have a sync timing or neither does. Request sizes differ by at most 25% of the smaller size. | 1 second |
| Worker setup or execution excluding setup | A unique successful result in the local database can qualify even if another client launched the job. Without setup timings, Fleet compares total worker time. | 5 seconds |

If a run has a recorded constraint (`pressure`), only wait and the phases on the worker remain eligible. Fleet does not compare downloads.

The phase must also take at least twice as long as its median. Its increase must be **strictly greater than** three times the median absolute deviation, a measure of how much earlier timings varied. If the comparison is incomplete and no phase meets all three thresholds, **One run** shows **Not enough similar runs**.

### Compare one job

Time the same successful command locally, including setup. Use equivalent inputs and cache state. Fleet uses your measurement for this comparison only.

1. In Fleet Next Live 0.29.0+, open **Settings → Statistics → Compare**. Choose **This Mac** if the app offers a choice. Select a period that covers the launch and completion (24 hours, 7 days or 30 days).
2. Select a recent job or enter the exact `host` and `job_id` from the launch.
3. Enter the local duration in whole seconds greater than zero. Click **Compare** or press Enter.

[![One remote job compared with a timed local run](screenshots/statistics-savings.png)](screenshots/statistics-savings-dark.png)

For the same comparison in the terminal, replace `builder`, `JOB_ID` and `120` with the worker, job ID and measured local seconds.

```sh
fleet stats builder --job JOB_ID --days 7 --local-seconds 120 --json
```

| Result | How to read it |
| --- | --- |
| Execution difference (`execution_delta_s`) | Local seconds minus remote execution seconds, including setup. This excludes waiting and transfers. |
| Estimated remote total (`observed_total_ms`) | Execution plus overhead for selection, waiting, sync and submission. Fleet includes the first verified download if recorded. |
| Estimated savings (`estimated_savings_ms`) | Local milliseconds minus the estimated remote total. Positive means time saved, zero means a tie and negative means the remote job took longer. |

For example, a 120-second local run and a 90-second remote execution with 10 seconds of overhead give an estimated saving of 20 seconds. Submission can overlap execution. The estimate excludes gaps between commands and unobserved transfers.

Fleet needs one accepted launch with `--sync`, one successful result and timings for all required phases in the period. If the total is missing, the execution difference alone cannot establish savings. The estimate stays `null`. Fleet never adds estimates across jobs.

### Compare two workers

Compare two successful runs of the same command on different workers. Check that both jobs used the same input files, setup and cache state.

1. Open **Settings → Statistics → Compare → Two workers**. Choose a period that covers both launches and both completions.
2. Click **A** next to one recent job and **B** next to the other. You can also enter each worker name and job ID from the launch replies.
3. Click **Compare** or press Enter.

[![Phase durations and totals for jobs on two workers](screenshots/statistics-workers.png)](screenshots/statistics-workers-dark.png)

The difference is **B − A**. If A took 90 seconds and B took 75 seconds, the difference is −15 seconds. B was faster by 15 seconds.

```text
selection + wait + sync + submission + execution = through execution
through execution + first verified download      = including first download
```

Execution includes setup. Submission can overlap execution, so the sum is an estimate. Fleet excludes the delay before you request a download.

Each total requires one confirmed `--sync` launch and one successful result for that job. A dash means a measurement is missing. Fleet shows a difference only when both values are available for the same row. If only one job has a recorded download, compare **Through execution**.
