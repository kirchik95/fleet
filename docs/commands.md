# Commands

[Quick start](quick-start.md) · [Running jobs](operations.md) · [Monitoring](monitoring.md) · [Русский](commands.ru.md)

Run `fleet COMMAND --help` for every option of your version. Replace `HOST` with a name from `fleet hosts` and `JOB_ID` with the identifier that `fleet run` prints.

| Task | Command |
| --- | --- |
| Run tests on a free machine | `fleet run --sync -- cargo test` |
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

### Choose the machine

| Option | Effect |
| --- | --- |
| `--host NAME` | Use this machine. The default `auto` lets Fleet pick one. |
| `--need LABEL` | Accept only machines with this label, for example `linux`, `macos` or `docker`. Repeat it for each requirement. |
| `--min-ram-gb N` | Require this much free memory. |
| `--fast-single` | Prefer a machine with the label `fast-single-core`, for example for linters. |
| `--exclusive` | Reserve the whole machine. |
| `--lock NAME` | [Reserve a shared resource](operations.md#reserve-resources-on-one-worker) on the machine. Repeat it for each resource. |
| `--wait-lock SEC` | Wait for a free slot instead of failing. Without a number Fleet waits up to 600 seconds. |
| `--force` | Skip the admission checks of the machine. Other jobs can then suffer. |

### Choose the files

| Option | Effect |
| --- | --- |
| `--sync [DIR]` | Copy the current or the given directory before the run. |
| `--isolated` | Use a separate copy for this job. Fleet removes it after success. |
| `--keep` | Keep the separate copy after success too. |
| `--ref REF` | Copy a Git commit without local edits. |
| `--cwd DIR` | Start in this directory on the machine. |
| `--pull [DIR]` | Download the files from `$FLEET_OUT` when the job ends. |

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

## Follow a job

`wait`, `logs`, `kill` and `pull` accept a machine and a job ID, only the job ID, or `--last` for the latest job of this session.

| Command | What it does |
| --- | --- |
| `fleet jobs [HOST]` | Lists running jobs. `--history N` adds finished ones, `--mine` keeps only your session. |
| `fleet wait HOST JOB_ID` | Waits for the end and returns the exit code of the job. `--timeout SEC` limits only the wait. |
| `fleet logs HOST JOB_ID` | Prints the last 80 lines. `-n N` changes the number, `-f` follows the log, `--grep REGEX` filters it. |
| `fleet logs HOST JOB_ID --until REGEX` | Waits for the first matching line, for example a ready message of a server. |
| `fleet kill HOST JOB_ID` | Stops the processes and the containers of the job. |
| `fleet pull HOST JOB_ID` | Downloads the files from `$FLEET_OUT` into `fleet-out/` and checks SHA-256. `--to DIR` changes the directory, `--overwrite` replaces local files. |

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
| `fleet stats HOST --job ID [--local-seconds N]` | Shows measured phases and attached `--join` requests. Supply a [comparable local measurement](fleet-settings.md#job-analytics) to estimate savings for a successful synced job. |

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
| `fleet init` | Creates a sample list of machines in `~/.config/fleet/hosts.json`. |
| `fleet policy HOST` | Shows or changes [the mode, the hours and the limits](infrastructure.md#worker-availability) of a machine. |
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
| `exit_code`, `duration_s` | The code of the command and the time in seconds. |
| `tail` | The last lines of the log. |
| `tests` | Optional [test summary](#test-summary) from the job log. |
| `artifacts_count`, `out_dir` | The number of files in `$FLEET_OUT` and its path on the machine. |
| `commit`, `dirty` | The copied commit. `dirty` is `true` if the copy also has uncommitted changes. |
| `stage` | The step that failed: `validate`, `select`, `sync`, `launch`, `setup`, `run`, `wait` or `pull`. |
| `hint` | You named a busy machine while an equal one was free. |
| `unconfirmed` | The worker did not confirm the launch. The job may be running. Check it with `fleet wait HOST JOB_ID`. |
| `diagnostic` | Optional. `kind` identifies the issue. `message` explains it. `next_step` shows a read-only command for the same job. |

For `setup`, `command`, `artifacts`, `stopped` or `job_timeout`, inspect the job log.
For `wait_timeout`, `connection_lost`, `launch_unconfirmed` or `result_unknown`, check the original `host` and `job_id` with `fleet wait`.
Older workers may omit the cause. If `kind` is `unknown`, check the log before drawing a conclusion.

With `--bg --json`, `ok=true` confirms acceptance. The receipt includes `host`, `job_id` and the paths `log`, `out_dir` and `result` on the machine. A new job also has `cwd`. For `--join` with `joined=true`, keep the shared job's identifiers. Use the exact returned pair in `fleet wait HOST JOB_ID --json`. A second `wait` reads the same job without running the command again.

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

| What you see | How to interpret it |
| --- | --- |
| `exit_code=0`, `tests.passed>0`, `tests.failed=0` | The tests that ran passed. Check `skipped` and `filtered_out` for tests that did not run. |
| `tests.failed>0` | Report the failures even if `tail` only shows a passing suite. |
| `tests.no_tests=true` | No tests ran. If `filtered_out` is positive, check the filter. |
| No `tests` field | The counts are unknown. Old clients, incomplete or unrecognized output and oversized logs can all produce this result. For a build alone, report only the build outcome. |

| `tests.framework` | Recognized output | How Fleet counts tests |
| --- | --- | --- |
| `cargo` | `cargo test` | Adds results across suites. Ignored tests count as `skipped`. |
| `pytest` | `pytest` or `pytest -q` with progress | Counts `xfailed` as `skipped`, `xpassed` as `passed` and `deselected` as `filtered_out`. |
| `jest` | Jest's default text report | Uses test counts. Tests marked `todo` count as `skipped`. |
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
