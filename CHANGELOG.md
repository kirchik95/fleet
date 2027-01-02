# Fleet changelog

[Русский](CHANGELOG.ru.md) · [Compare versions on the website](https://kirchik95.github.io/fleet/changelog/?lang=en) · [Update Fleet](docs/fleet-settings.md)

## [v0.37.0](https://github.com/kirchik95/fleet/releases/tag/v0.37.0) · 2027-01-02

### Safe clicks in a changing list, faster project images

- If the list changed while you pressed **Stop** next to a temporary container, the app could stop another container without a confirmation. Now a click acts only on the container or job you pressed. The same fix covers the cleanup of old containers, the buttons for jobs and logs, the map and the menu bar.
- **Run again** in the history always starts the job you pressed, even if a new job appears above it at that moment. The History tab also builds only the visible rows. With 600 jobs a redraw took 0.8 ms instead of 10.
- While a job runs, the map redraws only its moving markers. With seven workers this takes about a quarter of the CPU time. The map also shows the answer of each worker at once and does not wait for the slowest one.
- A job with a project image starts faster if the image has many input files. With 500 files the check took 35 ms instead of 627 on a Mac. If Fleet cannot read an input file, or its name has a line break, the job stops. Before, Fleet could skip the file and use an old image.
- `fleet clean` measures the directories of a worker in parallel, about twice as fast. If a part of the answer is lost or the scan takes longer than 40 seconds, the worker appears in `unchecked`.
- A worker without the agent needs less time for the checksums of small results. With 500 files it took 37 ms instead of 1.6 seconds.
- `fleet stats` shows an empty report while the first statistics are written. Before, it could stop with "no such table".

[Compare with v0.36.1](https://github.com/kirchik95/fleet/compare/v0.36.1...v0.37.0) · [#170](https://github.com/kirchik95/fleet/pull/170) · [#173](https://github.com/kirchik95/fleet/pull/173) · [#174](https://github.com/kirchik95/fleet/pull/174) · [#176](https://github.com/kirchik95/fleet/pull/176) · [#178](https://github.com/kirchik95/fleet/pull/178) · [#184](https://github.com/kirchik95/fleet/pull/184) · [#191](https://github.com/kirchik95/fleet/pull/191)

## [v0.36.1](https://github.com/kirchik95/fleet/releases/tag/v0.36.1) · 2027-01-02

### Faster job lookup and cleanup, no long wait after a lost connection

- `fleet logs JOB_ID`, `fleet wait JOB_ID` and other commands without a worker find a job faster in a long local history. With 7,500 records the lookup took 8 ms instead of 14, with one million records 9 ms instead of 808.
- If a worker stops answering while Fleet copies files, the copy fails after about a minute. Before, Fleet waited up to an hour.
- `fleet gc` measures old logs, results and artifacts in groups. In our tests the report was 6 to 21 times faster.
- `fleet gc` skips names with a line break. Before, a part of such a name could look like the path of another item, and the cleanup could remove a recent directory.
- `fleet pull` handles thousands of small files about 1.2 times faster.
- `fleet run --sync --isolated` and `fleet sync --isolated` take another name if the directory of the copy already exists. Before, the command stopped with "Directory already exists".
- The guide to jobs has a new section, "Commands during a copy". It describes a separate SSH connection, so that a large copy over a slow link does not hold up other commands.

[Compare with v0.36.0](https://github.com/kirchik95/fleet/compare/v0.36.0...v0.36.1) · [#168](https://github.com/kirchik95/fleet/pull/168) · [#169](https://github.com/kirchik95/fleet/pull/169) · [#179](https://github.com/kirchik95/fleet/pull/179) · [#181](https://github.com/kirchik95/fleet/pull/181) · [#182](https://github.com/kirchik95/fleet/pull/182) · [#190](https://github.com/kirchik95/fleet/pull/190)

## [v0.36.0](https://github.com/kirchik95/fleet/releases/tag/v0.36.0) · 2026-12-31

### Quick answers when a worker is down, faster copies of commits

- With the local daemon running, `fleet status`, `fleet jobs`, the app and the MCP server show an unreachable worker at once, with the reason and the time of the last attempt. Before, each command waited 5 seconds or more for it.
- `fleet logs JOB_ID`, `fleet wait JOB_ID` and `fleet pull JOB_ID` find a finished job faster when another worker is down.
- `fleet kill JOB_ID` without a worker needs an answer from every worker if the job is not in the local history. If one stays silent, Fleet stops nothing and prints the exact command. This prevents it from stopping another job with the same ID.
- `fleet run --sync --isolated --ref` and `fleet sync --isolated --ref` send only the files that differ from the base copy on the worker. On a local network this is 3 to 9 times faster for a repository with 685 files. The worker compares the finished copy with the commit. If they differ, Fleet sends the whole commit.
- On macOS workers, agent 0.36.0 copies the project base faster than `cp`. An isolated sync of 12,000 files became 3 to 5 times faster. Update the agent on these workers.
- `fleet sync --dry-run --delete` on macOS 15 no longer counts a deleted folder with files as a file of its own.

[Compare with v0.35.1](https://github.com/kirchik95/fleet/compare/v0.35.1...v0.36.0) · [#172](https://github.com/kirchik95/fleet/pull/172) · [#180](https://github.com/kirchik95/fleet/pull/180) · [#186](https://github.com/kirchik95/fleet/pull/186) · [#189](https://github.com/kirchik95/fleet/pull/189)

## [v0.35.1](https://github.com/kirchik95/fleet/releases/tag/v0.35.1) · 2026-12-30

### Fixes for file copies and large pools

- `fleet sync DIR HOST --ref` compares file contents when the directory already exists on the worker. Before, a file could stay old if two commits had the same time and the file kept its size.
- If the SSH connection breaks while Fleet sends a list of files, the worker discards the incomplete list. Your uncommitted files no longer reach the copy of a later job, and a shared copy keeps the files it needs.
- The local daemon keeps running when it is out of file descriptors. With more than 64 workers, `fleet status` no longer falls back to a separate SSH connection for some of them.
- Clients that connect to the daemon and send nothing no longer block other commands. Workers that are off take no place in the connection limit.

[Compare with v0.35.0](https://github.com/kirchik95/fleet/compare/v0.35.0...v0.35.1) · [#171](https://github.com/kirchik95/fleet/pull/171) · [#188](https://github.com/kirchik95/fleet/pull/188)

## [v0.35.0](https://github.com/kirchik95/fleet/releases/tag/v0.35.0) · 2026-12-29

### Forecast confidence and accuracy

- New Task and `fleet predict` show confidence for each estimate. More comparable runs and a narrower range of times increase confidence. Auto still chooses the worker as before.
- Fleet can adjust the estimated sync time after a sustained change in transfer speed. For jobs that use the Cargo cache or container images, Fleet compares runs with matching cache signals.
- Open Statistics → Analytics or run `fleet stats` to see the median absolute error and how often the result fell within the forecast range.
- Compare Auto with recommendations you accepted. Fleet pairs comparable runs on different workers up to 24 hours apart. The results describe past runs and cannot guarantee a saving.
- If another process locks the statistics database during a background launch, Fleet returns the job ID and retries the local write once. Fleet does not resubmit the command.

[Compare with v0.34.0](https://github.com/kirchik95/fleet/compare/v0.34.0...v0.35.0)

## [v0.34.0](https://github.com/kirchik95/fleet/releases/tag/v0.34.0) · 2026-12-29

### Compare the estimated time on available workers

- Open New Task, choose Auto and check the worker selection. Fleet shows the median time, observed range and number of comparable runs on each worker.
- View both workers on the map. A recommendation needs at least three comparable successful runs per worker and a possible gain of at least five seconds and 20%. Automatic selection stays the same.
- Run `fleet predict --sync --isolated -- cargo test` to see the estimates without copying the project, reserving a worker or starting the tests.
- Open Statistics → Compare → One run to compare the saved estimate with the result. Check which phase took longer than expected.
- Fleet accounts for small differences between worker and client clocks. Older clients can still open their saved drafts after you save a recommendation in the queue.

[Compare with v0.33.0](https://github.com/kirchik95/fleet/compare/v0.33.0...v0.34.0)

## [v0.33.0](https://github.com/kirchik95/fleet/releases/tag/v0.33.0) · 2026-12-29

### Easier first steps and clear SSH errors

- Add a worker without the app. `fleet hosts add linux-box --name builder` checks the machine over SSH and writes it to the list. It refuses a machine without Bash, because jobs hang there.
- See why SSH failed and what to do next: an unknown or changed key, a refused login, a wrong address or no answer.
- A job that never reached the worker is no longer reported as an unconfirmed launch. In JSON, such a reply has no `job_id` and no `unconfirmed`.
- A new CLI-only install no longer creates two made-up machines. Fleet names the command that adds the first one.
- Read [what a job can access](https://kirchik95.github.io/fleet/docs/infrastructure/#what-a-job-can-access) on a worker. The guide also covers the first SSH connection.

[Compare with v0.32.0](https://github.com/kirchik95/fleet/compare/v0.32.0...v0.33.0) · [#132](https://github.com/kirchik95/fleet/pull/132)

## [v0.32.0](https://github.com/kirchik95/fleet/releases/tag/v0.32.0) · 2026-12-29

### Launch timings, worker charts and faster repeat syncs

- Open Statistics → Compare → One run to inspect a job without a local benchmark. See request preparation, SSH time, request size and the gap after sync.
- Compare workers by submission method in Statistics → Submission. The chart shows the median after five samples and P95 after twenty.
- See which phase took longer than usual, how long it normally takes and how many similar jobs Fleet found in recent history.
- Reuse up to 16 restored Git files in isolated syncs on the same worker and commit. Fleet checks contents and permissions before skipping a transfer.

[Compare with v0.31.1](https://github.com/kirchik95/fleet/compare/v0.31.1...v0.32.0) · [#127](https://github.com/kirchik95/fleet/pull/127) · [#128](https://github.com/kirchik95/fleet/pull/128) · [#129](https://github.com/kirchik95/fleet/pull/129) · [#130](https://github.com/kirchik95/fleet/pull/130) · [#131](https://github.com/kirchik95/fleet/pull/131)

## [v0.31.1](https://github.com/kirchik95/fleet/releases/tag/v0.31.1) · 2026-12-29

### Exclusive jobs and submission timing

- For eligible `--exclusive` jobs, Fleet sends job parameters to a matching agent. It checks the installed executable as well as the running monitor. Older workers still receive the full launch script.
- Fleet retries with the full script only if the worker explicitly declines the compact request before launch. If the acknowledgement is lost, check the job by host and job ID before starting another copy.
- Use `fleet stats HOST --job JOB_ID --json` to see how much time Fleet spent preparing and sending a new job over SSH. `submit_details` also reports the transfer mode and request size.
- The benchmark checks each worker and workload separately. A control run with the same client helps distinguish timing variation from a regression.

[Compare with v0.31.0](https://github.com/kirchik95/fleet/compare/v0.31.0...v0.31.1) · [#121](https://github.com/kirchik95/fleet/pull/121) · [#122](https://github.com/kirchik95/fleet/pull/122) · [#123](https://github.com/kirchik95/fleet/pull/123) · [#124](https://github.com/kirchik95/fleet/pull/124) · [#125](https://github.com/kirchik95/fleet/pull/125) · [Launch measurements](https://github.com/kirchik95/fleet/blob/v0.31.1/docs/experiments/launch-results.md)

## [v0.31.0](https://github.com/kirchik95/fleet/releases/tag/v0.31.0) · 2026-12-29

### Reuse a matching Git base while preparing an isolated copy

- For eligible `--sync --isolated` runs, Fleet copies a matching Git base while creating the job directory. This can save one SSH call.
- Fleet checks local changes again before transfer. If the Git commit keeps changing during the check, let Git finish and retry.
- Check `sync.duration_s` in `fleet run --sync --bg --json` for total sync time. Fleet only reports `sync.base_hit` and `sync.base_applied_in_prepare` when true.
- The default worker selection rules stay the same.
- Existing worker agents can finish running jobs. No changes to settings or cache are required.

[Compare with v0.30.0](https://github.com/kirchik95/fleet/compare/v0.30.0...v0.31.0) · [#116](https://github.com/kirchik95/fleet/pull/116) · [#117](https://github.com/kirchik95/fleet/pull/117) · [#118](https://github.com/kirchik95/fleet/pull/118) · [#119](https://github.com/kirchik95/fleet/pull/119) · [#120](https://github.com/kirchik95/fleet/pull/120) · [Measurements on four Macs](https://github.com/kirchik95/fleet/blob/v0.31.0/docs/experiments/sync-results.md)

## [v0.30.0](https://github.com/kirchik95/fleet/releases/tag/v0.30.0) · 2026-12-28

### Check a worker choice before launch and compare two jobs

- Preview automatic selection in New task. See which worker Fleet would use and why other workers did not qualify. Enable recent timings explicitly to consider comparable runs.
- In Statistics, select two successful runs of the same workload. Compare time spent waiting, syncing, starting and executing. A missing phase stays unknown.
- Search, edit or duplicate a saved template without running its command. Filter job history by project, worker, caller and outcome.
- When quitting Fleet with ⌘Q, save waiting requests without their commands. Enter the command again and confirm before resubmitting. Reopening the app starts no jobs.
- Update the application and CLI together. Existing worker agents can continue to serve running jobs.

[Compare with v0.29.0](https://github.com/kirchik95/fleet/compare/v0.29.0...v0.30.0) · [#108](https://github.com/kirchik95/fleet/pull/108) · [#109](https://github.com/kirchik95/fleet/pull/109) · [#110](https://github.com/kirchik95/fleet/pull/110) · [#111](https://github.com/kirchik95/fleet/pull/111) · [#112](https://github.com/kirchik95/fleet/pull/112) · [#113](https://github.com/kirchik95/fleet/pull/113) · [#114](https://github.com/kirchik95/fleet/pull/114) · [#115](https://github.com/kirchik95/fleet/pull/115)

## [v0.29.0](https://github.com/kirchik95/fleet/releases/tag/v0.29.0) · 2026-12-28

### Compare a job with local time and reuse launch settings

- Open Statistics → Compare, enter a job ID and the time it took locally. The estimate uses the recorded phases of one successful run. If a phase is missing, Fleet leaves the net estimate blank.
- Run `fleet templates` to list names. Start a job with `fleet run --template NAME -- COMMAND`. Explicit options override saved defaults. You always supply the command.
- Add `--prefer-measured` to an automatic run to consider comparable worker times. Fleet checks availability and requirements first. Without the flag, selection is unchanged.
- Reproduce the two-worker comparison with the paired sample. The observations describe one workload, without changing default weights.
- The shared `remote-hosts` skill covers the new flags and older clients. Your local rules stay in `LOCAL.md`.

[Compare with v0.28.0](https://github.com/kirchik95/fleet/compare/v0.28.0...v0.29.0) · [#104](https://github.com/kirchik95/fleet/pull/104) · [#105](https://github.com/kirchik95/fleet/pull/105) · [#106](https://github.com/kirchik95/fleet/pull/106) · [#107](https://github.com/kirchik95/fleet/pull/107)

## [v0.28.0](https://github.com/kirchik95/fleet/releases/tag/v0.28.0) · 2026-12-28

### Command palette, map activity and job progress

- Press **⇧⌘P** to find Fleet actions by name in English or Russian. Use the arrow keys to select an action and Enter to open it. **⌘K** still opens cleanup.
- The map shows launch activity, file transfers and confirmed job results. With Reduce Motion on, labels and arrows stay visible without animation.
- Fleet asks before you quit with pending requests from this app. Closing the window keeps the queue. Quitting leaves running jobs and requests from the terminal alone.
- Job cards show elapsed time and an estimate when comparable runs are available. The bar compares elapsed time with typical duration. It does not measure work completed.
- The **Tests** button counts finished suites. Open the summary for outcomes and time estimates for running suites.
- Select **2 workers** in the browser demo to follow two suites and retry the one that fails. The demo never connects to your machines.

[Compare with v0.27.0](https://github.com/kirchik95/fleet/compare/v0.27.0...v0.28.0) · [#98](https://github.com/kirchik95/fleet/pull/98) · [#99](https://github.com/kirchik95/fleet/pull/99) · [#100](https://github.com/kirchik95/fleet/pull/100) · [#101](https://github.com/kirchik95/fleet/pull/101) · [#102](https://github.com/kirchik95/fleet/pull/102) · [#103](https://github.com/kirchik95/fleet/pull/103)

## [v0.27.0](https://github.com/kirchik95/fleet/releases/tag/v0.27.0) · 2026-12-28

### Background tests, selective retries and task templates

- Use `fleet test --bg --json` to launch independent suites on separate workers. Fleet returns once submissions finish. A successful response means the workers accepted the jobs. Use `fleet wait HOST JOB_ID --json` to check each outcome.
- If one submission fails, check the other rows in `targets`. Keep every returned worker and job ID. Use `fleet pull HOST JOB_ID` for the files. The foreground mode still supports `--pull`.
- Open **Tests** in the Mac app to preview the worker assignments, start the suites and track each job. Click a job ID to copy its wait command.
- Click **Retry failed** to review and rerun only suites with confirmed command failures. Fleet copies current project files and keeps the other results.
- Open **New task → Templates** to reuse a named form without launching it. Fleet saves up to 32 templates on this Mac. Commands are excluded by default. Remove secrets before opting in to plain-text storage.
- The shared **remote-hosts** guide now covers background test runs, partial submissions and older clients. Updates preserve your local rules.

[Compare with v0.26.0](https://github.com/kirchik95/fleet/compare/v0.26.0...v0.27.0) · [#92](https://github.com/kirchik95/fleet/pull/92) · [#93](https://github.com/kirchik95/fleet/pull/93) · [#94](https://github.com/kirchik95/fleet/pull/94) · [#95](https://github.com/kirchik95/fleet/pull/95) · [#96](https://github.com/kirchik95/fleet/pull/96) · [#97](https://github.com/kirchik95/fleet/pull/97)

## [v0.26.0](https://github.com/kirchik95/fleet/releases/tag/v0.26.0) · 2026-12-28

### Parallel test suites, a local queue and job time estimates

**Tests and the queue**

- Use `fleet test` with one `--target` per independent suite. Fleet selects a different SSH address for each suite and runs them in parallel in separate project copies. Preview the plan with `--dry-run`. The JSON report lists `host` and `job_id` for each suite that started.
- `fleet run --queue` waits up to 600 seconds for capacity by default. Choose `high`, `normal` or `low` with `--priority` or in **New task**. Use `fleet queue --json` to find a waiting request and `fleet queue cancel ID` to cancel it. The queue is local to this computer.
- On the worker map, Fleet counts requests for specific workers separately from those awaiting automatic selection. Click **Queue** to review or cancel waiting requests. Waiting requests do not occupy job slots.

**Mac app**

- Click **Run again** in **History** to repeat a completed job. The app remembers up to 64 confirmed launches from the current session. If sync is enabled, Fleet copies your current files.
- The active job card estimates time remaining from at least three comparable successful runs on the same worker in the past 30 days. Fleet hides the estimate if durations vary too much or the working directory is unknown.
- Turn on **Machine back online** in **Settings → Notifications** for an alert when a worker responds again after a failed check. This option is off by default. Fleet keeps your **Task completion** preference.
- A fresh install with `--app` lets you check SSH and save your first worker without installing an agent. The installer skips sample workers and keeps any existing catalog.

[Compare with v0.25.0](https://github.com/kirchik95/fleet/compare/v0.25.0...v0.26.0) · [#83](https://github.com/kirchik95/fleet/pull/83) · [#84](https://github.com/kirchik95/fleet/pull/84) · [#85](https://github.com/kirchik95/fleet/pull/85) · [#86](https://github.com/kirchik95/fleet/pull/86) · [#87](https://github.com/kirchik95/fleet/pull/87) · [#88](https://github.com/kirchik95/fleet/pull/88) · [#89](https://github.com/kirchik95/fleet/pull/89)

## [v0.25.0](https://github.com/kirchik95/fleet/releases/tag/v0.25.0) · 2026-12-28

### Test summaries, worker groups and project access

**Tests and diagnostics**

- Final `fleet run --json` and `fleet wait --json` results can include a test summary from Cargo, pytest, Jest or verbose `go test` output. `tests.no_tests=true` means no tests ran. If `tests` is absent, the counts are unknown.
- The app shows test counts above the log and in notifications if you enable them. Click a failed test to see its output.
- The app and CLI explain failures and suggest what to check next. Fleet tells you whether the wait or the job itself timed out.
- With an older monitoring agent, Fleet can read test counts from the log even with `--tail 0`. The CLI still hides the log lines.

**Workers and projects**

- You can limit which project directories Fleet copies to each worker. Use `--group` to choose a group of workers and `--fallback-group` to allow a second one. The app explains the automatic choice.
- Refreshing the machine list lets an ongoing project folder check finish.
- `fleet forward HOST JOB_ID PORT` and **Open in browser** connect to a running job’s service through an SSH tunnel available only on this computer.
- With worker agent 0.25.0, `fleet run --sync --isolated --capture-changes` saves source changes for review. Download them with `fleet pull`. Your local files stay untouched.
- The `fleet mcp --project DIR` server is off by default. It gives AI agents read-only access to worker status, jobs and test results for one project. Log tails require `--logs`.

**Job results and statistics**

- On slow SSH connections, Fleet keeps the exit code and requested log lines even if the full test log takes too long to download. A later file verification error no longer hides a timeout in older job reports.
- If `fleet kill` interrupts the worker as it saves the exit code, Fleet reports `143`. A later stop during child process cleanup preserves the completed command’s exit code and outcome.
- Statistics show wait, sync and execution times for successful jobs with `--sync`. Fleet counts attachments via `--join` separately. Use `--local-seconds` with a measured local runtime to estimate savings for one job.
- Fleet excludes stopped jobs from time saved, even when the command exits with `0`.
- Two experiments in `docs/experiments/` compare worker selection methods on synthetic data and measure how long Fleet’s tests take on one Mac and on two.

**Website and documentation**

- The website lets you choose an app screen and jump from a test summary to the error message. The README opens with a first run and commands to find the job again.

[Compare with v0.24.0](https://github.com/kirchik95/fleet/compare/v0.24.0...v0.25.0) · [#71](https://github.com/kirchik95/fleet/pull/71) · [#72](https://github.com/kirchik95/fleet/pull/72) · [#73](https://github.com/kirchik95/fleet/pull/73) · [#74](https://github.com/kirchik95/fleet/pull/74) · [#75](https://github.com/kirchik95/fleet/pull/75) · [#76](https://github.com/kirchik95/fleet/pull/76) · [#77](https://github.com/kirchik95/fleet/pull/77) · [#78](https://github.com/kirchik95/fleet/pull/78) · [#79](https://github.com/kirchik95/fleet/pull/79) · [#80](https://github.com/kirchik95/fleet/pull/80) · [#81](https://github.com/kirchik95/fleet/pull/81) · [#82](https://github.com/kirchik95/fleet/pull/82)

## [v0.24.0](https://github.com/kirchik95/fleet/releases/tag/v0.24.0) · 2026-12-28

### Machine search, settings in groups and fixes in the app and the CLI

**App**

- **⌘F** searches the machines. The search works together with the status filters.
- The settings have a sidebar. Rex has its own section **Integrations**. The form for a new machine hides rare fields under **Advanced**.
- You can drag the edge of the log panel to resize it. The map animates active connections and respects **Reduce Motion**.
- **History** lists all jobs of a machine. Before, it stopped at 20. The map shows the end time of older jobs.
- One failed poll no longer replaces the log that you opened. A silent job shows that Fleet waits for output.
- A failed operation shows a message even after its panel closed. The SSH and Rex buttons say why Terminal did not open.
- The menu bar panel opens on the display with the clicked icon.

**CLI and workers**

- `fleet wait` can read the result of every stopped job. Before, `fleet kill` could rarely leave a result without an exit code, and `wait` then failed on that job.
- `fleet sync --dry-run --delete` lists the files that it would delete. JSON has the fields `delete` and `delete_count`.
- `fleet clean` reports every Mutagen problem and still checks the workers if Mutagen does not answer.
- `fleet gc` has 15 minutes for a long cleanup instead of 2.
- `fleet run --join` compares files that Git hides, for example with `skip-worktree`.
- The daemon connects again when you change a worker in the catalog. `fleet daemon stop` no longer fails if the daemon closes the connection first.
- Fleet names an agent as the caller of a job only if that agent runs the command. Before, a setting such as `CODEX_HOME` was enough.
- `fleet status` no longer accepts the undocumented options `--stream` and `--defer-offline`.

[Compare with v0.23.0](https://github.com/kirchik95/fleet/compare/v0.23.0...v0.24.0) · [#63](https://github.com/kirchik95/fleet/pull/63) · [#64](https://github.com/kirchik95/fleet/pull/64) · [#65](https://github.com/kirchik95/fleet/pull/65) · [#66](https://github.com/kirchik95/fleet/pull/66) · [#67](https://github.com/kirchik95/fleet/pull/67) · [#68](https://github.com/kirchik95/fleet/pull/68) · [#69](https://github.com/kirchik95/fleet/pull/69) · [#70](https://github.com/kirchik95/fleet/pull/70)

## [v0.23.0](https://github.com/kirchik95/fleet/releases/tag/v0.23.0) · 2026-12-27

### Switch for Rex and fixes for copies, cleanup and logs

- **Settings → Machines** has the switch **Rex integration**. When it is off, `fleet run --bg` opens no Rex sessions or tabs, also for jobs that agents start. The switch is on by default.
- `sync`, `run --sync` and `pull` work with the rsync of macOS 14. `pull` from a Mac worker also works if your computer has a new GNU rsync.
- `fleet gc` keeps a fresh copy of an old directory and the copy of a running job that works in another directory. A start marker left by an interrupted launch no longer blocks the cleanup.
- `fleet pull` reports an error if a stopped job left files that Fleet could not list, and names their place. Before, it reported success with 0 files.
- A search for a job without a worker name lists the workers that did not answer. Before, the job looked as if it did not exist.
- `fleet logs -f` continues after a lost connection without repeated lines.
- `fleet exec --exclusive` warns that it does not reserve the worker.
- In the app, a finished launch no longer closes another sheet, the form for a new machine forgets the values of the previous one, and messages about updates stay visible. The log does not mark `0 failed` as an error, and a failed stop shows its reason.

[Compare with v0.22.0](https://github.com/kirchik95/fleet/compare/v0.22.0...v0.23.0) · [#54](https://github.com/kirchik95/fleet/pull/54) · [#55](https://github.com/kirchik95/fleet/pull/55) · [#56](https://github.com/kirchik95/fleet/pull/56) · [#57](https://github.com/kirchik95/fleet/pull/57) · [#58](https://github.com/kirchik95/fleet/pull/58) · [#59](https://github.com/kirchik95/fleet/pull/59) · [#60](https://github.com/kirchik95/fleet/pull/60) · [#61](https://github.com/kirchik95/fleet/pull/61)

## [v0.22.0](https://github.com/kirchik95/fleet/releases/tag/v0.22.0) · 2026-12-27

### Hint about a free worker and a mark for stopped jobs

- If you name a busy worker and an equal one is free, Fleet names the free worker and suggests `--host auto`. With `--json` the text is in the `hint` field. Fleet does not move the job itself.
- The result of a job says if `fleet kill` or Ctrl-C ended it: `"stopped": true` in JSON and `(stopped by fleet kill)` in the text. The history of the worker keeps the mark. Before, exit code `137` looked the same for a stop and for a command that the system killed.
- The guide for agents explains both fields and asks for `--need macos` instead of a worker name when any Mac will do.

[Compare with v0.21.1](https://github.com/kirchik95/fleet/compare/v0.21.1...v0.22.0) · [#46](https://github.com/kirchik95/fleet/pull/46) · [#47](https://github.com/kirchik95/fleet/pull/47)

## [v0.21.1](https://github.com/kirchik95/fleet/releases/tag/v0.21.1) · 2026-12-27

### Job history in local time and safer locks on workers

- The app shows the end of a job in the time zone of the Mac. Before, the job history showed UTC.
- Two jobs that start at the same moment no longer share one Yarn cache or build the same image twice. Before, this could happen on workers whose `mkdir` reports success to both, such as Ubuntu 26.04 with uutils. The exclusive lock has the same protection.
- `fleet agent status` no longer fails with `Connection reset by peer` when the agent ends at the same moment.
- Arrows on the map end at the machine that runs a job. Before, the line went on after the arrow.
- The footer of the cleanup window follows the rounded corners of the window.

[Compare with v0.21.0](https://github.com/kirchik95/fleet/compare/v0.21.0...v0.21.1) · [#42](https://github.com/kirchik95/fleet/pull/42) · [#43](https://github.com/kirchik95/fleet/pull/43) · [#44](https://github.com/kirchik95/fleet/pull/44) · [#45](https://github.com/kirchik95/fleet/pull/45)

## [v0.21.0](https://github.com/kirchik95/fleet/releases/tag/v0.21.0) · 2026-12-26

### Jobs end with their command, clearer refusals and machine highlight

- A job ends when its command ends. Fleet stops the background processes that the command left in its process group, also those started with `nohup`. If they must finish, end the command with `wait`. Before, such a process could hold the job and its slot past `--timeout`.
- `fleet run --host auto` returns code `75` with `"status":"busy"` when no worker could take the job and at least one was only busy. Before, it returned `1` for full slots.
- `--wait-lock` prints the reason of the wait, for example full slots. With `--json` and `--quiet` it stays silent. An unknown worker name fails at once.
- `fleet run --join` from a subdirectory compares the content of its files. Before, it could attach to a job with older code. It also ignores a job whose runner is gone.
- A shared copy on a worker loses deleted files with two dots in the name, such as `[...slug]/page.tsx`. Files left behind earlier stay until you delete the copy in `~/fleet-work` once.
- `fleet jobs` and `fleet clean` name the workers that did not answer. `fleet gc --apply` counts only what it removed and lists the rest. Records of dead jobs no longer block the disk cleanup.
- If the runner of a job is gone but its command still runs, the job keeps its slot and locks. `timed_out` appears only after the whole limit.
- `fleet version` shows the version, the commit and the platform of the build. Fleet hints at misspelled keys in `.fleet.json` and `hosts.json`.
- A new worker cannot take a name that already means another one. If a worker name does not resolve, Fleet no longer blames the sandbox.
- The app highlights the icon of any selected machine in the list, on the map, in the menu and in the new job form. Before, only a PC had the highlight.
- `install.sh` no longer accepts `--live` and `--preview`. Use `Packaging/build-app.sh` with the same options.

[Compare with v0.20.0](https://github.com/kirchik95/fleet/compare/v0.20.0...v0.21.0) · [#16–#40](https://github.com/kirchik95/fleet/pulls?q=is%3Apr+is%3Amerged+merged%3A2026-12-26)

## [v0.20.0](https://github.com/kirchik95/fleet/releases/tag/v0.20.0) · 2026-12-25

### Machine names, order and a map that fits the window

- **Settings → Machines** has a **Rename** link for the shown name and the menu code. The original name stays the key of jobs, history and statistics. Commands accept both names. The new name is stored in `display_name` of `hosts.json`.
- Machines can be dragged to a new place in Machines, Map and Settings, or moved with arrows in Settings. The window, the menu bar and commands share the order of `hosts.json`.
- With more than four machines, the map places them on both sides of the laptop and fits the window. Buttons, a trackpad pinch and ⌘ with scrolling change the scale.

[Compare with v0.19.0](https://github.com/kirchik95/fleet/compare/v0.19.0...v0.20.0) · [#15](https://github.com/kirchik95/fleet/pull/15)

## [v0.19.0](https://github.com/kirchik95/fleet/releases/tag/v0.19.0) · 2026-12-25

### Worker labels compared with the workers

- `fleet doctor` compares the `capabilities` in `hosts.json` with each worker: the system, the CPU, Docker, PostgreSQL, Redis, the kubectl context and Playwright browsers.
- The report names wrong labels with a reason, labels to consider and labels that Fleet cannot check, such as `vpn`. In JSON they are in `labels` of each worker. The command does not change `hosts.json`.
- Evidence that is not clear, such as a port that a container may serve, is neither an error nor a suggestion.

[Compare with v0.18.1](https://github.com/kirchik95/fleet/compare/v0.18.1...v0.19.0) · [#14](https://github.com/kirchik95/fleet/pull/14)

## [v0.18.1](https://github.com/kirchik95/fleet/releases/tag/v0.18.1) · 2026-12-25

### Separate Yarn caches for parallel jobs

- With `cache` or `--cache`, each running job of a project with a `yarn.lock` gets its own Yarn cache. Before, all jobs on a worker shared one, and two parallel `yarn install` runs could fail with `ENOENT`.
- The first job uses `~/fleet-cache/yarn`. A parallel job uses a spare cache that starts empty, so its first install is slower. Fleet removes a spare cache after a week without use.
- `YARN_CACHE_FOLDER` from the profile still wins.

[Compare with v0.18.0](https://github.com/kirchik95/fleet/compare/v0.18.0...v0.18.1) · [#13](https://github.com/kirchik95/fleet/pull/13)

## [v0.18.0](https://github.com/kirchik95/fleet/releases/tag/v0.18.0) · 2026-12-22

### Cleanup on a low disk and private build directories for Cargo

- Automatic cleanup removes the oldest copies of failed jobs before the end of the period when a worker has less free space than twice its disk limit. With the default limit of 15 GiB this starts below 30 GiB. Every copy stays for at least an hour.
- Cleanup no longer skips a copy because its job wrote files to `$FLEET_OUT`. The files themselves stay. The daemon checks workers every ten minutes. Before, it did so every six hours.
- With `cache` or `--cache`, each `--sync --isolated` job of a Cargo project gets a private build directory with compiled dependencies. Before, all copies shared one directory, and a job could test the code of another copy.
- A build of all Fleet tests on an M4 Mac mini took 8 s, down from 45 s. The worker needs Cargo 1.93 or newer. Binaries stay in `target` inside the copy.
- Only `setup` and the command receive the variables from the profile `env`. Before, a name such as `WORK_DIR` or `PREFIX` could change what Fleet's own script did on the worker.
- `fleet kill` right after a launch stops the job. Before, it could report success while the command still started.

[Compare with v0.17.0](https://github.com/kirchik95/fleet/compare/v0.17.0...v0.18.0) · [#12](https://github.com/kirchik95/fleet/pull/12)

## [v0.17.0](https://github.com/kirchik95/fleet/releases/tag/v0.17.0) · 2026-12-21

### CPU cores per job, workers with ready images and shared runs

- Set `"cpus": N` in the profile or pass `fleet run --cpus N`. Fleet exports `FLEET_CPUS` and the job-count variables of cargo, make, cmake, Go, rayon, nextest and pytest-xdist. A value from the profile `env` wins.
- On a 16-core worker, three parallel cargo builds with `--cpus 5` took 28.8 s, down from 31.0 s. A single build took 5 % longer. The hint does not limit CPU use.
- With `--host auto --sync`, Fleet prefers a worker that already holds the profile images. The selection reason shows `images=ready`. With `--ref` there is no preference.
- `fleet run --join` attaches to a running job with the same code, command and profile, if another `--join` launch started it from this computer. The JSON answer has `"joined": true`.
- Ctrl-C on a joined launch detaches it and keeps the job. If the owner stops the job, a joined foreground launch starts its own.
- An early Ctrl-C in `fleet run` now stops the job. Before, it could end the client and leave the job running.

[Compare with v0.16.0](https://github.com/kirchik95/fleet/compare/v0.16.0...v0.17.0) · [#10](https://github.com/kirchik95/fleet/pull/10)

## [v0.16.0](https://github.com/kirchik95/fleet/releases/tag/v0.16.0) · 2026-12-20

### Fast sync for trees with scratch files and waiting for a log line

- Fleet builds a base copy on the worker while the working tree has up to 4096 modified and untracked files. The old limit was 256. Above it, every launch copied the whole project.
- `fleet logs --until REGEX` prints the first matching log line and exits. `--timeout N` limits the wait. Exit code 0 means a match, 1 means the job ended first, and 124 means the time ran out.
- With `--wait-lock`, Fleet fails at once when no worker in the catalog has a required capability.
- For an unconfirmed launch, `fleet run --json` returns `host`, `job_id` and `unconfirmed`. Check the job with `fleet wait` before you start it again.
- With `--ref`, Fleet resolves the commit once. A retry on another worker tests the same code.

[Compare with v0.15.0](https://github.com/kirchik95/fleet/compare/v0.15.0...v0.16.0) · [#9](https://github.com/kirchik95/fleet/pull/9)

## [v0.15.0](https://github.com/kirchik95/fleet/releases/tag/v0.15.0) · 2026-12-17

### Project Docker images built on the worker

- A profile can list Docker images in `images`. The worker builds a missing image from the synced copy before setup and the command.
- Fleet tags an image by a hash of the CPU architecture, the Dockerfile and the listed inputs. A changed input gives one new build on each worker.
- The command reads the tag from `FLEET_IMAGE_<NAME>`. A profile with images adds the `docker` requirement, so a project capability is not needed.
- Two jobs on one worker do not build the same image twice. Build time counts as setup in `fleet stats`.
- `fleet gc` reports unused project images as `images` and removes them with `--apply` when no job runs on the worker.

[Compare with v0.14.0](https://github.com/kirchik95/fleet/compare/v0.14.0...v0.15.0) · [#8](https://github.com/kirchik95/fleet/pull/8)

## [v0.14.0](https://github.com/kirchik95/fleet/releases/tag/v0.14.0) · 2026-12-17

### Exit code groups and worker choice in statistics

- `fleet stats` lists nonzero exits by code range below the totals. The ranges are `1-125` for a command result, `126-127` for a command that could not run and `129-192` for a signal.
- The text report names the column of nonzero exits `NONZERO`. The JSON report keeps `failed` and adds `analytics.exit_codes` and `analytics.exit_groups`.
- Each `fleet run` records whether Fleet picked the worker or the request named it. `fleet stats` shows accepted launches per worker as automatic or named and adds `analytics.host_choices`.
- `fleet stats --compare` shows exit code groups and worker choice for both periods.
- The agent guide says when `fleet run` needs `--project` and that a Docker `--label fleet.job=...` does not name a job.

[Compare with v0.13.0](https://github.com/kirchik95/fleet/compare/v0.13.0...v0.14.0) · [#7](https://github.com/kirchik95/fleet/pull/7)

## [v0.13.0](https://github.com/kirchik95/fleet/releases/tag/v0.13.0) · 2026-12-16

### Faster repeat runs and fewer background requests

- `fleet run --host auto` skips workers that lack required capabilities before opening SSH connections. If you name a worker, Fleet checks slots and reservations before uploading files.
- With `--wait-lock`, Fleet polls busy workers less often. A job change reported by the local daemon can trigger an earlier check.
- On repeat runs with `--sync --isolated`, Fleet can reuse unchanged Git files cached on the worker. Each job gets a separate directory.
- `fleet logs HOST JOB_ID -f --grep REGEX` finds matches in long lines even when Fleet receives a line in several chunks.
- Fleet Next Live pauses log streaming and Rex tab checks in Map view. With auto-refresh enabled, it refreshes all workers after reconnecting to the daemon.

[Compare with v0.12.0](https://github.com/kirchik95/fleet/compare/v0.12.0...v0.13.0) · [#4](https://github.com/kirchik95/fleet/pull/4) · [#5](https://github.com/kirchik95/fleet/pull/5) · [#6](https://github.com/kirchik95/fleet/pull/6)

## [v0.12.0](https://github.com/kirchik95/fleet/releases/tag/v0.12.0) · 2026-12-15

### Reserve a shared resource and see why jobs waited

- Fleet shows Reserved when one job has the entire worker, even if CPU usage is low.
- Use `--lock test-db` for every job that shares a database on one worker. Jobs that use other resources can run alongside it.
- If each job can use its own database or cache, list the variables your project reads under `resource_env` in `.fleet.json`. Fleet assigns a unique name per job.
- Statistics → Analytics shows who reserved a worker or resource and for how long. It separates waits for a resource, an entire worker or a free slot.
- Run `fleet stats --days 7 --compare` to compare two weeks. Add `--schedule` to have the local monitor save a single report in a week.

[Compare with v0.11.0](https://github.com/kirchik95/fleet/compare/v0.11.0...v0.12.0)

## [v0.11.0](https://github.com/kirchik95/fleet/releases/tag/v0.11.0) · 2026-12-14

### Job and agent analytics

- Open Statistics → Analytics for phase timings, peak concurrency and outcomes by agent.
- Fleet counts submission failures separately from nonzero job exits. Remote runtime includes setup.
- Use `fleet stats HOST --job ID --json` for one job. The CLI and daemon store observations locally for 30 days.

[Compare with v0.10.2](https://github.com/kirchik95/fleet/compare/v0.10.2...v0.11.0)

## [v0.10.2](https://github.com/kirchik95/fleet/releases/tag/v0.10.2) · 2026-12-14

### Oh My Pi attribution and updated agent instructions

- Fleet identifies Oh My Pi even when it also sets `CLAUDECODE`. The macOS menu shows which agent launched the job.
- The `remote-hosts` skill tells agents to read `LOCAL.md` before their first Fleet command, including `--dry-run`.
- Examples show how to select a worker with multiple requirements, isolate parallel jobs and collect results from `$FLEET_OUT`.
- If you edited `SKILL.md` and already have a `LOCAL.md`, `fleet skill status` explains how to merge your rules. Fleet preserves both files.

[Compare with v0.10.1](https://github.com/kirchik95/fleet/compare/v0.10.1...v0.10.2)

## [v0.10.1](https://github.com/kirchik95/fleet/releases/tag/v0.10.1) · 2026-12-13

### Shared agent instructions and local rules

- The CLI now includes the `remote-hosts` skill. Fleet maintains `SKILL.md`. Keep your own rules in `LOCAL.md` alongside it.
- After upgrading from an older client, run `fleet skill status`. Run `fleet skill sync` for an outdated stock guide. Subsequent upgrades refresh it automatically.
- Use `fleet skill migrate` to back up an edited guide and copy its contents into a new `LOCAL.md`. If that file exists, migration leaves both files untouched.

[Compare with v0.10.0](https://github.com/kirchik95/fleet/compare/v0.10.0...v0.10.1)

## [v0.10.0](https://github.com/kirchik95/fleet/releases/tag/v0.10.0) · 2026-12-13

### AI agent activity and worker controls

- Group jobs by AI agent session or project in the macOS menu. Open any job’s log from the same menu.
- Use `--agent` and `--task` with `fleet run`. Existing `--caller` and `--label` flags still work.
- Pause new jobs during maintenance. Set working hours, concurrent jobs and thresholds for CPU load, free RAM and disk space.
- Review disk space used by temporary copies and Cargo caches. Automatic cleanup and starting the daemon at login are both off by default.

[Compare with v0.9.0](https://github.com/kirchik95/fleet/compare/v0.9.0...v0.10.0)

## [v0.9.0](https://github.com/kirchik95/fleet/releases/tag/v0.9.0) · 2026-12-13

### Machine map and custom icons

- Switch between the map and the machine list. Fleet keeps the selected worker and shows its jobs.
- Choose from nine icons for each machine. Fleet saves the selection on this Mac.
- Fleet shows the selected job or containers and asks for confirmation before stopping a job or removing containers.

[Compare with v0.8.0](https://github.com/kirchik95/fleet/compare/v0.8.0...v0.9.0)

## [v0.8.0](https://github.com/kirchik95/fleet/releases/tag/v0.8.0) · 2026-12-13

### Diagnostics, updates and history

- Check SSH, the daemon, the agent, disk space, Docker and rsync in Settings or with `fleet diagnose`.
- Update Fleet and installed agents from the app. Optional background installation waits until workers are idle.
- Review resource use and job results for the last 24 hours, 7 days or 30 days. Fleet keeps statistics on this Mac.

[Compare with v0.7.0](https://github.com/kirchik95/fleet/compare/v0.7.0...v0.8.0)

## [v0.7.0](https://github.com/kirchik95/fleet/releases/tag/v0.7.0) · 2026-12-13

### Worker setup and faster log processing

- Check SSH and install the worker agent from the Mac app when adding a machine. You can enable monitoring separately.
- In a test reading an unchanged 102 KB log 1,000 times, the agent’s stream process used 82% less CPU time on Linux and 75% less on macOS.
- Upgrade both the client and the agent for the new log format. Fleet keeps using the earlier format with 0.6.0 peers.

[Compare with v0.6.0](https://github.com/kirchik95/fleet/compare/v0.6.0...v0.7.0)

## [v0.6.0](https://github.com/kirchik95/fleet/releases/tag/v0.6.0) · 2026-12-13

### Git sync and agent controls

- Monitor traffic and start, stop or restart an agent on a selected machine.
- Repeat Git syncs skip one SSH call when the file list is unchanged. In our tests, median sync time fell 20.5% on Linux and 25.8% on macOS.
- Large log responses use LZ4 compression when both the client and the agent support it.

[Compare with v0.5.0](https://github.com/kirchik95/fleet/compare/v0.5.0...v0.6.0)

## [v0.5.0](https://github.com/kirchik95/fleet/releases/tag/v0.5.0) · 2026-12-13

### Shared SSH connection for job reads

- The `jobs`, `logs` and `wait` commands reuse the monitoring connection. If it drops, the CLI can read directly over SSH.
- The `pull` command retrieves the file list over the same connection. Files still transfer with rsync.
- If a launch acknowledgment is lost, Fleet avoids submitting the same job twice.

[Compare with v0.4.0](https://github.com/kirchik95/fleet/compare/v0.4.0...v0.5.0)

## [v0.4.0](https://github.com/kirchik95/fleet/releases/tag/v0.4.0) · 2026-12-13

### Rust worker agent for Linux and macOS

- The CLI, Mac app, worker scripts and tests no longer require Python. Workers can still run Python jobs.
- The worker agent shares a status feed across clients. It pauses sampling after the last client disconnects.
- Jobs continue through agent restarts. Fleet uses direct SSH to monitor a machine without an agent.
