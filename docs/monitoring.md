# Monitoring a Fleet worker pool

[Back to Fleet](../README.md) · [Русский](monitoring.ru.md)

Fleet can read worker status over a new SSH command on every refresh or share a long-lived observation stream. The second mode is optional. It serves the live app, `fleet top` and `fleet status`. With compatible agents the same connection also carries fresh job reads. It never schedules a job.

The [Machines and Map views](fleet-settings.md#machines-and-map) work with either mode. A worker can be online even if its agent is off. Open **Settings → Monitoring** to check its stream.

## Turn monitoring on or off

1. Check direct access with `fleet status --direct --json`. Fix any SSH errors before starting the monitor.
2. On each worker where you want streaming, [install the agent](worker-agent.md) and run `fleet agent start HOST`. Then run `fleet daemon start` on the client or enable **Settings → Monitoring → Background monitoring** in Fleet Next Live.
3. Run `fleet daemon status`. Allow time for the first reading. A worker switches from direct SSH to streaming independently of the others.

Run `fleet daemon stop` to close the monitoring streams. Stopping the daemon does not stop jobs, delete logs or change the catalog. Closing the app leaves the daemon running. By default, start it again after restarting your computer. Fleet 0.10.0 adds [opt-in startup at login on macOS](infrastructure.md#monitoring-at-login). Use `fleet daemon serve` for foreground operation and startup diagnostics.

## Add a worker and install the agent

Fleet Next Live 0.35.1 can install its bundled agent on Apple Silicon Macs and x86-64 Linux workers with glibc. Set up SSH access without an interactive prompt first. For an existing agent, use [Settings → Updates](fleet-settings.md#update-fleet) or the [CLI](worker-agent.md#upgrade-or-stop).

1. Open **Settings → Machines → Add machine**. Enter an SSH alias or `user@host`. Turn on **Set up the agent after adding this worker**. This option starts off.
2. Click **Probe via SSH**. Review the detected settings and click **Add and set up**. Fleet saves the worker and checks its agent status.
3. Check the SSH target, platform and version in **Monitoring**. Click **Install** to transfer the agent. **Cancel** keeps the worker in the catalog.

For an existing worker, open **Settings → Monitoring → Manage** and choose **Install**. Fleet leaves an existing installation in place. If the bundle lacks a matching agent, use direct SSH or the [CLI installer](worker-agent.md). To share a connection after installation, choose **Start** and enable **Background monitoring** on the Mac.

| [Add a worker · dark](screenshots/add-worker-dark.png) | [Confirm an installation · dark](screenshots/install-agent-dark.png) |
| --- | --- |
| [![Add a worker](screenshots/add-worker.png)](screenshots/add-worker.png) | [![Confirm the SSH target and agent](screenshots/install-agent.png)](screenshots/install-agent.png) |

## Manage a worker agent

Since Fleet 0.6.0, you can control installed agents in the Mac app. The [CLI controls](worker-agent.md) remain available.

1. Click the connection indicator in the title bar or open **Settings → Monitoring**.
2. Click **Manage** beside a worker. Fleet reads its agent status over SSH. When background monitoring is on, the expanded row also shows traffic counters. **Check** refreshes this reading.
3. Check the worker name and confirm **Start**, **Stop** or **Restart**.

Stopping disables monitoring for all clients of this worker account. Restarting reconnects those clients. Both leave jobs running. To stop monitoring only on this Mac, turn off **Background monitoring**.

![Agent controls and transfer counters](screenshots/monitoring.png)

[View the light appearance](screenshots/monitoring-light.png)

## Data flow

```text
UI or status client -> local Unix socket -> Rust daemon
                                               |
                                    one SSH session per worker
                                               |
                                      Rust worker agent
                                               |
                                 read-only shell probe + job files
```

The local daemon runs as the current user. It stores the most recent reading for each worker in memory. It opens no TCP port. It creates a private `daemon/` directory under `FLEET_STATE_DIR`, normally `~/.local/state/fleet/daemon/`. The socket and process lock are scoped to the catalog path and SSH executable. The client also checks the worker name and SSH target when requesting a reading.

Each client daemon connects over SSH using `fleet-agent stream 1`. The relay subscribes to a private Unix socket on the worker. The agent runs the [same shell probe](../crates/core/src/monitor/probe.sh) as direct SSH and shares its results across clients. The relay closes on EOF or after 40 seconds without a heartbeat. The agent outlives the relay and stops probing when no clients remain.

Use `fleet agent status HOST --json` to see the running version, process ID and subscriber count. `fleet agent stop HOST` disables the worker monitor for all clients of this worker account. `fleet daemon stop` disconnects just this client daemon. Both leave jobs running. After a worker reboot, the first subscription starts an enabled agent.

| What changes | How Fleet reacts |
| --- | --- |
| Job directory, exclusive lock or history | The agent checks file metadata twice per second. A change triggers a new probe. |
| CPU, RAM, disk, Docker and processes | The agent also refreshes every 3 seconds with active or starting jobs and every 15 seconds otherwise. |
| Data becomes old | Readings expire after 7 seconds with active slots or 20 seconds when idle. Fleet uses direct SSH for that worker. |
| The connection drops | The daemon discards that reading and retries after 1, 2, 4 seconds and so on, up to 60 seconds. A client that asks for the worker shortens the pause. |
| The catalog changes | Every 3 seconds the daemon reconciles names and SSH targets. An invalid catalog suspends streams until corrected. |
| Many clients ask at once | Short requests wait for a turn. Up to 512 subscriptions and job reads run beside them. Above that limit the client uses direct SSH. When all places are taken, the daemon closes connections that have not sent a request. |
| The process has few open files left | At startup the daemon raises its soft limit to 10,240 or to the hard limit. If the hard limit is too low for all workers, the last ones in the catalog use direct SSH. Workers in the `off` mode do not count. |

### When a worker does not answer

`status`, `top`, `jobs`, the app and the MCP server do not repeat a connection that the daemon has just tried. They show the worker as unreachable at once, with the error from SSH and the age of the last attempt. In JSON the row has `"reachable":false`, `error` and `last_try_s`. `fleet daemon status --json` shows the same age as `last_try_ms`. MCP gives the age and a short reason without the text from SSH.

- Such a request also wakes the daemon. It tries the worker again at once, but at most every 2 seconds however many clients ask. The first worker that returns wakes the others. After an outage the first command can still show a worker as unreachable, and the next one shows it online.
- The daemon says "unreachable" only if SSH could not open a connection, or if a silent worker did not answer a separate SSH check within 9 seconds. At most 8 of these checks run at the same time. Fleet uses direct SSH as before if the daemon has just started, has not reached any worker yet, or made its last attempt more than 90 seconds ago. The same applies if the agent is missing or stopped and if SSH refused the login.
- Automatic selection, `run --host NAME`, `pick`, `wait`, `logs`, `pull`, `kill` and `status --direct` always try the worker themselves. A [search for a job ID without a host](commands.md#follow-a-job) asks an unreachable worker again too. It waits only 0.3 seconds for this answer if one worker has the record of the finished job and all the others have answered.

The full `fleet status --json` response has a `transport` field per host. A value of `daemon` means Fleet used a recent reading. A value of `ssh` means a direct probe. Use `--direct` to force a new reading. Requests for more than 12 history entries or a nondefault timeout also bypass the daemon. The compact response keeps its original fields.

Automatic selection, slot admission, job control, log following, transfers and cleanup do not rely on cached readings. A worker with no agent can still run jobs. The simulator never connects to this socket.

## Live job reads

Since 0.6.0, the daemon also reports `saved_bytes`, the cumulative difference between original and compressed incoming bytes. All counters exclude rsync and separate SSH commands.

Since 0.5.0, `fleet daemon status --json` reports `rpc`, `rpc_requests`, `rx_bytes` and `tx_bytes` for each worker. The counters include stream frames and heartbeats before SSH encryption. They persist across reconnects for the same catalog entry. Restarting the daemon or editing the entry resets them.

`jobs`, `logs`, `wait` and manifest lookups use the relay on demand. A stream failure causes direct SSH fallback. The CLI sends a launch only over its own SSH invocation. [Protocol, limits and benchmarks](agent-protocol.md)

## Events

```sh
fleet daemon events --json
```

The command prints one JSON object per line. A new subscription starts with `{"kind":"ready","host":null}`. Read a full status after subscribing. Treat each event as a reason to read the latest state. The stream is not a permanent job history.

| Event | Meaning |
| --- | --- |
| `connected`, `disconnected` | A worker supplied its first valid reading or lost its stream. |
| `reachable` | The daemon no longer counts the worker as unreachable. Its agent can still be missing or stopped. |
| `jobs` | Running job IDs, starting slots or the latest completed job changed. |
| `metrics` | A new reading arrived with the same job signature. |
| `catalog` | A worker was added, removed or retargeted. |
| `heartbeat` | The local stream had no event for ten seconds. |
| `resync` | A slow subscriber missed updates. Request a full status again. |

After a daemon restart, CLI subscribers must reconnect. The app reconnects automatically. With auto-refresh enabled, it requests a full snapshot on `ready` and `resync`, including workers waiting for a retry. Pausing auto-refresh only pauses the app's display. macOS banners also require the app to be running with notifications enabled.

## Diagnose a problem

Since 0.8.0, Fleet includes [per-worker diagnostics, updates and local statistics](fleet-settings.md). Open **Settings → Machines → Diagnose** to check one worker.

| Symptom | Check |
| --- | --- |
| The app and CLI disagree | Compare the absolute catalog, state directory and SSH executable. Finder can start apps without your shell environment. |
| A worker stays on direct SSH | Compare `fleet daemon status --json` with `fleet status HOST --direct --json`. Check `fleet agent status HOST --json`, the protocol version and any extra shell output during SSH login. |
| The daemon will not start | Run `fleet daemon serve`. Check that the socket directory is private, user-owned and short enough for a Unix socket. |
| A reading looks stale | Use `fleet status HOST --direct --history 12 --json`. Check `age_ms` and `retries` in `fleet daemon status --json`. |
| Upgrading a running daemon | Stop the old daemon before updating. Restart it with the upgraded CLI and compare the reported version with `fleet --version`. |
