# Running jobs with Fleet

[Quick start](quick-start.md) · [Commands](commands.md) · [Monitoring](monitoring.md) · [Development](development.md) · [Русский](operations.ru.md)

For Fleet 0.10.0 and later, see [agent labels and worker controls](infrastructure.md). On a mixed fleet, check `fleet --help` before using a new command.

## Choose a worker

Give each worker a unique `name` in [hosts.json](../hosts.example.json). Use that name in Fleet commands. The `ssh` field selects the SSH destination. The local SSH configuration controls the account, port and connection options. The optional `display_name` changes the name that Fleet shows. Commands accept it too. Job records, JSON output and statistics keep `name`. Lists follow the order of the entries. Run `fleet hosts` to inspect the catalog without making a connection. Run `fleet version` to see the version, the commit and the platform of the installed client.

```sh
fleet status --direct --json
fleet pick --need docker --min-ram-gb 8 --json
fleet run --host auto --need docker --min-ram-gb 8 --sync --isolated --dry-run --json -- docker compose build
```

For the build above, read `host` and [`pick_details.candidates`](commands.md#explain-automatic-selection) in the preview. For example, a worker with free slots can lack the `docker` label or have less than 8 GiB of available RAM. Fleet considers eligible workers in the primary group first. It prefers a lower score and breaks ties in catalog order. The preview does not reserve a slot.

`pick` shows the current choice. The worker reserves a slot when the job starts. If there is a race for a slot, automatic selection can try another worker. A named host pins the job to one machine. Use `--exclusive --wait-lock 300` to wait up to five minutes for exclusive access. An exit code of `75` with `status=busy` means Fleet could not reserve capacity. With `--host auto` it means that no worker could take the job and at least one of them was only out of slots or reserved, so a retry can help. If a full disk, high load or a lost connection stopped every worker, the code is `1`.

With `fleet run --host auto`, Fleet checks the catalog for required capabilities and worker policies before opening SSH connections. With a named worker and `--sync`, Fleet checks slots and reservations before uploading. The worker checks capacity again at launch. While `--wait-lock` is active, Fleet spaces out retries. A job change reported by the local daemon can trigger an earlier check. Fleet names the reason for the wait on stderr and repeats it only when the kind of refusal changes. `--json` and `--quiet` keep the wait silent. If you named a busy worker and another one with the same platform and labels is free, Fleet names the free one once. With `--json` the advice is in the `hint` field of the answer, also after a successful wait. Fleet never moves the job itself. If no worker in the catalog has a required capability or the requested name, Fleet fails at once and does not wait.

The [optional daemon](monitoring.md) shares readings for display. Worker selection and slot checks use direct probes. For a short diagnostic, `fleet exec --host builder -- df -h` bypasses scheduling and job history. Use `run` for builds and tests.

### Use recent job durations

Fleet CLI 0.29.0+ can use worker history for a repeated command. This is off by default. Preview the actual `fleet run` command with all requirements in place. `fleet pick` uses ordinary selection.

```sh
fleet run --host auto --prefer-measured --need linux --sync --isolated --dry-run --json -- cargo test
```

Fleet first chooses a worker using fresh readings. A named `--host` stays pinned. With `auto`, Fleet changes its choice only if another eligible worker meets all three conditions.

1. Both workers have no occupied slots and the same load state (`idle` or `light`). Their OS, architecture, group priority, project copy and image readiness match. A requested `--fast-single` preference still applies. Fleet rejects a candidate with materially higher CPU use or load per core.
2. Among the last 50 history entries on **each** worker, the three latest comparable attempts all succeeded within seven days. Fleet matches the project, branch, worktree, full command, directory, reservations, CPU and time limits, change capture, cache settings, source type and `--keep`. With sync, Fleet requires isolated copies of the same clean Git commit (`--isolated`, `sync.isolated` or `--ref`). It skips worktrees with hidden changes such as `assume-unchanged` files. Missing project names and commands of 300 characters or more rule out a comparison.
3. Each duration is within 20% of its worker’s median. Even the slowest run on the other worker beat the fastest run on the original worker. The median fell by at least **20% and 5 seconds**.

Fleet checks all three attempts for overlap with other jobs in those 50 entries. An overlap rules out the comparison. Two jobs can finish and start in the same second. The history does not cover work outside Fleet.

Fleet 0.29.0 records the comparison settings for eligible runs, even without the flag. Older entries lack those settings and remain visible in history. They cannot change the choice. Fleet skips comparisons for syncs outside Git, custom sync exclusions, included environment files, project environment variables, setup commands or project images. Without a sync, Fleet cannot verify the contents of the worker directory. Only compare commands that use equivalent inputs.

In Fleet CLI 0.30.0+, look for `pick_details.measured` in the preview and `measured` in the launch reply. Both are optional. The value `"standard"` means Fleet kept the ordinary choice. This also happens when there are too few comparable runs. The following value means history changed the choice.

```json
{"faster":{"standard_host":"builder","standard_s":50,"selected_s":24}}
```

The original choice, `builder`, had a median of 50 seconds. The selected `host` had a median of 24 seconds. In `pick_reason` this appears as `measured=median 24s vs 50s`. For an unchanged choice, look for `measured=standard pick`. Use the actual launch reply to identify the worker.

These durations exclude waiting and transfers. To account for them, [compare two workers](fleet-settings.md#compare-two-workers) or [compare a job with a local run](fleet-settings.md#compare-one-job). In the Mac app, turn on [**Use past run times**](fleet-settings.md#check-automatic-selection) for a single launch.

### Estimate time by worker

In Fleet CLI 0.34.0 and later, [`fleet predict`](commands.md#fleet-predict) estimates how long a repeated job could take on each eligible worker. It uses measured times from previous jobs. It never starts the command or reserves a slot. The forecast never changes selection or enables `--prefer-measured`.

1. Preview the same command, project and requirements you plan to use.

   ```sh
   fleet predict --need linux --sync --isolated --json -- cargo test
   ```

2. Read `host` for the usual choice and `forecast.recommended` for an optional alternative. Repeat `fleet predict` just before launch if you plan to use the recommendation. Available memory and other conditions can change. To accept the recommendation with a fresh check of the project profile and worker availability, use [**Choose** in Fleet Next Live](fleet-settings.md#worker-forecast).

   **Named workers.** Without `--queue`, `fleet run --host NAME` skips the label and memory requirements from `--need`, `--min-ram-gb` and the project profile (`need`, `min_ram_gb`). Fleet checks the worker’s minimum free disk space only if its policy has `enforce_limits` enabled. A prediction reserves no resources.

   To run the tests with automatic selection, keep `--host auto`. Fleet checks current conditions and selects again at launch.

   ```sh
   fleet run --host auto --need linux --sync --isolated --bg --json -- cargo test
   ```

3. Use the actual `host` and `job_id` from the launch reply for both commands below. Once the job finishes, check [`forecast_result`](commands.md#check-a-forecast) on the submitting computer.

   ```sh
   fleet wait HOST JOB_ID --json
   fleet stats HOST --job JOB_ID --days 30 --json
   ```

**What the time covers.** Fleet adds the measured phases for each run. Its starting estimate is the median of those sums. The individual phase medians can add up to a different total. The range spans the shortest and longest qualifying totals, including unusually fast or slow runs.

```text
selection + waiting + [sync] + submission + worker time (including setup)
```

The estimate applies to workers available now. The waiting time comes from previous runs. Fleet cannot predict how long a new job will wait in the queue.

The sum excludes any pause after sync and all downloads. Submission and execution can overlap. A cold build cache, a slower connection or new work on the machine can change the result. The estimate and range give no guarantee of a finish time.

**Changes in sync speed.** From Fleet 0.35.0, Git sync speed is the size of files transferred by rsync divided by the entire sync time. This includes preparation. Fleet compares the last three qualifying runs with at least three earlier transfers of similar size on the same worker. Each transfer must cover at least 1 MiB. In the latest three, both sizes and speeds must stay within 25% of their respective minimums.

If all three speeds reach at least 1.5 times the earlier median or fall to two thirds or less, Fleet can use the median sync time of those three runs. It shifts the total by the same amount. Fleet skips adjustments in the opposite direction or outside the observed range.

**Confidence.** Fleet measures the distance from `total_ms` to the farther end of the range, with a minimum of one second for worker timing precision. **High** requires at least eight runs and a distance of at most 10% of the estimate. **Medium** requires at least five runs and at most 20%. Other estimates have **Low** confidence. This describes the observed timings. It gives no probability of finishing on time and has no effect on automatic selection.

**Cache state.** Fleet checks the worker during its usual SSH probe. For isolated Git copies with caching enabled (`--cache` or the project profile) and a top-level `Cargo.lock`, Fleet looks for a free Cargo build directory with a `deps` subdirectory. This can belong to a different target or profile. Fleet skips this check with `--keep`. For project images, Fleet looks for markers covering the full set in the profile.

With `--ref`, Fleet skips both cache checks. The local files may differ from the selected revision. Fleet still matches forecasts by the actual Git commit and the image configuration.

When you force a named worker with `--force`, Fleet can skip the status probe. If the task needs a cache check, Fleet then records an unknown state. The run cannot supply a timing estimate.

In [`cache_state`](commands.md#fleet-predict), `present` and `missing` describe those checks. `present` cannot guarantee reuse. Fleet needs three successful runs with the same cache state. If any applicable state is `unknown`, the worker gets no estimate. Older records without these checks are usable only when neither applies.

**Why an estimate can be missing.** Fleet matches the project, branch, worktree, command, directory and job settings, including reservations, limits and cache settings. With sync, Fleet needs the same clean Git revision and a working directory inside the project. Without sync, Fleet cannot check whether the files on the worker have changed.

Fleet skips jobs without a project name. It also skips commands of 300 characters or more and jobs with detected sensitive text. Custom environment variables, included environment files and extra sync exclusions also prevent an estimate.

Fleet uses the local index on the submitting computer. It checks up to 30 recent results per worker from the last 30 days. Once the index provides three qualifying runs, Fleet calculates the estimate from indexed runs alone.

With fewer than three indexed runs, a preview of a [simple job](#use-recent-job-durations) can also use timings from older clients. Fleet matches local timing records by job ID against the last 50 entries on the worker. Worker history alone lacks the client timings. A shared Git copy, project setup or project images require locally indexed runs.

For simple jobs, Fleet also checks the three latest comparable attempts in worker history. A failure or overlap with another job in those attempts can rule out a preview estimate even with local timings.

Fleet needs at least three successful runs after the last failure with complete phase timings and the same sync mode. It skips ambiguous IDs and runs that local records show overlapped another job on the same worker.

Workers record whole seconds. A run with `duration_s = 0` remains in statistics. Fleet needs three new qualifying runs with a positive duration before it can estimate again.

If a job had to wait for a slot or faced another recorded constraint (`pressure`), Fleet keeps its workload key in the local index. The same applies to a mixed submission (`mixed`). Fleet saves no forecast for those jobs and excludes their timings. A failure still rules out earlier successes.

**When Fleet suggests another worker.** The two workers must be free and [comparable](#use-recent-job-durations), with the same group priority. Both ranges must stay within 20% of their respective estimates. The alternative’s longest qualifying run must be shorter than the selected worker’s shortest.

Fleet compares the workers twice. In each comparison the alternative must reduce the time on the selected worker by at least **20% and 5 seconds**. A difference in selection or waiting alone cannot trigger a recommendation.

| Example | Selected worker | Alternative | Estimated gain |
| --- | ---: | ---: | ---: |
| Median of run totals | 80 s | 60 s | 20 s |
| Sum of medians for sync (if used), submission and worker time | 77 s | 59 s | 18 s |

Fleet reports the smaller gain in `savings_ms`. In this example it reports 18,000 ms.

**Why a preview can show a time without a later comparison.** Before submission, Fleet estimates the time for the actual worker using only the local index. It saves that estimate once the worker accepts a qualifying job. If the index still lacks three suitable runs, [the comparison](fleet-settings.md#forecast-and-result) is unavailable even when older records supplied a preview estimate.

### Compare worker choices

Run `fleet stats --days 7 --json` on the submitting computer. [`analytics.pick_comparison`](commands.md#forecast-statistics) compares ordinary Auto runs with runs where you accepted a recommendation. Both jobs must start and finish within the report period on different workers in the report. Fleet matches the workload, sync mode and cache state.

Fleet counts a recommendation only if it can estimate the submitted task on the chosen worker from the local index. Editing the command or its inputs clears the recommendation and keeps the selected worker. A restored queue draft retains the worker checks but omits the original command, so Fleet excludes its recommendation from this comparison.

Fleet pairs each run with the most recent qualifying run of the other kind. The earlier run must have finished, with at most 24 hours between starts. Each run counts once.

Only successful runs with complete timings and a choice recorded by a 0.35.0+ client qualify. Fleet excludes overlaps, duplicate IDs, zero durations, recorded constraints and mixed submissions. Manually named workers, distributed tests, `--force`, `--join` and `--prefer-measured` do not qualify.

Fleet subtracts the recommended worker’s measured phase sum from the Auto worker’s, excluding downloads. A difference of up to one second in either direction counts as a tie. The median includes the original differences for ties. These observations cannot establish how long the same run would have taken on another worker.

### Optional SSH connection reuse

OpenSSH can reuse a connection for short commands and rsync transfers. Create `~/.ssh/cm` with mode `0700` and apply the following settings only to your worker aliases in `~/.ssh/config`. Replace the sample aliases first. For workers behind a slow link, also read [Commands during a copy](#commands-during-a-copy).

```sshconfig
Host linux-box mac-worker
  ControlMaster auto
  ControlPath ~/.ssh/cm/%C
  ControlPersist 300
  ServerAliveInterval 15
  ServerAliveCountMax 2
```

Fleet itself sets `ServerAliveInterval=15` for commands and copies. This value takes precedence over your SSH config, but `ServerAliveCountMax` stays yours. If a worker stops answering during a copy, the copy fails after about a minute.

Fleet also stops each copy after one hour. It then ends only rsync, and the SSH process of rsync can stay behind. The keepalive makes this rare.

A shared connection keeps the settings of the process that opened it. Without a keepalive there, a silent copy waits for the limit of one hour. So keep both lines in your config.

## Choose the files to run

| Command | Source and lifetime |
| --- | --- |
| `fleet run --sync -- cargo test` | Reusable copy under `~/fleet-work/`. Useful for repeated builds on one worker. |
| `fleet run --sync --isolated -- cargo test` | Separate working copy for a parallel run. Fleet removes it after success, unless the job put a link or another directory in its place. Then the job log ends with a `[fleet] Kept` line. The optional [retention policy](infrastructure.md#storage) can later remove an unchanged failed copy. Add `--keep` to retain it in both cases. |
| `fleet run --sync --ref HEAD -- cargo test` | Isolated copy of a Git revision. Local edits stay on the client. The local project profile still applies. |
| `fleet run --host builder --cwd /tmp -- pwd` | Uses a directory already on the worker. Skips the file transfer. |

Git projects include tracked and non-ignored untracked files for a working-tree sync. Outside Git, rsync applies the file filters. Check `commit` and `dirty` in the result before attributing a test run to a commit. Use `--dry-run` to inspect the plan.

In Fleet 0.6.0, a repeated sync to a shared Git copy compares the SHA-256 digest of the worker's previous path list during directory preparation. An identical list avoids uploading it again and skips one SSH invocation. Rsync still runs for edited files. A missing digest or a changed list retains the normal prune pass after a successful transfer. Isolated copies, previews and revision archives bypass this check.

Fleet excludes `.git`, `.env*`, `*.pem`, `*.key` and `*.p12` by default. Rust keeps these filters even with `sync --no-default-excludes`. Only enable `sync.include_env` on a trusted worker when the job requires it. This option takes a JSON boolean. The standalone `fleet sync` command accepts `--include-env`. Both options permit `.env` and `.env.*`. Files such as `.envrc`, `.env-dev` and private keys remain excluded. Inspect the other files in your project before copying them.

### Isolated Git copies

From Fleet 0.13.0, `fleet run --sync --isolated` and `fleet sync DIR HOST --git --isolated` can reuse a base copy on the worker. This applies to syncs from a Git repository root with at least 256 selected files. Each job still gets its own directory. On a cache hit, Fleet copies the base locally on the worker, removes deleted paths and transfers only missing or changed files. The sync result includes `"base_hit": true`.

In Fleet 0.31.0, the worker can copy the base while creating the isolated directory if both use the same Git commit. The client checks local changes again before sending files. Look for `"base_applied_in_prepare": true` in the sync result. Older clients omit this field.

A copy made with `--ref` can start from a base too. The worker keeps a separate base for these copies, so an old commit never replaces the base of your working tree. The worker reads every new copy completely before a job gets it. It compares the contents, names, types and permissions of all files with the commit. So a damaged or changed base cannot change your copy. If anything differs, Fleet sends the whole commit to a new directory and saves a new base. The rejected copy stays in `~/fleet-work` until `fleet gc HOST --apply` removes old copies.

Fleet sends the whole commit in these cases:

- The commit has fewer than 256 files, or you copy a subdirectory of the repository.
- The commit has submodules, or Git attributes that change files in `git archive`: `text`, `eol`, `crlf`, `ident`, `filter`, `working-tree-encoding`, `export-ignore` or `export-subst`.
- `core.autocrlf` or `tar.umask` is set, or the repository uses `git replace`.
- Your Git settings define a filter named `unset` or `unspecified`.
- Two paths differ only by letter case, or a path has control characters. On a Mac, names that differ only by the Unicode form of a letter count too.
- An exclusion pattern uses `?`, `[`, `**` or `\`.
- You use `--include-env`, `--delete` or a destination outside `~/fleet-work`.
- The worker has no `git`, or more than half of the files differ from the base.
- The base has another commit, and the unchanged files are so small that sending them takes less time than two more SSH calls.

Fleet 0.35.1 and earlier always send the whole commit with `--ref`.

This can save one SSH call. Fleet compresses the directory setup script for transfer. If the worker cannot unpack it with `base64` and `gzip`, Fleet sends the plain script in a separate request.

On a macOS worker, `fleet-agent` 0.36.0 or later copies the base faster than `cp`. It clones up to 1,000 files and directories with one system call. Fleet uses `cp` if the agent is missing or older, if the agent cannot clone the base, or if a file appears, moves or disappears during the copy. Examples are a job directory on another volume and a directory with an access control list. To get the faster copy, [update the agent](worker-agent.md#upgrade-or-stop) on the worker.

When Fleet creates a base, it leaves out tracked files with local edits. After you restore those files to `HEAD` on the same commit, the next clean sync to that worker transfers them again.

If the worker applied the base during directory preparation, Fleet can cache the restored files alongside it. This requires all the omitted files to be regular files, up to 16 in total. The macOS or Linux worker needs `git`, `cmp` and `stat`. In one extra SSH call, the worker checks the contents and executable flag against the commit.

On later clean syncs, the worker can restore more restrictive permissions on existing parent directories. It uses permissions recorded after a successful rsync transfer. This step affects only the new isolated copy. It never grants extra access or changes the base.

The client then checks the restored files against their local contents. It compares all permission bits (`0o7777`) for each file and its parent directories inside the project. Fleet uses rsync if contents or permissions still differ, a parent directory is missing from the base or a required tool is unavailable.

For `fleet sync --json`, read these fields at the top level. For `fleet run --sync --bg --json`, check the `sync` object. The `duration_s` field gives total sync time in seconds. In a completed sync with Fleet 0.31.0, an absent `base_hit` means Fleet did not use a base. If `base_hit` is true and `base_applied_in_prepare` is absent, the worker used the base in a separate SSH call. [Compare two versions on the same workers](experiments/sync-results.md).

If the Git commit changes repeatedly during a snapshot, wait for the commits to finish and try again. A timeout during base preparation can leave an unused isolated directory. Fleet retries once in a new directory.

Fleet falls back to copying all selected files for partial Git indexes, Git filters such as LFS, or line ending conversions. Including environment files also bypasses this cache. Fleet creates a base while the working tree has up to 4096 modified and untracked files. A change set larger than half of the project bypasses the base. The `--cache` flag controls package caches separately. The cleanup estimate from `fleet gc HOST` includes the size of stale base copies.

### Commands during a copy

A [shared SSH connection](#optional-ssh-connection-reuse) sends everything through one queue. During a large copy, every other command to the same worker waits behind the copied data. In a test at 1 MB/s, `fleet logs` took 2.5 seconds instead of 0.05, and a launch took 6.3 seconds. At 300 KB/s a launch took 23 seconds. On a LAN the wait is too short to notice.

You can give rsync a connection of its own for workers behind a slow link. This needs OpenSSH 10.0 or later in every SSH client that reads `~/.ssh/config`. An older client rejects the whole file and then connects to no host at all. Check each client first:

- `ssh -V` shows the version that your terminal and the `fleet` command use.
- On a Mac, also run `/usr/bin/ssh -V`. Fleet Next Live uses this client, even if your terminal finds a newer one from Homebrew.
- If you set `FLEET_SSH`, run that program with `-V` too.

If one of them is older than 10.0, do not add the block. Otherwise put it above the `Host` block of these workers in `~/.ssh/config`:

```sshconfig
Match originalhost linux-box command "rsync --server *"
  ControlPath ~/.ssh/cm/copy-%C
```

In the same test at 1 MB/s, `fleet logs` then took 0.5 seconds and a launch 1.3 seconds. The copy itself took as long as before.

- The first copy after a pause longer than `ControlPersist` opens one more connection. This took 0.15 to 0.3 seconds on a LAN, so leave out fast workers.
- Leave out workers that ask for a password or a code at every login. Fleet cannot answer the request, and the copy fails.

## Project defaults

`fleet run` looks for `.fleet.json` in the sync directory or current directory, then at the repository root. Read the file before running a project for the first time. It can execute a setup command and build Docker images on the worker. Use `--no-profile` to ignore the whole file, including for a run with `--ref`.

```json
{
  "need": ["linux"],
  "min_ram_gb": 8,
  "cache": true,
  "env": {"CI": "true"},
  "setup": "cargo fetch --locked",
  "timeout": 900,
  "sync": {
    "isolated": true,
    "exclude": ["reports/", "tmp/"],
    "include_env": false
  }
}
```

- Each `--need` adds a requirement to the profile. Automatic selection uses the larger of the two RAM limits.
- Fleet ignores a key that it does not know, so a newer profile works with an older client. For a key that is one slip away from a known one, such as `timout` or `sync.includeEnv`, `fleet run` prints a hint on stderr. Names inside `env` are yours and get no hint.
- `setup` runs before the requested command on each synced launch. Make it safe to repeat. Use `--no-setup` to skip it.
- `env` sets variables for `setup` and the command. Fleet's own scripts on the worker ignore them. The exception is `DOCKER_*`, which Fleet also uses to remove the job's containers.
- `cache` points package caches for Bundler, npm, Yarn, uv and pip at `~/fleet-cache` on the worker. One-off copies of a Cargo project also [reuse compiled dependencies](#compiled-cargo-dependencies). A profile can also set `cwd` to a project subdirectory.
- With `cache`, each running job of a project with a `yarn.lock` gets its own Yarn cache. The first job takes `~/fleet-cache/yarn`. A parallel job takes a spare `~/fleet-cache/yarn-*`, which starts empty. Fleet removes a spare cache after a week without use. Yarn 1 breaks a shared cache when two installs add the same package. A `YARN_CACHE_FOLDER` from the profile wins and gets no such protection.
- `--timeout SEC` overrides the profile limit. A value of `0` removes the limit.
- A job ends when its command ends. Fleet then stops the processes that the command left running in its process group: first with `SIGTERM`, after 2 seconds with `SIGKILL`. The log gets the line `[fleet] Stopping the processes that the command left running`. Wait for background work in the command itself, for example with `wait`. A process that must outlive the job has to leave the process group, for example as a container or through `setsid`.
- `"cpus": 4` or `--cpus 4` tells build and test tools to use four cores. See [CPU cores per job](#cpu-cores-per-job).

## Compiled Cargo dependencies

With `cache` or `--cache`, a `--sync --isolated` or `--ref` job of a Cargo project gets a build directory that keeps the dependencies from earlier jobs. Cargo compiles only the local packages again. On an M4 Mac mini, a build of all Fleet tests took 8 s instead of 47 s.

- A build directory belongs to one running job. Before the job starts, Fleet clears the workspace packages and the temporary files of integration tests from it. Cargo also rebuilds local packages outside the workspace.
- Fleet passes the directory in `CARGO_BUILD_BUILD_DIR`. Binaries stay in `target` inside the copy, so commands such as `cp target/release/app "$FLEET_OUT/"` work as usual.
- The worker needs Cargo 1.93 or newer, and the copy needs exactly one `Cargo.lock` that matches the manifests. Otherwise Cargo builds everything inside the copy.
- Do not set `CARGO_TARGET_DIR` to a directory that several copies share. Cargo compares file times there and can test the code of another copy. If the profile sets this variable, Fleet does not add its own directory.
- Fleet replaces a directory above 10 GB. It removes a spare one after a week without use. Both happen when the next job of the project starts. `fleet storage HOST` shows the total size for each project.

## CPU cores per job

Cargo, Make, Go and pytest start as many processes as the worker has cores. Several jobs on one worker then compete for the same cores and use more memory. Set `"cpus": N` in `.fleet.json`, or pass `--cpus N`, to give each job a share.

Fleet exports `FLEET_CPUS`, `CARGO_BUILD_JOBS`, `RUST_TEST_THREADS`, `NEXTEST_TEST_THREADS`, `RAYON_NUM_THREADS`, `MAKEFLAGS=-jN`, `CMAKE_BUILD_PARALLEL_LEVEL`, `GOMAXPROCS` and `PYTEST_XDIST_AUTO_NUM_WORKERS`.

- A variable that the profile sets in `env` keeps its value.
- For a tool without such a variable, read `FLEET_CPUS` in the command. Example: `jest --maxWorkers="$FLEET_CPUS"`.
- The value is a hint for the tools. Fleet does not limit the CPU time of the job.
- A job that runs alone on a worker becomes slower with a low value. Use the setting for projects that often run several jobs on one worker.

## Project images

From Fleet 0.15.0, a profile can list Docker images that the project needs. The worker builds a missing image from the synced copy before setup and the command. You do not copy images between workers or add a capability for the project.

```json
{
  "images": [
    {"name": "backend", "dockerfile": "Dockerfile.dev", "inputs": ["Gemfile", "Gemfile.lock", "lib/scorm"]}
  ]
}
```

- `name` uses lowercase letters, digits, `.`, `_` and `-`. `dockerfile` defaults to `Dockerfile`. `inputs` lists the files and directories that the Dockerfile copies.
- The build context contains only the Dockerfile and the inputs. A `COPY` of any other path fails, so list every path that the Dockerfile reads.
- Fleet tags the image `NAME:fleet-HASH`. The hash covers the worker's CPU architecture, the Dockerfile and the inputs. A changed input gives a new tag and one new build on each worker. If a path is missing, Fleet cannot read a file or directory, or a name has a line break, the job stops before the build.
- Read the tag from `FLEET_IMAGE_<NAME>`, with the name in upper case and other characters replaced by `_`. For `backend`, run `docker run --rm "$FLEET_IMAGE_BACKEND" ...`.
- A profile with images adds the `docker` requirement. The images apply to `--sync` runs only. `--no-setup` does not skip them. Use `--no-profile` to skip them.
- Two jobs on one worker do not build the same tag twice. The second job waits for the first.
- With `--host auto`, Fleet prefers a worker that already holds every image of the profile. The choice then shows `images=ready` in `pick_reason`. A much busier worker still loses. With `--ref`, Fleet does not apply this preference.
- Build time counts as setup. A failed build reports `stage: "setup"`. The job `timeout` also covers the build, so allow for the first run on a new worker.
- `fleet gc` lists images that no job has requested for `--older-than` days. It removes them with `--apply` when no job runs on the worker.

Check the plan with `--dry-run --json`. The `images` field lists each image and its variable.

## Per-job resource names

`--sync --isolated` gives each job a separate copy of the files. Services outside that copy can still share data. To pass a unique name to the variables your project reads, add a nonempty `resource_env` list to `.fleet.json`.

```json
{
  "sync": {"isolated": true},
  "resource_env": ["TEST_DB_NAME", "CACHE_PREFIX"]
}
```

Each tracked run gets a new identifier such as `fleet_7fe1024b75aa4f139b317c62`. Fleet sets `FLEET_RESOURCE_ID` and **all** listed variables to that same value for both setup and the command. This also works without sync, in which case Fleet skips setup. The identifier starts with `fleet_` followed by 24 lowercase hexadecimal digits. If two resources share one naming scheme, add distinct prefixes in your project script.

Use distinct environment names that do not overlap with `env`. Fleet reserves `FLEET_*`, `HOME`, `PATH`, `IFS`, `PWD` and `TMPDIR`. Existing `env` values remain literal. Omitting `resource_env`, setting it to `[]` or passing `--no-profile` disables the feature.

1. Preview the command with `--dry-run --json`. Check that `env` lists the configured names and `FLEET_RESOURCE_ID`. The preview contains names only. Older clients may ignore the setting.
2. Require the ID before setup or tests access shared state. For a shell script, use `test -n "$FLEET_RESOURCE_ID" || exit 2`. Have the project provision resources under that name and clean up only its own resources. Fleet does not create databases, select free ports or remove external services.
3. Compare one reference run with three concurrent runs on disposable resources. Use identical inputs and check that each run reads only its own data. Keep `--exclusive` for benchmarks or when other jobs on this worker can still interfere.

## Reserve resources on one worker

Every job using the same worker-local service must request the same name, even across projects. In **New task**, enter comma-separated names. From the CLI, repeat `--lock` once for each resource.

```sh
fleet pick --lock test-db --lock port-8080 --json
fleet run --sync --isolated --lock test-db --lock port-8080 --wait-lock 120 -- cargo test
```

The worker reserves all names together before setup and releases them when the job ends. A waiting job holds no resources. With automatic selection Fleet can choose another worker. A pinned worker returns exit code 75 on conflict unless you allow time to wait. Independent jobs use the remaining slots.

| Jobs on one worker | Can they overlap if slots are free? |
| --- | --- |
| `--lock db` and `--lock port-8080` | Yes |
| `--lock db` and `--lock db --lock cache` | No |
| `--lock db` and a job without a reservation | Yes |
| `--exclusive` and a job with any named lock | No |

Use up to 16 distinct names matching `[a-z0-9][a-z0-9._-]{0,63}`. A profile with `"locks": ["test-db"]` adds a lock to every tracked run. Additional CLI names must be distinct. `--no-profile` ignores the profile. Combining named locks with `--force` or `--exclusive` fails validation. Run `fleet run --dry-run --json -- true` to check profile support. Older clients can ignore this field. `pick` only considers explicit names.

A runner can end without its cleanup, for example after `kill -9`, while its command still runs. The job then keeps its slot, its names and its exclusive lock until the command ends. `fleet status` and `fleet jobs` still list it, and `fleet wait` reports it as `LOST`, because no result can come. Stop the command with `fleet kill`.

Names appear in job metadata and worker history. Use public identifiers. A lock does not bind a port, provision a service or cover file transfers. Use isolated working copies when syncing. Other workers, untracked commands and jobs that omit the name can still access the service. Coordinate shared services across workers separately.

The CLI sends its admission script over SSH for named locks, including on workers with older agents. The worker checks active and starting jobs under the existing admission lock. An abandoned start expires after 30 seconds. A late runner checks ownership again before it runs setup.

With `--exclusive`, Fleet can send a [compact job description](agent-protocol.md#launch-and-recovery) over a separate SSH connection. This requires matching CLI and agent versions and matching launch templates. Without a compatible agent or a fresh capability check, the CLI sends its own script. Both methods reserve the whole worker.

## Share one run between identical launches

Two agents can start the same check of the same code at the same time. Pass `--join` to both launches. The second launch then attaches to the job of the first one. It sends no files and takes no slot.

```sh
fleet run --sync --isolated --join -- cargo test
```

Fleet attaches only when all of these match: the commit, the synced directory, its uncommitted and untracked files, the command, the working directory, the profile settings, the requirements and the `--host` value. It looks only at running jobs that this computer started with `--join`.

- The answer of an attached launch contains `"joined":true` and the `host` and `job_id` of the shared job. A foreground launch prints `[fleet] joined JOB_ID on HOST`.
- The first launch owns the job. Ctrl-C in an attached launch detaches it and leaves the job running. `fleet kill --last` from another session is refused.
- If the owner stops the job, an attached foreground launch starts its own job. An attached `--bg` launch does not. Check the result with `fleet wait`.
- A finished job is never reused. The next launch runs again.
- Fleet ignores `--join` and prints the reason when it cannot compare the files: no `--sync`, no Git repository, or `sync.include_env`.
- Do not pass `--join` when you start the same command on several workers on purpose, for example to warm their caches.

## Follow a background job

```text
local tree -> sync -> worker slot -> process group -> result manifest
                                          |                  |
                                    log + FLEET_OUT      wait / pull
```

1. Start a job. Single quotes let the worker expand `$FLEET_OUT`. With `--bg`, Fleet can use a configured Rex tab. Pass `--no-rex` to run detached without a tab, or [turn off Rex](fleet-settings.md#turn-off-rex) for every job.

   ```sh
   fleet run --host auto --sync --isolated --bg --no-rex --json -- \
     'cargo test --locked > "$FLEET_OUT/tests.log" 2>&1'
   ```

2. Record the returned `host` and `job_id`. Substitute them for `HOST` and `JOB_ID`. Wait for the original job even if your terminal closes.

   ```sh
   fleet wait HOST JOB_ID --timeout 600 --json
   ```

3. Once it finishes, run `fleet pull HOST JOB_ID`. Check `fleet-out/HOST/JOB_ID/tests.log` even on failure. Fleet checks SHA-256, skips symlinks and preserves conflicting local files unless you specify `--overwrite`.

Use `fleet logs HOST JOB_ID -f` for a job that writes to standard output. Use `fleet logs HOST JOB_ID --until REGEX --timeout N` to stop at the first matching line. The example redirects both streams to an artifact. `$FLEET_JOB_ID` identifies the job. `$FLEET_WORK_DIR` identifies the synced copy. The worker keeps artifacts separately from that copy.

### Read job timings

Use `fleet stats HOST --job JOB_ID --json` to see where the time went. Check [`submit_details`](commands.md#job-submission-timings) to see how Fleet sent the request. The client can record these timings even if the command later fails.

In Fleet Next Live, [inspect one run](fleet-settings.md#inspect-one-run) to see which phases [took longer than usual](fleet-settings.md#slower-than-usual). To compare submission times across workers, open [**Statistics → Submission**](fleet-settings.md#submission-time-by-worker).

```text
sync_ms -> after_sync_ms -> submit_ms = prepare_ms + ssh_ms
```

In the launch reply, `sync.duration_s` measures the copy in seconds. In the result from `wait`, `duration_s` measures execution on the worker, including setup. The worker can begin execution before the CLI receives confirmation. The phase sum `observed_total_ms` is an estimate. It excludes `after_sync_ms` and includes the first verified download if recorded.

To measure time to result for a background job, time `run` and the subsequent `wait` calls on the client. Measure `pull` separately. A smaller request or a shorter sync can still coincide with a longer SSH exchange or a slower job.

### Recover from interruptions

| Observation | Next action |
| --- | --- |
| `wait` exits with `124` and `"status":"timeout"` | Only the wait expired. Repeat the same `wait`. |
| Result contains `"timed_out":true` | The job exceeded its limit and stopped. Inspect the log and artifacts. A command that returns `124` by itself before the limit gets no such field. |
| Result contains `"stopped":true` | `fleet kill` or Ctrl-C ended the job, possibly from another session. Older agents may omit this field. Exit code `137` alone cannot establish the cause. |
| Launch returns `"unconfirmed":true` | The job may already be running. Use the returned `host` and `job_id` in `fleet wait HOST JOB_ID --json`. Do not repeat `fleet run` while the outcome is unknown. |
| A connection drops or `stage=wait` reports a lost connection | Look up `fleet jobs HOST --history 10 --json` and resume with the original ID. Check before submitting a duplicate. |
| `Worker settings changed during preparation. Retry selection` | The selected worker’s settings changed during preparation or sync. Fleet canceled the launch. Review the settings and repeat `fleet run` to select a worker again. |
| `stage=setup` | Inspect the profile setup command. The requested command has yet to run. |
| `stage=run` | Inspect the command's exit code and log. A job can itself return `255`. |
| You need to cancel | Press Ctrl-C during a foreground run, or confirm the exact pair and run `fleet kill HOST JOB_ID`. This targets the job's process group and containers labeled `fleet.job=JOB_ID`. |

A shared `FLEET_SESSION` lets related calls use `--last`. Another launch in that session changes the target. Without a session, `wait`, `logs` and `pull` with `--last` can select a job from another session on the client. `kill --last` refuses that case. Use explicit identifiers for automation. Changing the monitoring daemon does not affect a job.

## Maintain workers

- `fleet clean` audits old containers, Mutagen conflicts and disk usage. Review `protected_containers` with `fleet hosts` before taking action. Age alone does not establish that a service is unused. `unchecked` lists the workers without an answer (`"scope":"all"`) or without a disk scan (`"scope":"storage"`) and the error of each one. A disk scan that takes longer than 40 seconds or loses a part of its answer counts as failed. The entry with `"scope":"mutagen"` means that Mutagen on this computer gave no answer.
- `fleet gc HOST --older-than 7 --json` previews eligible data, including unused [project images](#project-images). Retrieve any needed files first. Only append `--apply` after reviewing the targets. Check the per-worker `error` and `failed` fields afterwards.
- `fleet doctor` compares installed tools and checks local rsync support. It also compares the `capabilities` of each worker in `hosts.json` with the worker itself: the system, the CPU, Docker, PostgreSQL, Redis, the kubectl context and Playwright browsers. In JSON, `labels.wrong` lists labels without support on the worker, `labels.missing` lists labels to consider, and `labels.unchecked` lists labels that Fleet cannot verify, such as `vpn` or a project name. The catalog stays unchanged and the exit code stays `0`. A custom key in `hosts.json` is allowed. For one that looks like a misspelled Fleet key, such as `max_job`, `fleet doctor` prints a hint on stderr. Use capabilities for what a worker can do. If a job needs a project image, list it under [project images](#project-images) so that any Docker worker can build it. `fleet toolchain status` compares workers with `~/.config/fleet/mise.toml` or `$FLEET_TOOLCHAIN`. A difference returns exit code `1`. See the [example pins](../toolchain/mise.toml).
- `fleet toolchain apply HOST` requires mise on that worker. It writes `~/.config/mise/config.toml` and runs `mise install` as a job. An existing unmanaged config is preserved unless you use `--force`. Review it first. Changes affect other jobs through the worker's mise shims.
