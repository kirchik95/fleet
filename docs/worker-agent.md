# Set up a Fleet worker agent

[Русский](worker-agent.ru.md) · [Monitoring](monitoring.md) · [Jobs and files](operations.md)

Fleet can run jobs, verify files and read status directly over SSH on a worker without an agent. Install `fleet-agent` to use the Rust job helpers and to share monitoring across clients. Starting the monitor is a separate step. Replace `builder` below with a name from `fleet hosts`.

To [capture source changes](commands.md#review-source-changes), install `fleet-agent` 0.25.0 or later. You can leave monitoring off.

```text
fleet status / Fleet Next Live / jobs / logs / wait / pull (manifest, small files)
         |
    fleet daemon --- SSH ---> fleet-agent stream 1 ---> v1.sock ---> fleet-agent serve

fleet run ---------- SSH ---> stage 1 or sh -s ---> runner.sh ---> supervise / artifacts
```

Fleet also supports [first installation in Fleet Next Live](monitoring.md#add-a-worker-and-install-the-agent). It uses two optional checks in `fleet agent install`. Pass `--if-missing-at SSH_TARGET` with the exact catalog name and the `ssh` value from `fleet agent status HOST --json` to prevent replacement or installation at a changed target. Pass `--sha256 DIGEST` from the trusted manifest to check the local file before transfer. Omit `--if-missing-at` for an intentional upgrade.

## Install a matching binary

Use a trusted binary built from the same Fleet release for the worker's OS and CPU. For instance, an Apple Silicon Mac and an x86-64 Linux worker need different binaries. The worker needs a Rust toolchain only if you build there. Check SSH with `fleet status builder --direct`.

**Use a release archive.** Both [Fleet 0.36.1 archives](https://github.com/kirchik95/fleet/releases/tag/v0.36.1) include both worker binaries. Check the hashes in the extracted directory before installing. On Linux you can substitute `sha256sum -c SHA256SUMS` for `shasum -a 256 -c SHA256SUMS`. For an Apple Silicon worker, replace `linux-x86_64` with `macos-arm64`.

```sh
(cd dist/agents && shasum -a 256 -c SHA256SUMS)
fleet agent install builder --binary ./dist/agents/linux-x86_64/fleet-agent
```

For an active agent, run `fleet agent restart builder` after installation. See [Upgrade or stop](#upgrade-or-stop).

**Build on the worker.** From the Fleet repository, run the following command on the client.

```sh
fleet run --host builder --sync --isolated --no-profile --bg --json -- \
  'cargo build --locked --release --bin fleet-agent && cp "${CARGO_TARGET_DIR:-target}/release/fleet-agent" "$FLEET_OUT/"'
```

Use the returned job ID instead of `JOB_ID`. Wait for `status=finished` and `exit_code=0` before pulling the file. If `wait` reports `status=timeout`, repeat the wait with the same ID.

```sh
fleet wait builder JOB_ID --timeout 600 --json
fleet pull builder JOB_ID
fleet agent install builder --binary fleet-out/builder/JOB_ID/fleet-agent
```

**Build locally for a matching worker.** If the client and worker use the same platform, you can build and install directly.

```sh
cargo build --locked --release --bin fleet-agent
fleet agent install builder --binary "${CARGO_TARGET_DIR:-target}/release/fleet-agent"
```

The installer checks SHA-256, protocol and version before replacing `~/.local/share/fleet/agent/fleet-agent`. It refuses to overwrite an unmanaged file. A first install leaves monitoring disabled. Individual jobs can now use this binary for time limits, process groups and file checksums. Without it, Fleet uses Bash and `sha256sum` or `shasum`.

## Enable and verify monitoring

```sh
fleet agent start builder
fleet agent status builder --json
fleet daemon start
fleet daemon status --json
```

Check `running` and `enabled` in the agent status. The local daemon reports `connected` and `agent_version` after the first reading. A retry can take up to 60 seconds after a missing or stopped agent. Check `fleet status builder --json` for `transport=daemon`. A missing or stale stream falls back to direct SSH for that worker.

The monitor runs as the SSH user. It stores `enabled`, `v1.lock` and the private Unix socket `v1.sock` under `~/.local/state/fleet/agent/`. It opens no TCP port and registers no system service. It survives the SSH connection and pauses probes when the last subscriber disconnects. After a reboot, the first subscription starts an enabled monitor.

Since 0.5.0, the daemon and agent negotiate read requests on the existing stream. Check `workers[].rpc` in `fleet daemon status --json`. A value of `false` is expected with agents older than 0.5.0. [Protocol and benchmark](agent-protocol.md)

## Upgrade or stop

Check the [installed versions](screenshots/updates.png) before upgrading. Use [Settings → Updates](fleet-settings.md#update-fleet) to update installed agents together. To install a local binary or change monitoring on a single worker, use the commands below.

| Goal | Action |
| --- | --- |
| Upgrade an active agent | Repeat the install with a matching binary. Run `fleet agent restart builder`. Compare `version` and `installed_version` in `fleet agent status builder --json`. |
| Disconnect this client's daemon | Run `fleet daemon stop`. Other clients can keep reading the worker. |
| Disable monitoring for this worker account | Run `fleet agent stop builder`. This disables automatic startup and leaves the installed job helpers available. |
| Check a reading independently | Run `fleet status builder --direct --json`. |

Running jobs are independent of both monitors. Keep the host and job ID for `fleet wait` and `fleet pull`.
