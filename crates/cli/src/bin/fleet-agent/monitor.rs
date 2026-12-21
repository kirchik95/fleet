//! One sampler per machine. Subscribers share immutable frames. No subscribers means no probes.
use crate::{PROTOCOL, VERSION, runtime::signal_group};
use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::{Notify, watch};
use tokio::time::{MissedTickBehavior, interval, timeout};

const PROBE: &str = include_str!("../../../../core/src/monitor/probe.sh");
const LIMIT: usize = 2 * 1024 * 1024;
type Stamp = (u64, i64, i64, u64);
pub type Frame = Option<Arc<Vec<u8>>>;

fn stamp(path: &Path) -> Option<Stamp> {
    let m = fs::metadata(path).ok()?;
    Some((m.ino(), m.mtime(), m.mtime_nsec(), m.len()))
}

async fn sample() -> Result<(Vec<u8>, bool)> {
    let mut child = Command::new("/bin/sh")
        .args(["-c", PROBE])
        .env("HIST_N", "12")
        .env("AFF_DIR", "")
        .env("IMG_SETS", "")
        .process_group(0)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let pid = child.id().context("Missing probe process ID")?;
    let mut output = child
        .stdout
        .take()
        .context("Missing probe stream")?
        .take(LIMIT as u64);
    let mut bytes = Vec::new();
    let read = async {
        output.read_to_end(&mut bytes).await?;
        ensure!(bytes.len() < LIMIT, "Oversized probe output");
        ensure!(child.wait().await?.success(), "Probe failed");
        Ok::<(), anyhow::Error>(())
    };
    let outcome = timeout(Duration::from_secs(8), read)
        .await
        .context("Probe timeout")
        .and_then(|r| r);
    if let Err(e) = outcome {
        if child.id().is_some() {
            signal_group(pid, libc::SIGKILL);
            let _ = child.wait().await;
        }
        return Err(e);
    }
    let raw = String::from_utf8_lossy(&bytes);
    ensure!(
        raw.starts_with("===META===\n") && raw.contains("\n===PROCS===\n"),
        "Incomplete probe"
    );
    let active = raw.contains("\nJOB=") || !raw.contains("\nSTARTING_COUNT=0\n");
    let mut wire =
        serde_json::to_vec(&json!({"protocol":PROTOCOL,"version":VERSION,"snapshot":raw}))?;
    ensure!(wire.len() < LIMIT, "Oversized observation");
    wire.push(b'\n');
    Ok((wire, active))
}

pub async fn run(state: PathBuf, frames: watch::Sender<Frame>, refresh: Arc<Notify>) {
    let paths = ["jobs", "history.jsonl", "exclusive.lock"].map(|p| state.join(p));
    let mut previous = None;
    let mut next = Instant::now();
    let mut tick = interval(Duration::from_millis(500));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        let force = if frames.receiver_count() == 0 {
            // No timer or filesystem polling while this agent has no subscribers.
            previous = None;
            // Do not retain a large frame while idle or notify a racing new subscriber.
            frames.send_if_modified(|item| {
                *item = None;
                false
            });
            refresh.notified().await;
            true
        } else {
            tokio::select! {
                _ = tick.tick() => false,
                _ = refresh.notified() => true,
                _ = frames.closed() => continue,
            }
        };
        if frames.receiver_count() == 0 {
            continue;
        }
        let current = paths.each_ref().map(|p| stamp(p));
        if !force && previous == Some(current) && Instant::now() < next {
            continue;
        }
        previous = Some(current);
        match sample().await {
            Ok((data, active)) => {
                frames.send_replace(Some(Arc::new(data)));
                next = Instant::now() + Duration::from_secs(if active { 3 } else { 15 });
            }
            Err(_) => {
                // Invalidate all subscribers. The client will fall back to direct SSH and retry.
                frames.send_replace(None);
                next = Instant::now() + Duration::from_secs(3);
            }
        }
    }
}
