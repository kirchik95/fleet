//! Worker-side Fleet agent. Only monitoring goes through the socket.
//! Job helpers run as independent processes with their own lifetime.
mod changes;
#[cfg(target_os = "macos")]
mod clone;
#[path = "../../exclusions.rs"]
mod exclusions;
mod monitor;
mod reads;
mod relay;
mod runtime;
mod service;
mod storage;
// Share the schema and templates directly. Linking the CLI also loads CoreFoundation on macOS.
#[path = "../../buildinfo.rs"]
mod buildinfo;
#[path = "../../stage.rs"]
mod stage;

use anyhow::{Context, Result, bail, ensure};
use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const PROTOCOL: &str = "1";

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<ExitCode> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["--version"] => println!("fleet-agent {VERSION}"),
        ["--version", "stage", "1", "exclusive"] => println!("{}", stage::exclusive_capability()),
        // One JSON line. An agent older than this command answers with the usage error.
        ["version"] => {
            let mut info = buildinfo::report();
            info["protocol"] = PROTOCOL.into();
            println!("{info}");
        }
        ["protocol"] => println!("{PROTOCOL}"),
        ["capture-changes"] => println!("1"),
        ["capture-changes", work, out, excludes, limit, pgid, command] => {
            return changes::run(
                work.as_ref(),
                out.as_ref(),
                excludes,
                limit.parse()?,
                pgid,
                command,
            )
            .await;
        }
        ["supervise", limit, pgid, command] => {
            let seconds = limit.parse::<u64>().context("Invalid time limit")?;
            return runtime::supervise(seconds, pgid, command).await;
        }
        ["artifacts", path] => {
            let files = runtime::artifacts(path.as_ref())?;
            println!("{}", serde_json::to_string(&files)?);
        }
        // The scripts of a Git base call this. They use `cp` after any error.
        #[cfg(target_os = "macos")]
        ["clone-tree", from, to] => clone::tree(from.as_ref(), to.as_ref())?,
        ["storage", action, extra @ ..] => storage::command(action, extra)?,
        ["stage", "1"] => return receive_stage(false).await,
        // The executable may have changed since the monitoring stream was opened.
        // Reject the new invocation before reading stdin unless this binary matches.
        ["stage", "1", "exclusive", version] => {
            ensure!(*version == VERSION, "Incompatible exclusive stage version");
            return receive_stage(true).await;
        }
        ["stream", version] => {
            ensure!(*version == PROTOCOL, "Unsupported Fleet protocol");
            service::Agent::new()?.relay().await?;
        }
        ["serve"] => service::Agent::new()?.serve().await?,
        [action @ ("start" | "stop" | "status" | "restart")] => {
            let info = service::Agent::new()?.control(action).await?;
            println!("{info}");
        }
        _ => bail!(
            "Usage: fleet-agent start | stop | restart | status | serve | version | --version"
        ),
    }
    Ok(ExitCode::SUCCESS)
}

/// Only this dedicated SSH command can submit a job. Decode the complete input
/// before reserving a slot. The admission script writes acknowledgments to stderr.
async fn receive_stage(exclusive: bool) -> Result<ExitCode> {
    use std::{io::Read, process::Stdio, time::Duration};
    use tokio::io::AsyncWriteExt;
    use tokio::signal::unix::{SignalKind, signal};
    use tokio::time::{sleep, timeout};
    let mut bytes = Vec::new();
    std::io::stdin()
        .lock()
        .take(stage::MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= stage::MAX_BYTES, "Launch exceeds size limit");
    let spec: stage::Stage = serde_json::from_slice(&bytes)?;
    if exclusive {
        ensure!(spec.compact_exclusive(), "Invalid exclusive stage request");
    }
    let script = spec.render()?;
    let mut term = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut hangup = signal(SignalKind::hangup())?;
    let mut child = tokio::process::Command::new("/bin/sh")
        .arg("-s")
        .stdin(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true)
        .spawn()?;
    let pid = child.id().context("Missing stage process ID")?;
    let mut input = child.stdin.take().context("Missing stage input")?;
    let code = tokio::select! {
        biased;
        result = async {
            let written = input.write_all(script.as_bytes()).await;
            drop(input);
            (child.wait().await, written)
        } => {
            let (status, written) = result;
            let status = status?;
            // A busy worker may refuse admission before consuming the whole wrapper.
            if status.success() {
                written?;
            }
            return Ok(ExitCode::from(status.code().unwrap_or(1) as u8));
        },
        _ = sleep(Duration::from_secs(18)) => 124,
        _ = term.recv() => 143,
        _ = interrupt.recv() => 130,
        _ = hangup.recv() => 129,
    };
    // Let stage.sh release its own reservation. The detached runner has its
    // own process group and may already have taken over a published job.
    runtime::signal_group(pid, libc::SIGTERM);
    if timeout(Duration::from_secs(1), child.wait()).await.is_err() {
        runtime::signal_group(pid, libc::SIGKILL);
        child.wait().await?;
    }
    Ok(ExitCode::from(code))
}
