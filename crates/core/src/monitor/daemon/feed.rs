//! One read-only observer per catalog entry. It has no access to the launch or kill paths.
use super::{Event, MAX_FRAME, WorkerStatus, read_line};
use crate::hosts_config::validate_ssh_target;
use crate::monitor::{Machine, parse};
use anyhow::{Context, Result, ensure};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant, SystemTime};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

pub(super) struct Feed {
    pub ssh: String,
    latest: watch::Receiver<Sample>,
    task: JoinHandle<()>,
}

impl Drop for Feed {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default)]
struct Sample {
    frame: Option<Frame>,
    error: Option<String>,
    updates: u64,
    retries: u64,
}

struct Frame {
    version: String,
    raw: String,
    arrived: Instant,
    wall: SystemTime,
    active: bool,
}

impl Frame {
    fn age(&self) -> Duration {
        // Monotonic time can pause during laptop sleep. Reject clock reversals as well.
        self.arrived
            .elapsed()
            .max(self.wall.elapsed().unwrap_or(Duration::MAX))
    }

    fn fresh(&self) -> bool {
        self.age() < Duration::from_secs(if self.active { 7 } else { 20 })
    }
}

impl Feed {
    pub fn spawn(machine: Machine, program: PathBuf, events: broadcast::Sender<Event>) -> Self {
        let ssh = machine.config.ssh.clone();
        let (tx, latest) = watch::channel(Sample::default());
        let task = tokio::spawn(async move {
            let mut delay = 1;
            loop {
                let updates = tx.borrow().updates;
                let failure = stream(&machine, &program, &tx, &events).await;
                if tx.borrow().updates > updates {
                    delay = 1;
                }
                let message = failure.err().map(|e| format!("{e:#}"));
                let was_online = tx.borrow().frame.is_some();
                tx.send_modify(|s| {
                    s.frame = None;
                    s.retries += 1;
                    s.error = message;
                });
                if was_online {
                    let _ = events.send(Event::new("disconnected", Some(&machine.config.name)));
                }
                sleep(Duration::from_secs(delay)).await;
                delay = (delay * 2).min(60);
            }
        });
        Self { ssh, latest, task }
    }

    pub fn snapshot(&self) -> Option<String> {
        let sample = self.latest.borrow();
        let frame = sample.frame.as_ref().filter(|f| f.fresh())?;
        Some(frame.raw.clone())
    }

    pub fn status(&self, name: &str) -> WorkerStatus {
        let s = self.latest.borrow();
        WorkerStatus {
            name: name.into(),
            agent_version: s.frame.as_ref().map(|f| f.version.clone()),
            connected: s.frame.as_ref().is_some_and(Frame::fresh),
            age_ms: s.frame.as_ref().map(|f| f.age().as_millis() as u64),
            updates: s.updates,
            retries: s.retries,
            error: s.error.clone(),
        }
    }
}

#[derive(serde::Deserialize)]
struct Observation {
    protocol: String,
    version: String,
    snapshot: String,
}

async fn stream(
    machine: &Machine,
    program: &Path,
    tx: &watch::Sender<Sample>,
    events: &broadcast::Sender<Event>,
) -> Result<()> {
    validate_ssh_target(&machine.config.ssh)?;
    let remote = r#"exec "$HOME/.local/share/fleet/agent/fleet-agent" stream 1"#;
    let mut child = Command::new(program)
        .args([
            "-T",
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=5",
            "-o",
            "ServerAliveInterval=10",
            "-o",
            "ServerAliveCountMax=2",
            "--",
            &machine.config.ssh,
            remote,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("Start SSH observer")?;
    let mut input = child.stdin.take().context("Observer stdin")?;
    let mut output = BufReader::new(child.stdout.take().context("Observer stdout")?);
    let mut previous = None;
    loop {
        // A lost heartbeat closes only the relay. The agent continues serving other clients.
        timeout(Duration::from_secs(2), input.write_all(b"\n")).await??;
        let line = timeout(Duration::from_secs(26), read_line(&mut output, MAX_FRAME))
            .await
            .context("SSH observer timeout")?
            .context("Agent stream closed. Check fleet agent status on this worker")?;
        let message: Observation =
            serde_json::from_slice(&line).context("Invalid agent response")?;
        ensure!(message.protocol == "1", "Incompatible Fleet agent");
        let raw = message.snapshot;
        ensure!(
            raw.starts_with("===META===\n") && raw.contains("\n===PROCS===\n"),
            "Incomplete probe"
        );
        let row = parse::reading(machine.initial(), machine, &raw)?;
        let active = row.host.occupied_slots() > 0;
        let signature = (
            row.host.starting_jobs,
            row.host
                .jobs
                .iter()
                .map(|j| j.id.clone())
                .collect::<Vec<_>>(),
            row.host.history.last().map(|j| j.id.clone()),
        );
        let kind = match previous.as_ref() {
            None => "connected",
            Some(last) if last != &signature => "jobs",
            _ => "metrics",
        };
        previous = Some(signature);
        tx.send_modify(|s| {
            s.frame = Some(Frame {
                version: message.version,
                raw,
                arrived: Instant::now(),
                wall: SystemTime::now(),
                active,
            });
            s.error = None;
            s.updates += 1;
        });
        let _ = events.send(Event::new(kind, Some(&machine.config.name)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_frames_expire_sooner_and_sleep_invalidates_both() {
        let mut frame = Frame {
            version: "test".into(),
            raw: String::new(),
            arrived: Instant::now(),
            wall: SystemTime::now() - Duration::from_secs(10),
            active: false,
        };
        assert!(frame.fresh());
        frame.active = true;
        assert!(!frame.fresh());
        frame.active = false;
        frame.wall = SystemTime::now() - Duration::from_secs(30);
        assert!(!frame.fresh());
        frame.wall = SystemTime::now() + Duration::from_secs(100);
        assert!(!frame.fresh());
    }
}
