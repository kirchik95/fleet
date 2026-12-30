# Fleet agent protocol

[Русский](agent-protocol.ru.md) · [Set up a worker](worker-agent.md) · [Measurements](performance.md)

The CLI reuses an existing SSH connection for fresh reads. A worker can still run jobs without either background process. Start both monitors explicitly to enable the shared connection.

```text
status / top / app -> daemon -> latest valid snapshot
jobs / logs / wait -> daemon <==== SSH ====> stream 1 -> job files
pull               -> daemon <==== same ===> stream 1 -> manifest + small files
                   -> rsync --------------------------> larger files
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
| `pull` | The stored result manifest, together with the files if they are small. The client still checks paths, sizes and hashes. |
| Lookup by ID | Presence of job, result, log or start marker on each worker |

The relay accepts job IDs and fixed operations. It cannot run commands or read arbitrary paths through this protocol. The local daemon checks the catalog entry and SSH target. A request may be up to 4 KiB, a frame up to 2 MiB and a log chunk up to 256 KiB. Each connection supports 16 in-flight requests. A watch waits at most one second per request. A larger tail, a full queue, a missing result that requires history recovery or an expired connection triggers the existing direct SSH path. Filtered streams switch to the line reader at an unfinished line.

## Optional stream compression

The daemon requests compression with `FLEET_READ_RPC=1`, `FLEET_WIRE_ZLIB=1` and `FLEET_WIRE_LZ4=1`. A 0.5.0 peer on either end keeps the stream in plain JSON. A development peer that only supports zlib uses the existing `z1:` format for eligible messages. Requests and heartbeats keep their original format.

| Snapshot or reply size | Encoding when both peers support LZ4 |
| --- | --- |
| Under 2,048 bytes | Plain JSON line |
| 2,048–8,191 bytes | `z1:` followed by Base64 of the level 1 zlib stream and a newline |
| 8,192 bytes or more | `l1:<N>\n` followed by exactly N binary bytes. The first four bytes give the original JSON length as a little-endian unsigned integer. The remaining bytes form one LZ4 block. |

The relay sends plain JSON whenever the encoded frame including its header would save no bytes. The daemon reads the entire frame under one deadline and checks both lengths before allocating buffers. The 2 MiB limit includes the wire header or the final newline of the expanded JSON. The `saved_bytes` counter includes header costs and excludes SSH overhead and transfers with rsync.

## Binary log replies after 0.6.0

The 0.7.0 daemon also sets `FLEET_WIRE_TAIL=1` on the SSH command. This requires all three flags above. A 0.6.0 daemon omits the extra flag. A 0.6.0 agent ignores it. Either combination keeps the previous framing.

For a one-off `logs` reply of 2,048–262,144 raw bytes, the relay writes `t1:<seq>:<N>\n` followed by N bytes. The sequence number identifies the request. The block starts with a four-byte little-endian decoded length and contains LZ4-compressed log bytes. The daemon checks the frame limit and the 256 KiB output limit. It restores the local Base64 reply and counts savings against that complete JSON line, including the newline.

Each stream keeps the last eligible raw block and its compressed bytes. The relay rereads the file on every request and compares the bytes before reuse. A same-size edit invalidates reuse. Short replies, `logs -f` updates, `wait` and monitoring snapshots keep their previous formats. [SSH measurements](performance.md#ssh-log-reads-after-060)

## Small files in the `pull` reply after 0.35.0

A daemon after 0.35.0 also sets `FLEET_WIRE_FILES=1`. This requires all four flags above. An agent that knows the flag answers with `{"rpc":1,"stage":1,"files":1}`. Only then does the daemon send `{"op":"files","id":"JOB_ID"}`. With an older agent, the daemon asks for the manifest. An older daemon closes the local connection after this query, and the CLI then asks it for the manifest. In both cases the CLI downloads the files with rsync.

The agent sends the files only if there are at most 256 of them, with at most 128 KiB in total. It opens each path component below the output directory of the job and never follows a link. It compares the size and the SHA-256 of each file with the manifest. After a change, or for a file with a set-user-ID, set-group-ID or sticky bit, the reply contains only the manifest, and the CLI uses rsync.

The relay writes `f1:<seq>:<N>\n` followed by N bytes. The block starts with a four-byte little-endian decoded length and contains one LZ4 block. The decoded data is one JSON line with the manifest, the permissions and the times of the files. The contents of the files follow in the order of the manifest. The daemon limits the frame to 2 MiB and the decoded data to 512 KiB.

A snapshot waits while such a block is on the way. Therefore the daemon asks each worker for the files of one job at a time. A `pull` waits at most one second for its turn and then uses rsync. If the files do not arrive within three seconds, the daemon stops these queries until the next connection to the worker.

The CLI writes the files into its staging directory, sets their permissions and times, and checks SHA-256 before it publishes the result.

## Launch and recovery

The CLI asks the local daemon whether the worker supports `stage 1`. A separate SSH invocation carries either a [JSON job specification](../crates/cli/src/stage.rs) up to 1 MiB or a script prepared by the CLI. Both formats use the same admission lock, slot rules and runner. Named locks and source change capture use the script. Automatic selection and cleanup still query workers directly.

An exclusive launch (`--exclusive`) can use the compact format without `--force`. The daemon checks the worker name and SSH target. A single fresh observation must confirm `stage 1` and an exact agent version match with the CLI. If the daemon cannot confirm both, including with an older agent, the CLI sends the script.

The installed agent can change while the monitoring connection stays open. Before passing a compact exclusive request to the agent, the worker checks the installed binary’s version and the digest of its launch templates. If this check fails, the worker returns exit code 78 with a one-time refusal marker. Only this exact reply lets the CLI send its script once to the same worker. When invoked, the agent checks the requested version again.

For an exclusive job, the CLI treats exit code 75 as an admission refusal only with `FLEET_BUSY:` or `FLEET_LOCKED:` and no acknowledgment. If the agent fails after the check or the acknowledgment is lost, the CLI does not resubmit the job, even with `--wait-lock`. For `unconfirmed=true`, use the original `host` and `job_id` with `fleet wait HOST JOB_ID --json`. Keep that pair if you stop either monitor. Running jobs continue.

## Measure a change

Check `fleet daemon status --json` for each worker. The `rpc` flag indicates availability. The `rpc_requests` counter tracks requests sent. The `rx_bytes` and `tx_bytes` counters cover the whole shared stream, including heartbeats and snapshots. They exclude direct sessions, transfers with rsync and SSH overhead. Take differences between readings on the same daemon and catalog entry.

For the separate submission, [`fleet stats HOST --job JOB_ID --json`](commands.md#job-submission-timings) can report the request size in `submit_details.request_bytes`. These statistics record the size and timings without storing the request or the worker’s reply.

Build the CLI, agent and [benchmark](../crates/cli/examples/agent_bench.rs) in release mode. The benchmark creates a private worker home, runs the actual binaries with a local transport and stops its own monitors. Give it a directory containing both `fleet` and `fleet-agent` for the current platform.

```sh
cargo build --locked --release -p fleet-next-rs --bins --example agent_bench
bin="${CARGO_TARGET_DIR:-target}/release"
"$bin/examples/agent_bench" "$bin" 35
```

Use the same benchmark binary with a separate directory containing the previous pair for comparison. [Results and measurement boundaries](performance.md)
