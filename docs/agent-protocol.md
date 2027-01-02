# Fleet agent protocol

[Русский](agent-protocol.ru.md) · [Set up a worker](worker-agent.md) · [Measurements](performance.md)

The CLI reuses an existing SSH connection for fresh reads. A worker can still run jobs without either background process. Start both monitors explicitly to enable the shared connection.

```text
status / top / app -> daemon -> latest valid snapshot
jobs / logs / wait -> daemon <==== SSH ====> stream 1 -> job files
pull               -> daemon <==== same ===> stream 1 -> manifest + small files
                   -> rsync --------------------------> other files
run                -> separate SSH --------> stage 1 or sh -s -> runner.sh
```

## Connection and compatibility

The daemon starts `fleet-agent stream 1` with `FLEET_READ_RPC=1`. An upgraded relay answers with `{"rpc":1,"stage":1}`, after 0.36.1 with `{"rpc":1,"stage":1,"files":1}`. An older relay sends only snapshots. A 0.4.0 daemon never requests the extension. Blank lines acknowledge snapshots in either mode. A worker must supply a valid snapshot before the daemon accepts read requests. The [wire types](../crates/core/src/monitor/daemon/protocol.rs) use newline-delimited JSON.

Remote procedure calls (RPC) let several clients ask for data at the same time. Requests carry a sequence number scoped to the current connection. Replies can arrive out of order. When that connection closes the daemon drops its queue and pending requests. Each client can resume its own read over direct SSH.

| Command | What the relay reads |
| --- | --- |
| `jobs` | Running processes and the requested tail of the history file, independent of the last snapshot |
| `logs` | Last lines of a log, including non-UTF-8 data |
| `logs -f`, `wait`, foreground `run` | Log bytes after the last delivered offset and the result after slot release |
| `pull` | The stored result manifest, together with [small files](#small-files-in-the-pull-reply-after-0361). The client still checks paths, sizes and hashes. |
| Lookup by ID | Presence of job, result, log or start marker on each worker |

The relay accepts job IDs and fixed operations. It cannot run commands or read arbitrary paths through this protocol. The local daemon checks the catalog entry and SSH target. A request may be up to 4 KiB, a frame up to 2 MiB and a log chunk up to 256 KiB. Each connection supports 16 in-flight requests. A watch waits at most one second per request. A larger tail, a full queue, a missing result that requires history recovery or an expired connection triggers the existing direct SSH path. Filtered streams switch to the line reader at an unfinished line.

### Workers without an answer

On the local socket the daemon answers `{"unreachable":{"error":"...","age_ms":1200}}` instead of a snapshot or a read if its own SSH could not reach the worker. Commands that show the state of the pool or look for a job by its ID use this answer. An older client cannot read it and falls back to direct SSH, as it does for a missing snapshot. A newer client treats the empty answer of an older daemon the same way. The agent and the SSH stream do not change. [Rules for this answer](monitoring.md#when-a-worker-does-not-answer)

## Optional stream compression

The daemon requests compression with `FLEET_READ_RPC=1`, `FLEET_WIRE_ZLIB=1` and `FLEET_WIRE_LZ4=1`. A 0.5.0 peer on either end keeps the stream in plain JSON. A development peer that only supports zlib uses the existing `z1:` format for eligible messages. Requests and heartbeats keep their original format.

| Snapshot or reply size | Encoding when both peers support LZ4 |
| --- | --- |
| Under 2,048 bytes | Plain JSON line |
| 2,048–8,191 bytes | `z1:` followed by Base64 of the level 1 zlib stream and a newline |
| 8,192 bytes or more | `l1:<N>\n` followed by exactly N binary bytes. The first four bytes give the original JSON length as a little-endian unsigned integer. The remaining bytes form one LZ4 block. |

The relay sends plain JSON whenever the encoded frame including its header would save no bytes. The daemon reads the entire frame under one deadline and checks both lengths before allocating buffers. The 2 MiB limit includes the wire header or the final newline of the expanded JSON. The `saved_bytes` counter includes header costs and excludes SSH overhead and file transfers.

## Binary log replies after 0.6.0

The 0.7.0 daemon also sets `FLEET_WIRE_TAIL=1` on the SSH command. This requires all three flags above. A 0.6.0 daemon omits the extra flag. A 0.6.0 agent ignores it. Either combination keeps the previous framing.

For a one-off `logs` reply of 2,048–262,144 raw bytes, the relay writes `t1:<seq>:<N>\n` followed by N bytes. The sequence number identifies the request. The block starts with a four-byte little-endian decoded length and contains LZ4-compressed log bytes. The daemon checks the frame limit and the 256 KiB output limit. It restores the local Base64 reply and counts savings against that complete JSON line, including the newline.

Each stream keeps the last eligible raw block and its compressed bytes. The relay rereads the file on every request and compares the bytes before reuse. A same-size edit invalidates reuse. Short replies, `logs -f` updates, `wait` and monitoring snapshots keep their previous formats. [SSH measurements](performance.md#ssh-log-reads-after-060)

## Small files in the `pull` reply after 0.36.1

If the greeting of the agent contains `"files":1`, the daemon can send it `{"op":"files","id":"JOB_ID"}`. The reply has the usual format and compression. It holds the manifest in `job` and one entry per file in `files`, in the order of the manifest: the permissions, the modification time and the contents. In `contents`, each character from U+0000 to U+00FF stands for one byte.

Snapshots and logs wait behind such a reply, so it stays short. The compressed reply takes at most 8 KiB. At 12 KB/s this is 0.7 seconds. A log read waits up to two, so a snapshot can also pass before and after the files. The result may have up to 256 files and 64 KiB before compression. The daemon asks each worker for the files of one job at a time.

In all other cases the agent or the daemon replies with the manifest alone, and the CLI downloads the files with rsync:

- The result is larger or has subdirectories, or the files of another job are on the way.
- A file changed after the end of the job, or a link took the place of a file or of the result directory. The agent opens both without following links and compares SHA-256.
- A file has a set-user-ID, set-group-ID or sticky bit, or belongs to another group than the result directory.
- The agent is older. The daemon then never sends it the new request. An older daemon closes the local connection after this request, and the CLI asks it for the manifest.

The CLI also uses rsync if it runs as root, because rsync then copies the owner of the files. The permissions of the result do not depend on the way of the download. Until the download is complete, only the user can enter the temporary directory.

## Launch and recovery

The CLI asks the local daemon whether the worker supports `stage 1`. A separate SSH invocation carries either a [JSON job specification](../crates/cli/src/stage.rs) up to 1 MiB or a script prepared by the CLI. Both formats use the same admission lock, slot rules and runner. Named locks and source change capture use the script. Automatic selection and cleanup still query workers directly.

An exclusive launch (`--exclusive`) can use the compact format without `--force`. The daemon checks the worker name and SSH target. A single fresh observation must confirm `stage 1` and an exact agent version match with the CLI. If the daemon cannot confirm both, including with an older agent, the CLI sends the script.

The installed agent can change while the monitoring connection stays open. Before passing a compact exclusive request to the agent, the worker checks the installed binary’s version and the digest of its launch templates. If this check fails, the worker returns exit code 78 with a one-time refusal marker. Only this exact reply lets the CLI send its script once to the same worker. When invoked, the agent checks the requested version again.

For an exclusive job, the CLI treats exit code 75 as an admission refusal only with `FLEET_BUSY:` or `FLEET_LOCKED:` and no acknowledgment. If the agent fails after the check or the acknowledgment is lost, the CLI does not resubmit the job, even with `--wait-lock`. For `unconfirmed=true`, use the original `host` and `job_id` with `fleet wait HOST JOB_ID --json`. Keep that pair if you stop either monitor. Running jobs continue.

## Measure a change

Check `fleet daemon status --json` for each worker. The `rpc` flag indicates availability. The `rpc_requests` counter tracks requests sent. The `rx_bytes` and `tx_bytes` counters cover the whole shared stream, including heartbeats and snapshots. They exclude direct sessions, file transfers and SSH overhead. Take differences between readings on the same daemon and catalog entry.

For the separate submission, [`fleet stats HOST --job JOB_ID --json`](commands.md#job-submission-timings) can report the request size in `submit_details.request_bytes`. These statistics record the size and timings without storing the request or the worker’s reply.

Build the CLI, agent and [benchmark](../crates/cli/examples/agent_bench.rs) in release mode. The benchmark creates a private worker home, runs the actual binaries with a local transport and stops its own monitors. Give it a directory containing both `fleet` and `fleet-agent` for the current platform.

```sh
cargo build --locked --release -p fleet-next-rs --bins --example agent_bench
bin="${CARGO_TARGET_DIR:-target}/release"
"$bin/examples/agent_bench" "$bin" 35
```

Use the same benchmark binary with a separate directory containing the previous pair for comparison. [Results and measurement boundaries](performance.md)
