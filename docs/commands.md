# Commands

[Quick start](quick-start.md) · [Running jobs](operations.md) · [Monitoring](monitoring.md) · [Русский](commands.ru.md)

This reference covers Fleet 0.36.0. Run `fleet COMMAND --help` for every option of your version. Replace `HOST` with a name from `fleet hosts` and `JOB_ID` with the identifier that `fleet run` prints.

| Task | Command |
| --- | --- |
| Run tests on a free machine | `fleet run --sync -- cargo test` |
| Estimate time by worker without starting tests | `fleet predict --sync --isolated -- cargo test` |
| List local [task template](#use-a-task-template) names | `fleet templates [--json]` |
| Start a job and return at once | `fleet run --sync --bg --json -- cargo test` |
| Wait for the result | `fleet wait HOST JOB_ID` |
| Read the log while the job runs | `fleet logs HOST JOB_ID -f` |
| Download the files of the job | `fleet pull HOST JOB_ID` |
| Stop the job | `fleet kill HOST JOB_ID` |
| See the load of all machines | `fleet status` |
| Run one short command without a job | `fleet exec --host HOST -- df -h` |

## Run a job

`fleet run` picks a machine, runs the command there and returns its exit code. Put the command after `--`.

```sh
fleet run --sync --need linux --timeout 900 -- cargo test --workspace
```

The job gets `$FLEET_OUT` for files to keep, `$FLEET_JOB_ID` and, with `--sync`, the path of the copy in `$FLEET_WORK_DIR`. [How jobs work](operations.md)

### Use a task template

Fleet CLI 0.29.0+ reads [templates saved in Fleet Next Live](fleet-settings.md#task-templates) next to the active worker catalog. With the default catalog, the file is `~/.config/fleet/hosts.templates.json`.

```sh
fleet templates --json
fleet run --template Build --dry-run --json -- cargo build
```

`fleet templates` prints one name per line. With `--json`, a list with one template looks like `{"ok":true,"templates":["Build"]}`. Neither format shows paths, commands or other settings.

Pass the exact name from the list to `--template NAME`. **Supply a command after `--` even for a preview.** The CLI never runs a saved command.

| Template setting | Effect on `fleet run --template NAME` |
| --- | --- |
| Name, worker, primary group | Set defaults for `--label`, `--host` and `--group`. An explicit `--host auto` removes the worker pin. |
| Project folder or folder on worker | Supplies `--sync DIR` or `--cwd DIR`. Check the source and its [project profile](operations.md#project-defaults) before launching. |
| Resource names or whole worker | An explicit `--lock` list or `--exclusive` replaces the entire template reservation. Project locks still apply. |
| Rex | A template can disable Rex. To run in the background, always add `--bg`. |

Explicit options override template defaults. An unknown name or invalid template file stops the launch with exit code 2. If the template sets the primary group to `home`, you can pass `--fallback-group office` without repeating `--group home`.

**Check which project Fleet will copy.** The preview shows the local source in `sync.local`. To use the saved source, run from that folder or a subfolder of the same project. Fleet resolves symbolic links and treats nested Git repositories and worktrees as separate projects. From another project, the preview still works, but the launch exits with code 2 before copying. Specify the intended source with `--sync DIR` and preview again.

A project profile with `"cwd":"backend"` starts the command in `backend` inside the copy, even when the template supplies the source. You can also set both paths explicitly.

```sh
fleet run --template Build --sync . --cwd backend --dry-run --json -- cargo build
```

If `--sync` and a nonempty `--cwd` are combined and either comes from the template, Fleet exits with code 2. To run at the root of the copy, use `--cwd ''`. Check the final plan before removing `--dry-run`.

On older clients, pass the verified settings as explicit flags only if the client supports every requirement. Otherwise upgrade before launching.

### Choose the machine

| Option | Effect |
| --- | --- |
| `--host NAME` | Use this machine. The default `auto` lets Fleet pick one. |
| `--group NAME` | Limit this task to machines with the `group:NAME` label. If neither the command nor the template sets a group, Fleet ignores groups. |
| `--fallback-group NAME` | Allow one other group if no machine in the primary group qualifies. Supply a distinct primary group via `--group` or the template. |
| `--need LABEL` | With `--host auto`, accept only machines with this label, for example `linux`, `macos` or `docker`. Repeat it for each requirement. |
| `--min-ram-gb N` | With `--host auto`, require this much free memory. See [checks for named workers](operations.md#estimate-time-by-worker). |
| `--fast-single` | Prefer a machine with the label `fast-single-core`, for example for linters. |
| `--prefer-measured` | Fleet CLI 0.29.0+. With `--host auto`, prefer a comparable worker with [consistently shorter runs](operations.md#use-recent-job-durations). Off by default. |
| `--exclusive` | [Reserve the whole machine](operations.md#reserve-resources-on-one-worker). The reservation works with or without a worker agent. |
| `--lock NAME` | [Reserve a shared resource](operations.md#reserve-resources-on-one-worker) on the machine. Repeat it for each resource. |
| `--wait-lock SEC` | Wait for a free slot instead of failing. Without a number Fleet waits up to 600 seconds. |
| `--force` | Skip the admission checks of the machine. Other jobs can then suffer. |

In **Settings → Machines**, assign workers to **Home** or **Office**. For a custom group, add a label such as `group:lab` to `capabilities` in `hosts.json`. Use distinct names matching `[a-z0-9][a-z0-9._-]{0,63}`.

In **New task**, choose a group and optionally a fallback for that launch. For example, `fleet run --group home --sync -- cargo build` stays at home. Add `--fallback-group office` to allow office workers. The same options work with `fleet pick`, `fleet exec` and `fleet sync`. A named worker outside the allowed groups causes an error, even with `--force`. Fleet never moves a pinned task to another worker.

### Explain automatic selection

Preview the full command with the same project, groups, requirements and reservations you plan to use.

```sh
fleet run --host auto --need linux --sync --isolated --dry-run --json -- cargo test
```

Fleet CLI 0.30.0+ includes `pick_details` when it evaluates candidates for this preview. The top-level `host` gives the choice. If no worker qualifies, a failure at `stage=select` can still include the reasons. A preview copies no files, reserves no slot and creates no queue ticket. At launch Fleet checks again.

Each entry in `pick_details.candidates` has a `host` and an `outcome`.

| Example field or value | Meaning |
| --- | --- |
| `outcome.eligible` | `group` is 0 for the primary group or no group, 1 for the fallback. Within a group a lower `score` ranks higher. `used` and `max` show occupied slots and the slot limit. |
| `{"rejected":{"slots":{"used":2,"max":2}}}` | Both slots are occupied. A slot may become available if you wait. |
| `{"rejected":"outside_group"}` | The worker belongs to none of the allowed groups. Waiting for a slot cannot change group membership. |
| `"missing_requirements"`, `"resource_busy"`, `"ambiguous"` | The worker lacks a requirement, a requested resource is busy or the worker name is ambiguous. |

With `--prefer-measured`, check [`pick_details.measured`](operations.md#use-recent-job-durations) to see whether past runs changed the choice. Older clients may omit `pick_details`. Use the returned `host` and `pick_reason` when available. A pinned worker has no automatic comparison.

### fleet predict

`fleet predict` is available in Fleet CLI 0.34.0 and later.

Use `fleet predict [OPTIONS] -- COMMAND` to check the usual automatic choice and get a time estimate. Fleet probes the workers. It copies no files, reserves no slot and never starts the command.

```sh
fleet predict --need linux --sync --isolated --json -- cargo test
fleet predict --template Build --host auto -- cargo build
```

Use the same project and worker requirements as for `fleet run`, including groups, locks and resource limits. Only `--host auto` is supported. It is the default unless a template names a worker. Override that name explicitly as in the second example. Fleet rejects `--prefer-measured`, `--join`, `--force`, `--queue`, `--priority`, `--wait-lock`, `--pull` and `--tail`.

Exit code 0 means a worker qualified, even if `forecast` is `null`. Code 1 means selection failed. Invalid options return 2. In JSON, `host` gives the ordinary choice and [`pick_details`](#explain-automatic-selection) explains it. A recommendation never changes `host`.

| Field in `forecast` | Meaning |
| --- | --- |
| `workers` | Currently eligible workers, including those in the fallback group. Each entry has a `host` and an `estimate`. A `null` estimate means no forecast is available for that worker. |
| `workers[].statistics_unavailable` | Fleet adds this field with value `true` only if it cannot read local statistics for that worker. Its `estimate` is `null`. Estimates for other workers remain available. |
| `workers[].estimate.samples` | Number of past runs used for this worker. |
| `workers[].estimate.confidence` | Fleet 0.35.0+ rates the sample size and spread as `low`, `medium` or `high`. [How Fleet assigns confidence](operations.md#estimate-time-by-worker) |
| `workers[].cache_state` | Optional in 0.35.0+. Both `cargo` and `images` use `present`, `missing`, `unknown` or `not_applicable`. Fleet omits the object if neither applies. |
| `total_ms`, `low_ms`, `high_ms` in each estimate | Estimated total, shortest and longest qualifying runs in milliseconds. The estimate starts with the median total. |
| `select_ms`, `wait_ms`, `sync_ms`, `submit_ms`, `worker_ms` in each estimate | Median per phase. Fleet can adjust `sync_ms` and `total_ms` for a sustained change in sync speed. `wait_ms` covers past waits. Without sync, `sync_ms` is `null`. Worker time includes setup. The separate `setup_ms` is `null` if any setup timing is missing. |
| `recommended`, `savings_ms` | Suggested alternative and the smaller of two estimated gains against `host`, with and without selection and waiting. Both are `null` when there is no recommendation. |

An automatic `fleet run --dry-run --json` preview can also include `forecast`. If local statistics are unavailable, retry the preview later. With too few comparable runs, Fleet omits `statistics_unavailable`. Older versions can omit it even on a read error. [How Fleet uses history and when estimates are unavailable](operations.md#estimate-time-by-worker)

### Choose the files

| Option | Effect |
| --- | --- |
| `--sync [DIR]` | Copy the current or the given directory before the run. |
| `--isolated` | Use a separate copy for this job. Fleet removes it after success. |
| `--capture-changes` | [Save source changes](#review-source-changes) before cleanup. Requires `--sync --isolated` and a compatible worker agent. |
| `--keep` | Keep the separate copy after success too. |
| `--ref REF` | Copy a Git commit without local edits. |
| `--cwd DIR` | Start in this directory on the machine. |
| `--pull [DIR]` | Download the files from `$FLEET_OUT` when the job ends. |

### Review source changes

> To capture changes, use Fleet 0.25.0 or later on both the client and the [worker agent](worker-agent.md).

Run `fleet run --sync --isolated --capture-changes --pull -- cargo fmt`. For a background job, replace `--pull` with `--bg --json`. After `fleet wait HOST JOB_ID`, run `fleet pull HOST JOB_ID`. Fleet compares the copy before setup and after the command. Reserve `$FLEET_OUT/changes` for Fleet. Use a relative working directory inside the copy and omit `--join`.

Open `fleet-out/HOST/JOB_ID/changes/preview.diff`. The adjacent `manifest.json` lists `added`, `modified` and `deleted` paths. The `files/` folder holds new and updated files. Fleet never applies changes or deletes local source files. In Fleet Next Live, enable **Copy project** and **Capture source changes**. Leave **Folder on worker** empty. In **History**, **Download & view diff** saves the job under `~/Downloads/Fleet/`.

Check `skipped` in `manifest.json`. It counts each path skipped in either scan once. A skipped directory counts as one path regardless of its contents. If the count is positive, `preview.diff` starts with a warning. Neither the count nor the warning lists those paths or tells you whether they changed.

Fleet compares UTF-8 text files up to 2 MiB. It skips links, hidden paths, common caches, project exclusions and likely credential files such as `api_token.py`. Source files such as `src/tokenizer.rs`, `reset_password.py` and `src/logs/view.rs` can still appear in the report. Add sensitive paths to `sync.exclude` before launch. File filters cannot detect arbitrary secrets in source text.

Each scan allows 50,000 entries and 64 MiB. Capture allows 256 changes and 16 MiB of returned files. Exceeding these limits fails capture. A preview over 256 KiB sets `preview_truncated` in the manifest.

### Control the job

| Option | Effect |
| --- | --- |
| `--bg` | Return after the machine accepts the job. |
| `--timeout SEC` | Stop the job after this time. |
| `--cpus N` | Tell build and test tools [how many cores to use](operations.md#cpu-cores-per-job). |
| `--cache` | Use the package caches of the machine and [compiled Cargo dependencies](operations.md#compiled-cargo-dependencies). |
| `--join` | [Attach to a running job](operations.md#share-one-run-between-identical-launches) with the same code and command. |
| `--no-setup` | Skip the `setup` command of the [project profile](operations.md#project-defaults). |
| `--no-profile` | Ignore `.fleet.json`. |
| `--no-rex` | Do not open a Rex tab. |
| `--allow-mac-paths` | Accept a command with a `/Users/` path on Linux. |

### Output and labels

| Option | Effect |
| --- | --- |
| `--dry-run` | Show the machine, the files and the command. Start nothing. |
| `--json` | Print one JSON object with the result. |
| `--tail N` | Print only the last lines of the log. |
| `--quiet` | Print no progress messages. |
| `--label TEXT` | Name the job in lists and in the app. The alias is `--task`. |
| `--caller NAME` | Name the AI agent that starts the job. The alias is `--agent`. |
| `--project NAME`, `--branch NAME` | Replace the detected project or branch. |

## Queues and distributed tests

The local queue and distributed tests require Fleet CLI 0.26.0 or later.

### Local queue

`fleet run --queue --priority high --wait-lock 300 --sync --isolated --bg --json -- cargo test` waits up to five minutes for capacity. Keep the command open until it replies, even with `--bg`. Save the returned `host` and `job_id`. The separate `--timeout` option limits job execution.

- Add `--queue` to wait for up to 600 seconds. Override this with a positive `--wait-lock SEC`. The queue cannot be combined with `--join` or `--force`.
- Set `--priority` to `high`, `normal` (default) or `low`. Equal priorities competing for a worker go in arrival order.
- Run `fleet queue --json` in another terminal. Clients share a queue on the same computer with the same worker catalog and state directory. Tickets hold metadata without the command text. Keep secrets out of labels.
- Copy the `id` of a `waiting` ticket. Run `fleet queue cancel ID --json`. The waiting command exits with 130 on cancellation or 75 on expiry.
- A `submitting` ticket has entered worker preparation. After launch is confirmed, use `fleet kill HOST JOB_ID` to stop the job.

With `--sync`, Fleet copies the project when a worker becomes available. Edits made while waiting are included. The project profile and branch label come from the time of the request. To run a particular commit, pass its full hash to `--ref`. Check the returned `commit` and `dirty` fields before attributing results to a revision.

If the wait expires, check `last_refusal` in the JSON response when available. Resolve the cause before trying again.

Closing the Mac window keeps requests in the queue. [Quitting the app](fleet-settings.md#queue-or-rerun-a-task) cancels only this app session’s requests still marked `waiting`. **Save and Quit** can keep [drafts](fleet-settings.md#return-to-a-queue-draft) of those requests without commands. `fleet queue` does not list drafts.

A request marked `submitting` can still start. Check the worker before submitting it again. Terminal requests are independent of the app.

Launches without `--queue` behave as before. Priority does not affect other computers or preempt running jobs.

### Tests on multiple workers

`fleet test` appends each target to the common command as one final argument. For example, run two independent integration suites from the Fleet repository.

```sh
fleet test --target compatibility --target contracts --dry-run --json -- cargo test --locked -p fleet-next-rs --test
fleet test --target compatibility --target contracts --json -- cargo test --locked -p fleet-next-rs --test
```

Check the plan with `--dry-run` first. Supply a separate `--target` for each suite. Fleet selects distinct SSH addresses and syncs the current project into isolated directories. Make sure the addresses refer to different machines. If too few workers qualify, no copy starts. Capacity can change after selection.

Inspect every result in `targets`, including `host` and `job_id` for jobs that started. Other targets still report their results on failure. The combined `tests` field requires a recognized report from every target. Add `--pull` to download artifacts. To retry one target, pass just that `--target`.

**Background tests (Fleet CLI 0.27.0+).** To get job IDs before the tests finish, add `--bg`. The client still waits for all copies and launch replies. It opens no Rex tabs.

```sh
fleet test --bg --json --target compatibility --target contracts -- cargo test --locked -p fleet-next-rs --test
```

With `--bg --json`, Fleet prints one JSON object with `bg: true`. After worker selection, it lists the targets in argument order. Even if the command exits with an error, inspect every row in `targets`. Each row’s `ok` and `code` describe submission. A test can fail later. For a preview, add `--dry-run`. The preview contains no job IDs.

1. Save each `target`, `host` and `job_id`, including pairs marked `unconfirmed: true`. The worker may already be running that job.
2. Run `fleet wait HOST JOB_ID --json` for each pair. Check `status` and `exit_code` before retrying.
3. After a job finishes, use `fleet pull HOST JOB_ID` for its files. Fleet rejects `--bg` with `--pull`.

If you interrupt a distributed run, Fleet stops submitting new targets. Only a foreground run asks the workers to stop its jobs on `SIGINT`. With `--bg`, accepted jobs continue. On `SIGTERM` or `SIGHUP`, both modes detach. A submission already in progress may still reach the worker. Check every returned pair before retrying.

## Follow a job

`wait`, `logs`, `kill` and `pull` accept a machine and a job ID, only the job ID, or `--last` for the latest job of this session.

With only the job ID, Fleet first looks in its record of launches from this computer. If the ID is not there, Fleet asks every machine:

- `kill` waits for an answer from every machine. If one does not answer, Fleet stops nothing and prints the command with the machine and the ID.
- `wait`, `logs` and `pull` also wait for the other machines, up to the usual time limit. The wait is shorter only if one machine has the record of a finished job and the [daemon](monitoring.md#when-a-worker-does-not-answer) has already marked every machine without an answer as unreachable. Then these machines get 0.3 seconds to report the same ID. If the job has no result yet, if somebody stopped it or if no daemon runs, there is no short wait.
- If two machines report the ID, name the machine. A copy of a machine keeps the IDs of its jobs.

| Command | What it does |
| --- | --- |
| `fleet jobs [HOST]` | Lists running jobs. `--history N` adds finished ones, `--mine` keeps only your session. |
| `fleet wait HOST JOB_ID` | Waits for the end and returns the exit code of the job. `--timeout SEC` limits only the wait. |
| `fleet logs HOST JOB_ID` | Prints the last 80 lines. `-n N` changes the number, `-f` follows the log, `--grep REGEX` filters it. |
| `fleet logs HOST JOB_ID --until REGEX` | Waits for the first matching line, for example a ready message of a server. |
| `fleet kill HOST JOB_ID` | Stops the processes and the containers of the job. |
| `fleet pull HOST JOB_ID` | Downloads the files from `$FLEET_OUT` into `fleet-out/` and checks SHA-256. `--to DIR` changes the directory, `--overwrite` replaces local files. |

### Open a web service

Run `fleet forward HOST JOB_ID PORT [--local-port N]` on the computer that launched the job. Use the service port from the job log. Fleet checks the local launch record and the running job. It cannot verify which process owns the port.

For example, `fleet forward HOST JOB_ID 5173` connects a free local port to `127.0.0.1:5173` on the worker over SSH. Open the printed HTTP address. Only this computer can reach the tunnel at `127.0.0.1`. To choose a local port, add `--local-port 8080`. Both port numbers must be between 1 and 65535.

Keep the command running. Ctrl-C closes the tunnel and leaves the job running. The tunnel also closes when the job ends or SSH disconnects. Repeat the command to reconnect. With `--json`, Fleet prints one line per event. The `connected` event contains `url`, `local_port` and `remote_port`. The final event reports `closed` or an error.

`connected` confirms that the SSH tunnel is open. The web service may still be starting. If the page fails to load, check the port and the service's startup message in `fleet logs HOST JOB_ID -f`. Reload the page when the service is ready.

In Fleet Next Live, enter **Service port** under the active job and click **Open in browser**. Click **Close tunnel** when done.

## Look at the machines

These commands change nothing.

| Command | What it does |
| --- | --- |
| `fleet hosts` | Prints the list of machines without a connection. |
| `fleet status [HOST]` | Shows load, memory, disk, slots and containers. `--direct` asks the machines and not the local daemon. |
| `fleet top` | Refreshes the status until you press Ctrl-C. |
| `fleet pick` | Shows the machine that `auto` would choose. It accepts `--need`, `--lock` and `--exclusive`. |
| `fleet doctor [HOST]` | Compares tool versions and the labels in `hosts.json` with the machines. |
| `fleet diagnose HOST` | Checks SSH, the daemon, the agent, the disk, Docker and rsync of one machine. |
| `fleet stats [HOST]` | Shows the statistics of this computer for `--days 1`, `7` or `30`. `--compare` adds the previous period. |
| `fleet stats HOST --job ID [--local-seconds N]` | Shows phase durations and counts `--join` requests. Supply a [comparable local measurement](fleet-settings.md#compare-one-job) to estimate savings including waiting and transfers. |

In Fleet 0.34.0 and later, `fleet stats` can count a confirmed result immediately even if the worker’s finish time is up to five seconds ahead of the client clock. [How Fleet assigns a result to a reporting period](fleet-settings.md#read-the-statistics)

### Job submission timings

Run `fleet stats HOST --job JOB_ID --days 7 --json` on the computer that submitted the job. Choose a period that includes the launch. The optional `submit_details` object describes one accepted launch. Older records or multiple launch records for the same worker and job ID can leave it absent. Missing measurements are unknown.

| Field in `submit_details` | Meaning |
| --- | --- |
| `mode` | `agent` sends a compact job description. `script` sends the launch script. `mixed` means the request used both formats across attempts. |
| `prepare_ms` | Time in the submission phase outside the SSH exchange, including the choice of format and preparation of the request. |
| `ssh_ms` | Time spent sending the request over SSH and waiting for the worker’s admission reply. |
| `request_bytes` | Bytes supplied to SSH on standard input. Excludes project files, replies and SSH overhead. |
| `after_sync_ms` | Optional time between a fresh sync and the start of submission. It falls outside both `sync_ms` and `submit_ms`. |

The counters include earlier attempts that a worker explicitly refused, even on a different worker. For example, `prepare_ms=10` and `ssh_ms=80` give `submit_ms=90`. Count those 90 ms once. [Compare submission time with job duration](operations.md#read-job-timings).

### Check a forecast

Run `fleet stats HOST --job JOB_ID --days 30 --json` on the computer that submitted the job. The optional `forecast_result` compares the estimate saved at launch with the same phases of a successful run. It excludes the download. [When Fleet can make the comparison](fleet-settings.md#forecast-and-result)

| Field in `forecast_result` | Meaning |
| --- | --- |
| `estimate`, `actual_ms` | The saved estimate and the sum of the measured phases. |
| `delta_ms`, `delta_pct` | Actual time minus `estimate.total_ms`, in milliseconds and as a percentage of the estimate. A positive value means the run took longer. |
| `phases` | An array of `phase`, `estimated_ms`, `actual_ms` and `delta_ms` for `select`, `wait`, `sync` if used, `submit` and `worker`. |
| `largest_overrun` | The phase record with the largest positive difference. For `worker`, Fleet counts only overruns greater than one second. If no overrun qualifies, the field is `null`. |

Worker time is recorded in whole seconds. JSON retains `delta_ms` and `delta_pct` even when the [app](fleet-settings.md#forecast-and-result) hides the percentage for a small difference.

### Forecast statistics

Run `fleet stats --days 7 --json` on the submitting computer. In Fleet 0.35.0+, look under `analytics`. With `--compare`, check `previous.analytics` and `current.analytics` separately. [Read the same figures in the app](fleet-settings.md#forecast-accuracy).

| Object | Fields |
| --- | --- |
| `analytics.forecast_accuracy` | `samples` counts successful runs with a saved forecast and matching timings. `median_abs_error_ms` is the median absolute error in milliseconds. `within_range` counts results inside the range extended by one second at each end. `large_errors` counts runs outside that wider range with an absolute error of at least 5 seconds and at least 20% of the forecast. Fleet omits the object without samples. |
| `analytics.pick_comparison` | `samples` counts [matched pairs](operations.md#compare-worker-choices). `auto_faster` and `recommended_faster` count how often each choice was faster by more than one second. `median_delta_ms` is the median of all signed differences in milliseconds, Auto minus the accepted recommendation. A positive value favors the recommendation. Without pairs the value is `null`. |

## Local MCP server

**MCP is off by default.**

`fleet mcp --project DIR [--logs]` serves one Model Context Protocol (MCP) client over standard input and output. It opens no network port. The client cannot launch or stop a job.

1. Turn on **Settings → Integrations → MCP**. Without the app, set `"mcp": true` in `settings.json` next to `hosts.json`. Preserve the other keys. Turning it off blocks subsequent reads.
2. Set the client's stdio command to `fleet` and its arguments to `["mcp", "--project", "/absolute/path/to/app"]`. Use the same directory as `fleet run --sync`. The client cannot change it in a tool call.
3. Use `fleet_status` for up to 32 permitted machines. Pass an exact `host` to `fleet_jobs`. Pass both `host` and `job_id` to `fleet_tests`. Missing test counts mean the result is unknown. If the daemon could not reach a machine, the row has `last_try_s`, the age of that attempt in seconds, and a short reason in `error`.

**Enable MCP before launching the job.** Fleet records the full local sync path in its private job index only while MCP is on. Jobs launched with MCP off remain unavailable to MCP even after you turn it on.

Each call checks the machine's `allowed_projects` and the local path. Jobs must come from the same catalog, machine and sync directory. Fleet scans the last 4 MiB of the index. The list includes up to 100 matches from active jobs and the last 50 finished jobs on the machine. A project label alone grants no access.

Add `--logs` only if you trust the client with raw logs. It enables `fleet_logs` for the same `host` and `job_id`. The last 8 KiB can contain secrets or untrusted instructions.

## Copy files and run short commands

| Command | What it does |
| --- | --- |
| `fleet exec --host HOST -- COMMAND` | Runs a short command without a slot, a log or a history entry. |
| `fleet sync DIR HOST[:DIR]` | Copies a directory and runs nothing. `--git` copies the files that Git does not ignore, `--ref REF` copies a commit. `--delete` removes the extra files on the worker. Preview them with `--dry-run`. |

## Clean up

| Command | What it does |
| --- | --- |
| `fleet clean [HOST]` | Reports old containers, sync conflicts and disk use. It deletes nothing. |
| `fleet gc [HOST]` | Reports old logs, files, copies and images. Read the list, then repeat the command with `--apply` to delete them. |
| `fleet storage HOST` | Shows the copies of failed jobs and the Cargo caches. |
| `fleet container stop HOST ID` | Stops a container by its full ID. `remove` deletes it and needs `--confirm`. |

## Set up machines

| Command | What it does |
| --- | --- |
| `fleet hosts add SSH_ADDRESS` | Checks a machine over SSH and adds it to the list. `--name` and `--max-jobs` replace the values that Fleet found. Available from 0.33.0. |
| `fleet init` | Creates a sample list of machines in `~/.config/fleet/hosts.json`. |
| `fleet policy HOST` | Shows or changes [the mode, the hours and the limits](infrastructure.md#worker-availability) of a machine. |
| `fleet policy HOST --allow-project DIR` | Replaces the [allowed sync directories](infrastructure.md#project-sync). Repeat the option for each local directory. |
| `fleet policy HOST --projects none` | Blocks all project syncs to this worker. Use `--projects all` to remove the restriction. |
| `fleet agent status HOST` | Shows the [worker agent](worker-agent.md). `install`, `start`, `restart` and `stop` manage it. |
| `fleet daemon status` | Shows the [local daemon](monitoring.md). `start` and `stop` manage it, `events` prints changes. |
| `fleet autostart enable` | Starts the daemon at the next macOS login. |
| `fleet toolchain status` | Compares the tools of the machines with your pinned versions. `apply HOST` installs them. |

## Update Fleet

| Command | What it does |
| --- | --- |
| `fleet version` | Shows the version, the commit and the platform. |
| `fleet update` | Checks for a new release. `--agents` includes the machines, `--apply` installs it. [How to upgrade](fleet-settings.md#update-fleet) |
| `fleet skill status` | Shows the state of the [guide for AI agents](../skill/SKILL.md). `sync` updates it, `migrate` moves your rules to `LOCAL.md`. |

## Exit codes

`fleet run` and `fleet wait` return the code of your command. Fleet adds these codes.

| Code | Meaning |
| --- | --- |
| `2` | Wrong options. The message names the closest valid ones. |
| `75` | No free slot, or the machine or the resource is reserved. Try again later or add `--wait-lock`. |
| `124` | With `"status": "timeout"` only the wait ended. Repeat `fleet wait HOST JOB_ID`. With `"timed_out": true` the job reached its limit. A command can also return 124 itself. |
| `130`, `137`, `143` | `"stopped": true` confirms that `fleet kill` or Ctrl-C stopped the job. These codes alone do not identify the cause. |

[What to do after a failure](operations.md#recover-from-interruptions)

## JSON output

Add `--json` to use a command in a script. Foreground `fleet run` and `fleet wait` report `status=finished` when the job ends.

| Field | Content |
| --- | --- |
| `host`, `job_id` | The machine and the identifier. Save both to find the job again. |
| `pick_reason` | Explains worker selection in a preview. With `--host auto --prefer-measured`, the launch also reports whether recent timings changed the choice. |
| `pick_details` | [Automatic selection report](#explain-automatic-selection) in `fleet predict` and in supported `fleet run --dry-run --json` previews. |
| `forecast` | [Time estimates by worker](#fleet-predict) when available. |
| `forecast_result` | Optional [comparison with the actual run](#check-a-forecast) in `fleet stats HOST --job JOB_ID --json`. |
| `measured` | Optional [effect of past runs](operations.md#use-recent-job-durations) in the launch reply with `--host auto --prefer-measured`. |
| `exit_code`, `duration_s` | The code of the command and the time in seconds. |
| `tail` | The last lines of the log. |
| `tests` | Optional [test summary](#test-summary) from the job log. |
| `artifacts_count`, `out_dir` | The number of files in `$FLEET_OUT` and its path on the machine. |
| `commit`, `dirty` | The copied commit. `dirty` is `true` if the copy also has uncommitted changes. |
| `stage` | The step that failed: `validate`, `select`, `sync`, `launch`, `setup`, `run`, `wait` or `pull`. |
| `hint` | You named a busy machine while an equal one was free. |
| `unconfirmed` | The worker did not confirm the launch. The job may be running. Check it with `fleet wait HOST JOB_ID`. If SSH did not reach the machine, the reply has no `job_id` and no `unconfirmed`. The job did not start, so you can repeat the launch. |
| `diagnostic` | Optional. `kind` identifies the issue. `message` explains it. `next_step` shows a read-only command for the same job. |

If `diagnostic.kind` is `setup`, `command`, `artifacts`, `stopped` or `job_timeout`, inspect the job log.
For `wait_timeout`, `connection_lost`, `launch_unconfirmed` or `result_unknown`, check the original `host` and `job_id` with `fleet wait`.
Older workers may omit the cause. If `kind` is `unknown`, check the log before drawing a conclusion.

In the `--dry-run --json` preview, `sync.isolated` tells you whether Fleet plans to use a separate directory. In Fleet 0.31.0+, a new background job with `--sync --bg --json` can return a different `sync` object. The `duration_s` field includes Git checks, SSH, file transfer and any retry. The optional flags `base_hit` and `base_applied_in_prepare` report [Git base reuse](operations.md#isolated-git-copies). Even with `base_hit=true`, Fleet can transfer files missing from the base. A joined job has no new copy.

With `--bg --json`, `ok=true` confirms acceptance. The receipt includes `host`, `job_id` and the paths `log`, `out_dir` and `result` on the machine. A new job also has `cwd`. For `--join` with `joined=true`, keep the shared job's identifiers. Use the exact returned pair in `fleet wait HOST JOB_ID --json`. A second `wait` reads the same job without running the command again.

If the local statistics database is busy, `fleet run --bg` prints the receipt and retries the local write once. It keeps the original launch time. If the retry fails, Fleet warns on standard error and the launch may be missing from statistics. Use the returned `host` and `job_id` to follow the accepted job. The retry never resubmits the job.

### Test summary

For a summary in the foreground result, keep test output in the job log. For a background job, add `--bg` and read the final `wait --json` response.

```sh
fleet run --sync --isolated --json -- cargo test --workspace --no-fail-fast
```

Here `--no-fail-fast` lets Cargo continue after a failure. The following excerpt includes a failure from an earlier suite.

```json
{
  "status": "finished",
  "exit_code": 101,
  "tests": {
    "framework": "cargo", "passed": 2, "failed": 1, "skipped": 1,
    "filtered_out": 0, "no_tests": false, "failures": ["tests::save"]
  }
}
```

Fleet reads the complete log (up to 4 MiB). Even `--tail 0` leaves the summary unchanged. `failures` lists available names and can be shorter than `failed`. Check the command's `exit_code` separately. Fleet preserves it even if no tests ran.

With an older monitoring agent, Fleet checks the command and the last 80 log lines for test markers before reading the whole log. A wrapper that hides the command and adds many lines after the test output can leave the summary unavailable.

| What you see | How to interpret it |
| --- | --- |
| `exit_code=0`, `tests.passed>0`, `tests.failed=0` | The tests that ran passed. Check `skipped` and `filtered_out` for tests that did not run. |
| `tests.failed>0` | Report the failures even if `tail` only shows a passing suite. |
| `tests.measured>0` | Cargo ran benchmarks. Fleet omits `measured` when zero. A benchmark-only run leaves `no_tests` false. |
| `tests.no_tests=true` | No tests ran. If `filtered_out` is positive, check the filter. |
| No `tests` field | The counts are unknown. Old clients, incomplete or unrecognized output and oversized logs can all produce this result. For a build alone, report only the build outcome. |

| `tests.framework` | Recognized output | How Fleet counts tests |
| --- | --- | --- |
| `cargo` | `cargo test` | Adds results across suites. Ignored tests count as `skipped`. |
| `pytest` | `pytest` or `pytest -q` with progress | Counts `xfailed` as `skipped`, `xpassed` as `passed` and `deselected` as `filtered_out`. |
| `jest` | Jest's default text report | Uses test counts. Tests marked `todo` count as `skipped`. Fleet accepts known npm, pnpm and Yarn messages after the report. Unrecognized trailing output prevents a summary. |
| `go` | `go test -count=1 -v ./...` | Counts uncached top-level tests. Subtests contribute to their parent's result. |

To keep a **separate file**, redirect both output streams. Fleet does not read artifacts for the summary. After completion, run `fleet pull HOST JOB_ID` and check `fleet-out/HOST/JOB_ID/tests.log`.

```sh
fleet run --sync --isolated --bg --json -- 'cargo test --workspace > "$FLEET_OUT/tests.log" 2>&1'
```

## Common options

Every command accepts these options.

| Option | Effect |
| --- | --- |
| `--config FILE` | Another list of machines. The variable is `FLEET_CONFIG`. |
| `--state-dir DIR` | Another directory for the local job index. The variable is `FLEET_STATE_DIR`. |
| `--session ID` | The session for `--last` and `--mine`. The variable is `FLEET_SESSION`. |
| `--ssh FILE`, `--rsync-bin FILE` | Other programs for the connection and for the files. |
