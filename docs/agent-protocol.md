# Agent protocol in Fleet 0.5.0

[Русский](agent-protocol.ru.md) · [Set up a worker](worker-agent.md) · [Measurements](performance.md)

The CLI reuses an existing SSH connection for fresh reads. A worker can still run jobs without either background process. Start both monitors explicitly to enable the shared connection.

```text
status / top / app -> daemon -> latest valid snapshot
jobs / logs / wait -> daemon <==== SSH ====> stream 1 -> job files
pull               -> daemon <==== same ===> stream 1 -> manifest
                   -> rsync --------------------------> files + SHA-256 check
run                -> separate SSH --------> stage 1 or sh -s -> runner.sh
```

## Connection and compatibility

The daemon starts `fleet-agent stream 1` with `FLEET_READ_RPC=1`. An upgraded relay answers with `{"rpc":1,"stage":1}`. An older relay sends only snapshots. A 0.4.0 daemon never requests the extension. Blank lines acknowledge snapshots in either mode. A worker must supply a valid snapshot before the daemon accepts read requests. The [wire types](../crates/core/src/monitor/daemon/protocol.rs) use newline-delimited JSON.

Remote procedure calls (RPC) let several clients ask for data at the same time. Requests carry a sequence number scoped to the current connection. Replies can arrive out of order. When that connection closes the daemon drops its queue and pending requests. Each client can resume its own read over direct SSH.

| Command | What the relay reads |
| --- | --- |
| `jobs` | Running processes and the requested tail of the history file, independent of the last snapshot |
| `logs` | Last lines of a log, including non-UTF-8 data |
| `logs -f`, `wait`, foreground `run` | Log bytes after the last delivered offset and the result after slot release |
| `pull` | The stored result manifest. The client still checks paths, sizes and hashes. |
| Lookup by ID | Presence of job, result, log or start marker on each worker |

The relay accepts job IDs and fixed operations. It cannot run commands or read arbitrary paths through this protocol. The local daemon checks the catalog entry and SSH target. A request may be up to 4 KiB, a frame up to 2 MiB and a log chunk up to 256 KiB. Each connection supports 16 in-flight requests. A watch waits at most one second per request. A larger tail, a full queue, a missing result that requires history recovery or an expired connection triggers the existing direct SSH path. Filtered streams switch to the line reader at an unfinished line.

## Optional compression in development builds

The daemon sets `FLEET_WIRE_ZLIB=1` alongside `FLEET_READ_RPC=1`. The relay requires both flags. An older daemon never asks for compression and an older relay ignores the new flag. Either combination retains plain JSON.

For each snapshot or reply of at least 2,048 bytes, the relay uses zlib level 1 and Base64. It sends a `z1:` line only when the entire encoded line is smaller. Each line is independent. The daemon enforces the 2 MiB limit on both wire and expanded frames. `saved_bytes` counts the difference between original bytes and received bytes before SSH framing.

## Launch and recovery

The CLI asks the local daemon whether this worker announced `stage 1`. It sends a [JSON job specification](../crates/cli/src/stage.rs) up to 1 MiB to `fleet-agent stage 1` over a separate SSH invocation. In all other cases it renders the existing script locally. Both paths use the same admission lock, slot rules, environment, runner and job ID. Automatic selection and cleanup still query workers directly.

A missing acknowledgment leaves the outcome uncertain. Check the reported worker and ID with `fleet jobs HOST --history 12` or `fleet wait HOST JOB_ID` before retrying. Only an explicit admission refusal permits automatic resubmission. Closing either monitor leaves running jobs intact.

## Measure a change

Check `fleet daemon status --json` for each worker. The `rpc` flag indicates availability. The `rpc_requests` counter tracks requests sent. The `rx_bytes` and `tx_bytes` counters cover the whole shared stream, including heartbeats and snapshots. They exclude direct sessions, file transfers and SSH overhead. Take differences between readings on the same daemon and catalog entry.

Build the CLI, agent and [benchmark](../crates/cli/examples/agent_bench.rs) in release mode. The benchmark creates a private worker home, runs the actual binaries with a local transport and stops its own monitors. Give it a directory containing both `fleet` and `fleet-agent` for the current platform.

```sh
cargo build --locked --release -p fleet-next-rs --bins --example agent_bench
bin="${CARGO_TARGET_DIR:-target}/release"
"$bin/examples/agent_bench" "$bin" 35
```

Use the same benchmark binary with a separate directory containing the previous pair for comparison. [Results and measurement boundaries](performance.md)
