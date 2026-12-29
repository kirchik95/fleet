# AI agents and worker controls

[Back to Fleet](../README.md) · [Русский](infrastructure.ru.md) · [Monitoring](monitoring.md)

The updated menu and worker controls are available from [Fleet 0.10.0](../CHANGELOG.md). Check `fleet --help` on the client first.

## What a job can access

A job runs on the worker as the user from your SSH address. It can do everything that this account can do.

- It can read, change and delete all files of the account, not only the copy of the project.
- It can use the network, the keys and the programs of the account. Access to Docker on Linux usually equals administrator rights.
- `--isolated` gives the job its own copy of the project. It does not limit the rights of the job.
- An AI agent that uses Fleet gets the same rights on every worker in your list.

Fleet itself needs no administrator rights and opens no network port on the worker. By default, `--sync` sends the project without `.git`, `.env*` and key files such as `*.pem`. [Which files Fleet copies](operations.md#choose-the-files-to-run)

Before you connect a worker, choose the account.

1. Create a separate account without administrator rights and without personal files.
2. For code that you do not trust, use a separate machine or a virtual machine.
3. To limit the projects that this computer can send, use [the list of allowed directories](#project-sync).

Fleet counts slots and reservations for each account of a worker. Two people with different accounts on one machine do not see the limits of each other.

## macOS menu

Click the Fleet icon to see active jobs, projects, worker load and warnings. Switch between agent sessions and projects. Click **Log** to open a job's output. **Stop** opens a confirmation dialog. Check the worker and job before confirming.

With the panel open, press `⌘R` to refresh or `⌘P` to pause or resume automatic refresh. **Paused** appears beside the refresh icon when automatic refresh is off. Press `Esc` to close just the panel. Jobs and [queued requests](fleet-settings.md#queue-or-rerun-a-task) continue.

| Grouped by agent session | Grouped by project |
| --- | --- |
| ![Dark menu](screenshots/menu-bar-popover.png) | ![Light menu](screenshots/menu-bar-popover-light.png) |

An AI agent calls the CLI to start a job. The worker program `fleet-agent` reports monitoring data.

```text
AI agent -> fleet run -> worker -> result
                            |
                            v
                        monitoring -> macOS menu
```

Give each job a short label. Fleet detects the caller and session from the environment. If detection fails, pass the caller's name with `--caller`. Preserve the original `FLEET_SESSION` when set.

Oh My Pi sets both `OMPCODE=1` and `CLAUDECODE=1`. Fleet checks `OMPCODE` first and reports `caller=omp`. If an older CLI reports `claude`, pass `--caller omp`. An explicit caller takes priority over automatic detection.

```sh
fleet run --host auto --sync --isolated --bg --json \
  --caller codex --project catalog --label "Catalog tests" -- cargo test
```

Fleet 0.10.0 adds `--agent` as an alias for `--caller` and `--task` as an alias for `--label`. The original flags work on 0.8.0 and 0.9.0 as well. Keep prompts, passwords and keys out of labels. Save the exact `host` and `job_id` from the response. The menu shortens session IDs for display.

For a preview, add `--dry-run` to the launch command. Keep `--bg --json` for background jobs. Repeat `--need` for each requirement, e.g. `--need linux --need docker`. Use `--sync --isolated` for parallel work even when `--exclusive` reserves the entire worker. Take `host` and `job_id` from the actual launch.

## Worker availability

Open [**Settings → Machines**](screenshots/workers.png). Click **Manage** beside the worker, choose an availability mode and click **Save**.

| Mode | What this Fleet client does |
| --- | --- |
| Active (`active`) | Starts jobs within working hours when resources allow. |
| Drain (`drain`) | Pauses new launches and indicates when existing jobs have finished. |
| Maintenance (`maintenance`) | Pauses launches while monitoring stays on. |
| Off (`off`) | Pauses launches and background polling. The worker stays powered on. |

Existing jobs continue in every mode. These rules apply to clients using the updated software and the same `hosts.json`. A different computer with a separate catalog can still submit jobs.

![Availability and hours](screenshots/infrastructure.png)

[Dark appearance](screenshots/infrastructure-dark.png) · [Resource limits](screenshots/limits.png)

Schedules use the client's local time. Each interval includes its start, excludes its end and may wrap past midnight. A timed pause returns to `active` on expiry. Any daily schedule still applies.

```sh
fleet policy HOST --json
fleet policy HOST --mode drain --minutes 60
fleet policy HOST --mode active --hours 22:00-07:00
fleet policy HOST --hours off
```

Replace `HOST` with a name from `fleet hosts`. The first command only inspects the rules. The remaining examples change them. Pass `--revision` with the last `settings.revision` to reject a stale edit. Reload the rules if another process changed them.

The **Limits** tab sets concurrent slots, the CPU load threshold and minimum free memory and disk space. These thresholds apply when accepting work. They do not cap a running process.

```sh
fleet policy HOST --slots 2 --cpu 85 --ram 8 --disk 20 --limits strict
fleet status --compact --json
```

RAM and disk values use GiB. Strict mode checks both even for a named worker. Use `--cpu 0` to clear the CPU threshold. Check `admission_blocked` for the reason a worker cannot accept a new job.

## Project sync

> Fleet clients enforce project restrictions starting with version 0.25.0. Older clients ignore `allowed_projects`.

By default all projects can sync to a worker. Open **Settings → Machines → Manage → Projects**. Click **Selected only**, add the folders on this Mac and click **Save**. An empty selection blocks all project syncs.

The following command replaces the entire list for one worker. Repeat `--allow-project` for each folder in the same command.

```sh
fleet policy HOST --allow-project ~/work/catalog --allow-project ~/work/search
```

Fleet stores absolute physical paths in the worker's `allowed_projects` array in `hosts.json`. Use `pwd -P` if you edit the file by hand. An entry matches the exact local source after Fleet resolves symbolic links. Add a separate entry to sync a subfolder on its own or another Git worktree. A full project sync still includes its contents under the normal sync filters.

`fleet run --sync` skips workers that cannot accept the source. A named worker or `fleet sync` rejects the copy before transfer. The rule applies to previews, `--ref`, `--force` and `--no-profile`. The `--project` label has no effect on access.

Use `fleet policy HOST --projects none` to set `allowed_projects` to `[]`. Use `--projects all` to remove the field. The rule applies to copies from this client. It leaves commands without sync and existing jobs available.

A change to the worker’s settings during sync can cancel the launch. [Review the settings and repeat worker selection](operations.md#recover-from-interruptions).

## Storage

Install the [worker agent](worker-agent.md) from 0.10.0 or later first. Open **Storage** or preview disk use with the read-only command below.

```sh
fleet storage HOST --days 14 --json
```

![Storage preview](screenshots/storage.png)

Automatic cleanup is off by default. Choose 7, 14 or 30 days in the app or set a period with `fleet policy HOST --cleanup-days 14`. The local monitoring daemon then checks the worker at startup and every ten minutes. It skips busy workers and workers outside working hours. Review the settings again if the SSH destination changes.

Cleanup removes recorded disposable copies of failed jobs after this period. On a low disk it does not wait. If the worker has less free space than twice the **Free disk** limit, the oldest copies go first until there is enough space again. With the default limit of 15 GiB, this starts below 30 GiB. Every copy stays for at least an hour. An older worker agent uses only the period.

Fleet preserves changed copies and `--keep` copies. Shared workspaces, logs and files in `$FLEET_OUT` remain intact. Files that a container created as another user can remain too. For a manual cleanup, review the target and size before clicking **Clean up…** and confirming removal.

Review each project's Cargo cache separately. A changed cache requires a fresh preview. Automatic cleanup leaves Cargo caches, shared package caches and Docker data alone. To turn off automatic cleanup, run `fleet policy HOST --cleanup-days 0`.

## Monitoring at login

The installer leaves this option off. Choose **Settings → Monitoring → Start daemon at login** on macOS or run `fleet autostart enable`. This requires the managed CLI and the default worker catalog, state directory and SSH command.

This setting takes effect at the next login. To start monitoring immediately, run `fleet daemon start`. Check the setting with `fleet autostart status --json`. Use `fleet autostart disable` to cancel future starts. An already running daemon stays up.
