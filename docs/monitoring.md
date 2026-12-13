# Monitoring a Fleet worker pool

[Back to Fleet](../README.md) · [Русский](monitoring.ru.md)

Fleet can read worker status over a new SSH command on every refresh or share a long-lived observation stream. The second mode is optional. It covers the live app, `fleet top` and `fleet status`. It never schedules a job.

## Turn monitoring on or off

1. Check direct access with `fleet status --direct --json`. Fix any SSH errors before starting the monitor.
2. Run `fleet daemon start` or enable **Settings → Monitoring → Background monitoring** in Fleet Next Live.
3. Run `fleet daemon status`. Allow time for the first reading. A worker switches from direct SSH to streaming independently of the others.

![Monitoring settings with three connected workers](screenshots/monitoring.png)

Run `fleet daemon stop` to close the monitoring streams. Stopping the daemon does not stop jobs, delete logs or change the catalog. Closing the app leaves the daemon running. The installer does not register a login service. Start it again after restarting your computer. Use `fleet daemon serve` for foreground operation and startup diagnostics.

## Data flow

```text
UI or status client -> local Unix socket -> Rust daemon
                                               |
                                    one SSH session per worker
                                               |
                                      Python 3 observer
                                               |
                                 read-only shell probe + job files
```

The local daemon runs as the current user. It stores the most recent reading for each worker in memory. It opens no TCP port. It creates a private `daemon/` directory under `FLEET_STATE_DIR`, normally `~/.local/state/fleet/daemon/`. The socket and process lock are scoped to the catalog path and SSH executable. The client also checks the worker name and SSH target when requesting a reading.

The observer uses Python 3 and the existing [shell probe](../crates/core/src/monitor/probe.sh). Fleet sends the observer over SSH for the lifetime of the connection. It installs no worker package or persistent service. The observer stops on EOF or after 40 seconds without a signal from the client. The job runner runs separately.

| What changes | How Fleet reacts |
| --- | --- |
| Job directory, exclusive lock or history | The observer checks file metadata twice per second. A change triggers a new probe. |
| CPU, RAM, disk, Docker and processes | The observer also refreshes every 3 seconds with active or starting jobs and every 15 seconds otherwise. |
| Data becomes old | Readings expire after 7 seconds with active slots or 20 seconds when idle. Fleet uses direct SSH for that worker. |
| The connection drops | The daemon discards that reading and retries after 1, 2, 4 seconds and so on, up to 60 seconds. |
| The catalog changes | Every 3 seconds the daemon reconciles names and SSH targets. An invalid catalog suspends streams until corrected. |

The full `fleet status --json` response has a `transport` field per host. A value of `daemon` means Fleet used a recent reading. A value of `ssh` means a direct probe. Use `--direct` to force a new reading. Requests for more than 12 history entries or a nondefault timeout also bypass the daemon. The compact response keeps its original fields.

Automatic selection, slot admission, job control, log following, transfers and cleanup do not rely on cached readings. A worker with no observer can still run jobs. The simulator never connects to this socket.

## Events

```sh
fleet daemon events --json
```

The command prints one JSON object per line. A new subscription starts with `{"kind":"ready","host":null}`. Read a full status after subscribing. Treat each event as a reason to read the latest state. The stream is not a permanent job history.

| Event | Meaning |
| --- | --- |
| `connected`, `disconnected` | A worker supplied its first valid reading or lost its stream. |
| `jobs` | Running job IDs, starting slots or the latest completed job changed. |
| `metrics` | A new reading arrived with the same job signature. |
| `catalog` | A worker was added, removed or retargeted. |
| `heartbeat` | The local stream had no event for ten seconds. |
| `resync` | A slow subscriber missed updates. Request a full status again. |

After a daemon restart, CLI subscribers must reconnect. The app reconnects automatically. Pausing auto-refresh only pauses the app's display. macOS banners also require the app to be running with notifications enabled.

## Diagnose a problem

| Symptom | Check |
| --- | --- |
| The app and CLI disagree | Compare the absolute catalog, state directory and SSH executable. Finder can start apps without your shell environment. |
| A worker stays on direct SSH | Compare `fleet daemon status --json` with `fleet status HOST --direct --json`. Check that Python 3 is available to non-interactive SSH and the shell prints no startup banner. |
| The daemon will not start | Run `fleet daemon serve`. Check that the socket directory is private, user-owned and short enough for a Unix socket. |
| A reading looks stale | Use `fleet status HOST --direct --history 12 --json`. Check `age_ms` and `retries` in `fleet daemon status --json`. |
| Upgrading a running daemon | Stop the old daemon before updating. Restart it with the upgraded CLI and compare the reported version with `fleet --version`. |
