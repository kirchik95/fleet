//! One read-only observer per catalog entry. It has no access to the launch or kill paths.
use super::protocol::{
    MAX_PENDING, MAX_REQUEST, ReadQuery, ReadReply, RequestFrame, ResponseFrame, wire,
};
use super::{Event, WorkerStatus};
use crate::hosts_config::{HostConfig, validate_ssh_target};
use crate::monitor::{Machine, parse};
use anyhow::{Context, Result, ensure};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Semaphore, broadcast, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout, timeout_at};

pub(super) struct Feed {
    pub config: HostConfig,
    latest: watch::Receiver<Sample>,
    task: JoinHandle<()>,
}

impl Drop for Feed {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Call {
    query: ReadQuery,
    reply: oneshot::Sender<ReadReply>,
}

#[derive(Default)]
struct Sample {
    frame: Option<Frame>,
    error: Option<String>,
    updates: u64,
    retries: u64,
    rpc: Option<mpsc::Sender<Call>>,
    stage: bool,
    files: Option<Arc<Semaphore>>,
    rpc_requests: u64,
    rx_bytes: u64,
    saved_bytes: u64,
    tx_bytes: u64,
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

impl Sample {
    fn supports_stage(&self, version: Option<&str>) -> bool {
        self.stage
            && self.frame.as_ref().is_some_and(|frame| {
                frame.fresh() && version.is_none_or(|required| frame.version == required)
            })
    }
}

impl Feed {
    pub fn spawn(
        machine: Machine,
        program: PathBuf,
        events: broadcast::Sender<Event>,
        recorder: mpsc::Sender<super::statistics::Sample>,
    ) -> Self {
        let config = machine.config.clone();
        let (tx, latest) = watch::channel(Sample::default());
        let task = tokio::spawn(async move {
            let mut delay = 1;
            loop {
                let updates = tx.borrow().updates;
                let failure = stream(&machine, &program, &tx, &events, &recorder).await;
                if tx.borrow().updates > updates {
                    delay = 1;
                }
                let message = failure.err().map(|e| format!("{e:#}"));
                let was_online = tx.borrow().frame.is_some();
                tx.send_modify(|s| {
                    s.frame = None;
                    s.rpc = None;
                    s.files = None;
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
        Self {
            config,
            latest,
            task,
        }
    }

    pub fn snapshot(&self) -> Option<String> {
        let sample = self.latest.borrow();
        let frame = sample.frame.as_ref().filter(|f| f.fresh())?;
        Some(frame.raw.clone())
    }

    pub fn supports_stage(&self, version: Option<&str>) -> bool {
        self.latest.borrow().supports_stage(version)
    }

    pub fn request(&self, query: ReadQuery) -> Option<oneshot::Receiver<ReadReply>> {
        let sample = self.latest.borrow();
        sample.frame.as_ref().filter(|f| f.fresh())?;
        // The connection can change after `files`. An older agent ends the stream on this query.
        if matches!(query, ReadQuery::Files { .. }) && sample.files.is_none() {
            return None;
        }
        let (reply, rx) = oneshot::channel();
        sample.rpc.as_ref()?.try_send(Call { query, reply }).ok()?;
        Some(rx)
    }

    /// Snapshots wait behind file contents, so only one such reply is on the way at a time.
    /// `None` means that the agent sends only manifests.
    pub fn files(&self) -> Option<Arc<Semaphore>> {
        self.latest.borrow().files.clone()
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
            rpc: s.rpc.is_some() && s.frame.as_ref().is_some_and(Frame::fresh),
            rpc_requests: s.rpc_requests,
            rx_bytes: s.rx_bytes,
            saved_bytes: s.saved_bytes,
            tx_bytes: s.tx_bytes,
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

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum Incoming {
    Snapshot(Observation),
    Response(ResponseFrame),
    Hello {
        rpc: u8,
        #[serde(default)]
        stage: u8,
        #[serde(default)]
        files: u8,
    },
}

/// A new connection owns its queue and pending replies. Dropping it wakes all callers.
#[derive(Default)]
struct Pending {
    sequence: u64,
    replies: HashMap<u64, oneshot::Sender<ReadReply>>,
}

impl Pending {
    async fn dispatch(
        &mut self,
        call: Call,
        input: &mut tokio::process::ChildStdin,
        tx: &watch::Sender<Sample>,
    ) -> Result<()> {
        self.replies.retain(|_, reply| !reply.is_closed());
        if self.replies.len() >= MAX_PENDING || call.reply.is_closed() {
            return Ok(());
        }
        self.sequence += 1;
        let mut bytes = serde_json::to_vec(&RequestFrame {
            seq: self.sequence,
            query: call.query,
        })?;
        bytes.push(b'\n');
        if bytes.len() as u64 > MAX_REQUEST {
            return Ok(());
        }
        timeout(Duration::from_secs(1), input.write_all(&bytes)).await??;
        self.replies.insert(self.sequence, call.reply);
        tx.send_modify(|s| {
            s.rpc_requests += 1;
            s.tx_bytes += bytes.len() as u64;
        });
        Ok(())
    }
}

async fn stream(
    machine: &Machine,
    program: &Path,
    tx: &watch::Sender<Sample>,
    events: &broadcast::Sender<Event>,
    recorder: &mpsc::Sender<super::statistics::Sample>,
) -> Result<()> {
    let mut last_sample = None::<Instant>;
    let mut traffic = {
        let s = tx.borrow();
        s.rx_bytes + s.tx_bytes
    };
    validate_ssh_target(&machine.config.ssh)?;
    let remote = r#"export FLEET_READ_RPC=1 FLEET_WIRE_ZLIB=1 FLEET_WIRE_LZ4=1 FLEET_WIRE_TAIL=1 FLEET_WIRE_FILES=1; exec "$HOME/.local/share/fleet/agent/fleet-agent" stream 1"#;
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
    let (rpc, mut requests) = mpsc::channel(MAX_PENDING);
    let mut pending = Pending::default();
    let mut enabled = false;
    let mut stage = false;
    let mut files = None;
    let mut previous = None;
    loop {
        // Reads and replies must not extend the snapshot watchdog.
        timeout(Duration::from_secs(2), input.write_all(b"\n")).await??;
        tx.send_modify(|s| s.tx_bytes += 1);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(26);
        let message = loop {
            // Keep partial headers and bodies alive across concurrent request writes.
            let read = timeout_at(deadline, wire::receive(&mut output));
            tokio::pin!(read);
            let frame = loop {
                tokio::select! {
                    line = &mut read => break line.context("SSH observer timeout")?
                        .context("Agent stream closed. Check fleet agent status on this worker")?,
                    Some(call) = requests.recv(), if enabled => {
                        pending.dispatch(call, &mut input, tx).await?;
                    }
                }
            };
            tx.send_modify(|s| {
                s.rx_bytes += frame.bytes as u64;
                s.saved_bytes += frame.saved as u64;
            });
            let incoming = match frame.payload {
                wire::Payload::Json(line) => {
                    serde_json::from_slice(&line).context("Invalid agent response")?
                }
                wire::Payload::Reply(reply) => Incoming::Response(reply),
            };
            match incoming {
                Incoming::Hello {
                    rpc: 1,
                    stage: version,
                    files: contents,
                } if !enabled && previous.is_none() => {
                    enabled = true;
                    stage = version == 1;
                    files = (contents == 1).then(|| Arc::new(Semaphore::new(1)));
                }
                Incoming::Snapshot(data) => break data,
                Incoming::Response(frame) if enabled => {
                    if let Some(reply) = pending.replies.remove(&frame.seq) {
                        let _ = reply.send(frame.reply);
                    }
                }
                _ => anyhow::bail!("Unexpected agent frame"),
            }
        };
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
        if kind != "metrics" || last_sample.is_none_or(|t| t.elapsed() >= Duration::from_secs(30)) {
            let count = {
                let s = tx.borrow();
                s.rx_bytes + s.tx_bytes
            };
            if recorder
                .try_send(super::statistics::Sample::from_host(
                    &row.host,
                    count.saturating_sub(traffic),
                ))
                .is_ok()
            {
                last_sample = Some(Instant::now());
                traffic = count;
            }
        }
        previous = Some(signature);
        tx.send_modify(|s| {
            s.frame = Some(Frame {
                version: message.version,
                raw,
                arrived: Instant::now(),
                wall: SystemTime::now(),
                active,
            });
            s.stage = stage;
            s.files = files.clone();
            s.rpc = enabled.then(|| rpc.clone());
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
    fn stage_capability_and_version_must_match_the_same_fresh_observation() {
        let current = Some(env!("CARGO_PKG_VERSION"));
        let mut sample = Sample {
            frame: Some(Frame {
                version: env!("CARGO_PKG_VERSION").into(),
                raw: String::new(),
                arrived: Instant::now(),
                wall: SystemTime::now(),
                active: false,
            }),
            ..Default::default()
        };
        assert!(!sample.supports_stage(current));
        sample.stage = true;
        assert!(sample.supports_stage(current));
        assert!(sample.supports_stage(None));
        assert!(!sample.supports_stage(Some("0.0.0")));
        sample.frame.as_mut().unwrap().wall = SystemTime::now() - Duration::from_secs(30);
        assert!(!sample.supports_stage(current));
        sample.frame = None;
        assert!(!sample.supports_stage(current));
    }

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
