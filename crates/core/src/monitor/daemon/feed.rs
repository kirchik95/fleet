//! One read-only observer per catalog entry. It has no access to the launch or kill paths.
use super::protocol::{
    MAX_PENDING, MAX_REQUEST, ReadQuery, ReadReply, RequestFrame, ResponseFrame, wire,
};
use super::{Answer, Event, Unreachable, WorkerStatus};
use crate::hosts_config::{HostConfig, validate_ssh_target};
use crate::monitor::{Machine, parse};
use crate::ssh_failure::SshFailure;
use anyhow::{Context, Result, ensure};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{Notify, Semaphore, broadcast, mpsc, oneshot, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{error::Elapsed, sleep, sleep_until, timeout, timeout_at};

/// The longest pause between two attempts is 60 s, and a silent attempt can take 19 s. An older
/// failure means that this computer slept.
const FAILURE_LIFE: Duration = Duration::from_secs(90);
/// However many clients ask, one worker gets at most one early attempt in this time.
const RETRY_PAUSE: Duration = Duration::from_secs(2);
/// Early attempts and checks of the whole pool start one after another.
const RETRY_SPACING: Duration = Duration::from_millis(25);
/// Each check is one more SSH process with one descriptor on macOS and two on Linux. The other
/// silent workers can wait: a dead stream ends by itself after 26 s, and the next attempt tells.
const CHECKS: usize = 8;
/// The limit of a direct probe. A shorter one would call a slow link unreachable.
const CHECK_LIMIT: Duration = Duration::from_secs(9);

pub(super) struct Feed {
    pub config: HostConfig,
    latest: watch::Receiver<Sample>,
    task: JoinHandle<()>,
    wanted: Arc<Notify>,
    network: Arc<Network>,
}

/// What the feeds of one daemon learn from each other about this computer.
pub(super) struct Network {
    /// Counts new connections. While it is zero, SSH of this daemon may be broken by itself, for
    /// example in a sandbox. Then its failures say nothing about the workers.
    connected: watch::Sender<u64>,
    /// The start of the last early attempt or check. The next one holds the lock.
    line: tokio::sync::Mutex<Option<Instant>>,
    checks: Semaphore,
}

impl Default for Network {
    fn default() -> Self {
        Self {
            connected: watch::Sender::default(),
            line: Default::default(),
            checks: Semaphore::new(CHECKS),
        }
    }
}

impl Network {
    /// A cancelled caller leaves the line and does not delay the others.
    async fn turn(&self) {
        let mut last = self.line.lock().await;
        if let Some(at) = *last {
            sleep_until((at + RETRY_SPACING).into()).await;
        }
        *last = Some(Instant::now());
    }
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
    failure: Option<Failure>,
    /// Clients can have seen a failure, and no event has told them about its end yet.
    doubted: bool,
    /// Grows with every message and every attempt that SSH itself has ended.
    answers: u64,
    updates: u64,
    retries: u64,
    rpc: Option<mpsc::Sender<Call>>,
    stage: bool,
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

fn age(at: Instant, wall: SystemTime) -> Duration {
    // Monotonic time can pause during laptop sleep. Reject clock reversals as well.
    at.elapsed().max(wall.elapsed().unwrap_or(Duration::MAX))
}

/// An idle worker reports every 15 s and a worker with jobs every 3 s.
fn lifetime(active: bool) -> Duration {
    Duration::from_secs(if active { 7 } else { 20 })
}

impl Frame {
    fn age(&self) -> Duration {
        age(self.arrived, self.wall)
    }

    fn fresh(&self) -> bool {
        self.age() < lifetime(self.active)
    }
}

/// SSH could not reach the worker. A direct attempt from this computer would end the same way.
struct Failure {
    error: String,
    at: Instant,
    wall: SystemTime,
}

impl Failure {
    fn new(error: String) -> Self {
        Self {
            error,
            at: Instant::now(),
            wall: SystemTime::now(),
        }
    }
}

impl Sample {
    fn supports_stage(&self, version: Option<&str>) -> bool {
        self.stage
            && self.frame.as_ref().is_some_and(|frame| {
                frame.fresh() && version.is_none_or(|required| frame.version == required)
            })
    }

    fn failed(&mut self, error: String) {
        self.failure = Some(Failure::new(error));
        self.doubted = true;
    }

    /// `None`: nobody knows, so the client has to try for itself.
    fn unreachable(&self) -> Option<Unreachable> {
        let failure = self.failure.as_ref()?;
        let age = age(failure.at, failure.wall);
        (age < FAILURE_LIFE).then(|| Unreachable {
            error: failure.error.clone(),
            age_ms: age.as_millis() as u64,
        })
    }
}

/// A client that saw the worker as unreachable makes a pause before it asks again.
fn announce(name: &str, tx: &watch::Sender<Sample>, events: &broadcast::Sender<Event>) {
    let mut back = false;
    tx.send_if_modified(|s| {
        back = s.failure.is_none() && std::mem::take(&mut s.doubted);
        false
    });
    if back {
        let _ = events.send(Event::new("reachable", Some(name)));
    }
}

/// Why a stream ended. Only trouble with the connection justifies an early retry.
enum End {
    Unreachable(String),
    /// A working stream broke, or a new one stayed silent.
    Lost,
    /// SSH worked. The agent is missing, stopped or incompatible, or the login failed.
    Refused,
}

impl Feed {
    pub fn spawn(
        machine: Machine,
        program: PathBuf,
        events: broadcast::Sender<Event>,
        recorder: mpsc::Sender<super::statistics::Sample>,
        network: Arc<Network>,
    ) -> Self {
        let config = machine.config.clone();
        let (tx, latest) = watch::channel(Sample::default());
        let wanted = Arc::new(Notify::new());
        let (demand, shared) = (wanted.clone(), network.clone());
        let task = tokio::spawn(async move {
            let mut delay = 1;
            let mut connected = shared.connected.subscribe();
            // A check can outlive the stream that asked for it, but not a newer answer.
            let mut checks = JoinSet::new();
            let mut asked = 0;
            loop {
                connected.borrow_and_update();
                let begun = Instant::now();
                let updates = tx.borrow().updates;
                let (error, end) = match observe(&machine, &program) {
                    Err(error) => (error, End::Refused),
                    Ok(mut link) => {
                        let error = stream(
                            &mut link,
                            &machine,
                            &tx,
                            &events,
                            &recorder,
                            &shared,
                            || {
                                while checks.try_join_next().is_some() {}
                                let answers = tx.borrow().answers;
                                if checks.is_empty() || asked != answers {
                                    checks.abort_all();
                                    asked = answers;
                                    checks.spawn(check(
                                        answers,
                                        machine.config.clone(),
                                        program.clone(),
                                        tx.clone(),
                                        events.clone(),
                                        shared.clone(),
                                    ));
                                }
                            },
                        )
                        .await
                        .err()
                        .unwrap_or_else(|| anyhow::anyhow!("Agent stream ended"));
                        let silent = error.is::<Elapsed>();
                        let end = if tx.borrow().updates > updates || silent {
                            End::Lost
                        } else {
                            let code = timeout(Duration::from_secs(1), link.ssh.wait()).await;
                            let code = code.ok().and_then(Result::ok).and_then(|s| s.code());
                            match unreachable(code, &link.words.end().await, updates > 0) {
                                Some(reason) => End::Unreachable(reason),
                                None => End::Refused,
                            }
                        };
                        (error, end)
                    }
                };
                if tx.borrow().updates > updates {
                    delay = 1;
                    connected.borrow_and_update();
                }
                let retry = !matches!(end, End::Refused);
                let lost = matches!(end, End::Lost);
                let was_online = tx.borrow().frame.is_some();
                tx.send_modify(|s| {
                    s.frame = None;
                    s.rpc = None;
                    s.retries += 1;
                    match end {
                        End::Unreachable(reason) => s.failed(reason),
                        End::Refused => s.failure = None,
                        // Only the check of a silent stream can tell.
                        End::Lost => {}
                    }
                    if !lost {
                        s.answers += 1;
                    }
                    let reason = s.failure.as_ref().map(|f| f.error.clone());
                    s.error = Some(reason.unwrap_or_else(|| format!("{error:#}")));
                });
                if was_online {
                    let _ = events.send(Event::new("disconnected", Some(&machine.config.name)));
                }
                announce(&machine.config.name, &tx, &events);
                let early = async {
                    sleep_until((begun + RETRY_PAUSE).into()).await;
                    tokio::select! {
                        _ = demand.notified() => {}
                        // Another worker is back, so the network probably is too.
                        _ = connected.changed() => {}
                    }
                    shared.turn().await;
                };
                tokio::select! {
                    _ = sleep(Duration::from_secs(delay)) => delay = (delay * 2).min(60),
                    _ = early, if retry => {}
                }
            }
        });
        Self {
            config,
            latest,
            task,
            wanted,
            network,
        }
    }

    pub fn snapshot(&self) -> Answer<String> {
        let sample = self.latest.borrow();
        match sample.frame.as_ref().filter(|f| f.fresh()) {
            Some(frame) => Answer::Fresh(frame.raw.clone()),
            None => self.absent(&sample),
        }
    }

    /// Somebody waits for this worker. Do not sit out the rest of the pause.
    fn absent<T>(&self, sample: &Sample) -> Answer<T> {
        self.wanted.notify_one();
        self.unreachable(sample)
            .map_or(Answer::Unknown, Answer::unreachable)
    }

    fn unreachable(&self, sample: &Sample) -> Option<Unreachable> {
        let failure = sample.unreachable()?;
        (*self.network.connected.borrow() > 0).then_some(failure)
    }

    pub fn supports_stage(&self, version: Option<&str>) -> bool {
        self.latest.borrow().supports_stage(version)
    }

    pub fn request(&self, query: ReadQuery) -> Answer<oneshot::Receiver<ReadReply>> {
        let sample = self.latest.borrow();
        if !sample.frame.as_ref().is_some_and(Frame::fresh) {
            return self.absent(&sample);
        }
        let (reply, rx) = oneshot::channel();
        match &sample.rpc {
            Some(rpc) if rpc.try_send(Call { query, reply }).is_ok() => Answer::Fresh(rx),
            _ => Answer::Unknown,
        }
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
            last_try_ms: self
                .unreachable(&s)
                .filter(|_| !s.frame.as_ref().is_some_and(Frame::fresh))
                .map(|failure| failure.age_ms),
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
    /// The agent can send small files. An older one ends the stream on such a request.
    files: bool,
    /// The request for files without a reply so far, even if its client has left.
    transfer: Option<u64>,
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
        let query = match call.query {
            // Snapshots and logs wait behind the files, so only one set is on the way at a time.
            ReadQuery::Files { id } if !self.files || self.transfer.is_some() => {
                ReadQuery::Manifest { id }
            }
            query => query,
        };
        if matches!(query, ReadQuery::Files { .. }) {
            self.transfer = Some(self.sequence);
        }
        let mut bytes = serde_json::to_vec(&RequestFrame {
            seq: self.sequence,
            query,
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

    fn answer(&mut self, frame: ResponseFrame) {
        self.transfer.take_if(|seq| *seq == frame.seq);
        if let Some(reply) = self.replies.remove(&frame.seq) {
            let _ = reply.send(frame.reply);
        }
    }
}

struct Link {
    ssh: Child,
    words: Words,
}

/// What SSH says before the first snapshot. Everything after its first words is only read: a full
/// pipe would block SSH, and a file could fill the disk.
struct Words {
    head: Arc<Mutex<Option<Vec<u8>>>>,
    reader: JoinSet<()>,
}

impl Words {
    const LIMIT: usize = 4096;

    fn of(ssh: &mut Child) -> Self {
        let head = Arc::new(Mutex::new(Some(Vec::new())));
        let mut reader = JoinSet::new();
        if let Some(mut pipe) = ssh.stderr.take() {
            let head = head.clone();
            reader.spawn(async move {
                let mut buffer = [0; 1024];
                while let Ok(size @ 1..) = pipe.read(&mut buffer).await {
                    if let Some(head) = head.lock().unwrap().as_mut() {
                        let room = Self::LIMIT - head.len();
                        head.extend_from_slice(&buffer[..size.min(room)]);
                    }
                }
            });
        }
        Self { head, reader }
    }

    fn forget(&self) {
        *self.head.lock().unwrap() = None;
    }

    /// SSH has ended, but a program that it left behind can hold the pipe open.
    async fn end(mut self) -> String {
        let _ = timeout(Duration::from_secs(1), self.reader.join_next()).await;
        let head = self.head.lock().unwrap().take().unwrap_or_default();
        String::from_utf8_lossy(&head).into_owned()
    }
}

/// The words of SSH about a connection that it could not open.
///
/// The exit code comes first: an agent can print the same words about its own socket. A refused
/// login or an unknown key is no answer either, because this daemon can run without the SSH agent
/// of the user. `known` means that this daemon has already reached the worker.
fn unreachable(code: Option<i32>, text: &str, known: bool) -> Option<String> {
    let failed = matches!(
        SshFailure::find(text),
        Some(SshFailure::NoAnswer | SshFailure::Unresolved)
    ) || text.contains("timed out during banner exchange");
    // macOS gives this answer as well when it denies the local network to a background program.
    let denied = cfg!(target_os = "macos") && !known && text.contains("No route to host");
    (code == Some(255) && failed && !denied).then(|| text.trim().chars().take(300).collect())
}

/// A silent stream can mean a lost link or a stuck agent. Ask SSH itself, over the path that a
/// direct probe would take.
async fn check(
    answers: u64,
    config: HostConfig,
    program: PathBuf,
    tx: watch::Sender<Sample>,
    events: broadcast::Sender<Event>,
    network: Arc<Network>,
) {
    let Ok(_place) = network.checks.acquire().await else {
        return;
    };
    network.turn().await;
    // The worker can speak while its check waits for the others.
    if tx.borrow().answers != answers {
        return;
    }
    let ssh = Command::new(program)
        .args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=5", "--"])
        .args([&config.ssh, "true"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn();
    let Ok(mut ssh) = ssh else { return };
    let words = Words::of(&mut ssh);
    let error = match timeout(CHECK_LIMIT, ssh.wait()).await {
        Ok(Ok(status)) => unreachable(status.code(), &words.end().await, true),
        Ok(Err(_)) => None,
        Err(_) => Some(format!("no answer within {} s", CHECK_LIMIT.as_secs())),
    };
    tx.send_modify(|s| {
        // Any answer that came in the meantime is the better proof, a refusal too.
        if s.answers == answers {
            match error {
                Some(error) => {
                    s.error = Some(error.clone());
                    s.failed(error);
                }
                None => s.failure = None,
            }
        }
    });
    announce(&config.name, &tx, &events);
}

fn observe(machine: &Machine, program: &Path) -> Result<Link> {
    validate_ssh_target(&machine.config.ssh)?;
    let remote = r#"export FLEET_READ_RPC=1 FLEET_WIRE_ZLIB=1 FLEET_WIRE_LZ4=1 FLEET_WIRE_TAIL=1; exec "$HOME/.local/share/fleet/agent/fleet-agent" stream 1"#;
    let mut ssh = Command::new(program)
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
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("Start SSH observer")?;
    let words = Words::of(&mut ssh);
    Ok(Link { ssh, words })
}

async fn stream(
    link: &mut Link,
    machine: &Machine,
    tx: &watch::Sender<Sample>,
    events: &broadcast::Sender<Event>,
    recorder: &mpsc::Sender<super::statistics::Sample>,
    network: &Network,
    mut check: impl FnMut(),
) -> Result<()> {
    let mut last_sample = None::<Instant>;
    let mut traffic = {
        let s = tx.borrow();
        s.rx_bytes + s.tx_bytes
    };
    let mut input = link.ssh.stdin.take().context("Observer stdin")?;
    let mut output = BufReader::new(link.ssh.stdout.take().context("Observer stdout")?);
    let (rpc, mut requests) = mpsc::channel(MAX_PENDING);
    let mut pending = Pending::default();
    let mut enabled = false;
    let mut stage = false;
    let mut previous = None;
    // A slow link can need this long for the first snapshot.
    let mut patience = Duration::from_secs(10);
    loop {
        // Reads and replies must not extend the snapshot watchdog.
        timeout(Duration::from_secs(2), input.write_all(b"\n")).await??;
        tx.send_modify(|s| s.tx_bytes += 1);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(26);
        let late = tokio::time::Instant::now() + patience;
        let mut checked = false;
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
                    _ = sleep_until(late), if !checked => {
                        checked = true;
                        check();
                    }
                }
            };
            tx.send_modify(|s| {
                s.answers += 1;
                s.rx_bytes += frame.bytes as u64;
                s.saved_bytes += frame.saved as u64;
                // SSH works, so a client gets through even if the first snapshot takes long.
                s.failure = None;
            });
            let incoming = match frame.payload {
                wire::Payload::Json(line) => {
                    serde_json::from_slice(&line).context("Invalid agent response")?
                }
                wire::Payload::Tail(reply) => Incoming::Response(reply),
            };
            match incoming {
                Incoming::Hello {
                    rpc: 1,
                    stage: version,
                    files,
                } if !enabled && previous.is_none() => {
                    enabled = true;
                    pending.files = files == 1;
                    stage = version == 1;
                    announce(&machine.config.name, tx, events);
                }
                Incoming::Snapshot(data) => break data,
                Incoming::Response(frame) if enabled => pending.answer(frame),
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
        patience = lifetime(active);
        let mut back = false;
        tx.send_modify(|s| {
            back = std::mem::take(&mut s.doubted);
            s.frame = Some(Frame {
                version: message.version,
                raw,
                arrived: Instant::now(),
                wall: SystemTime::now(),
                active,
            });
            s.stage = stage;
            s.rpc = enabled.then(|| rpc.clone());
            s.error = None;
            s.updates += 1;
        });
        if kind == "connected" {
            link.words.forget();
            network.connected.send_modify(|count| *count += 1);
        }
        let kind = if back && kind == "metrics" {
            "reachable"
        } else {
            kind
        };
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

    #[tokio::test]
    async fn files_need_an_agent_that_offers_them_and_come_one_set_at_a_time() {
        let mut cat = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut input = cat.stdin.take().unwrap();
        let mut sent = BufReader::new(cat.stdout.take().unwrap());
        let tx = watch::Sender::default();
        let mut pending = Pending::default();
        // `done` is the request that gets its reply before the next one.
        for (files, done, expected) in [
            (false, None, "manifest"),
            (true, None, "files"),
            (true, None, "manifest"),
            (true, Some(3), "manifest"),
            (true, Some(2), "files"),
        ] {
            pending.files = files;
            if let Some(seq) = done {
                let reply = ReadReply::Unavailable;
                pending.answer(ResponseFrame { seq, reply });
            }
            // The client leaves at once. Its files are still on the way.
            let (reply, _client) = oneshot::channel();
            let query = ReadQuery::Files { id: "job".into() };
            let call = Call { query, reply };
            pending.dispatch(call, &mut input, &tx).await.unwrap();
            let line = super::super::read_line(&mut sent, MAX_REQUEST).await;
            let request: serde_json::Value = serde_json::from_slice(&line.unwrap()).unwrap();
            let expected = serde_json::json!({"op":expected,"id":"job"});
            assert_eq!(request["query"], expected, "{request}");
        }
    }

    #[test]
    fn only_ssh_itself_can_call_a_worker_unreachable() {
        let find = |code: i32, text: &str, known: bool| unreachable(Some(code), text, known);
        let refused = "ssh: connect to host w1 port 22: Connection refused";
        assert_eq!(
            find(255, &format!("{refused}\r\n"), false).unwrap(),
            refused
        );
        // An agent uses the same words for its own socket.
        assert!(find(1, refused, true).is_none());
        for text in [
            "ssh: Could not resolve hostname w1: nodename nor servname provided, or not known",
            "Connection timed out during banner exchange\nConnection to w1 port 22 timed out",
        ] {
            assert_eq!(find(255, text, false).as_deref(), Some(text));
        }
        // The environment of the daemon can cause these. A client may still get through.
        for text in [
            "",
            "build@w1: Permission denied (publickey).",
            "Host key verification failed.",
            "ssh: connect to host w1 port 22: Operation not permitted",
        ] {
            assert!(find(255, text, true).is_none(), "{text}");
        }
        let route = "ssh: connect to host w1 port 22: No route to host";
        assert!(find(255, route, true).is_some());
        assert_eq!(find(255, route, false).is_none(), cfg!(target_os = "macos"));
        assert!(unreachable(None, refused, true).is_none());
    }

    #[test]
    fn a_failure_expires_and_sleep_ends_it() {
        let mut sample = Sample::default();
        assert!(sample.unreachable().is_none());
        sample.failure = Some(Failure::new("lost".into()));
        assert_eq!(sample.unreachable().unwrap().error, "lost");
        sample.failure.as_mut().unwrap().wall = SystemTime::now() - Duration::from_secs(30);
        let age = sample.unreachable().unwrap().age_ms;
        assert!((30_000..40_000).contains(&age), "{age}");
        for wall in [
            SystemTime::now() - FAILURE_LIFE,
            SystemTime::now() + Duration::from_secs(100),
        ] {
            sample.failure.as_mut().unwrap().wall = wall;
            assert!(sample.unreachable().is_none());
        }
    }

    #[tokio::test]
    async fn early_attempts_of_many_feeds_start_one_after_another() {
        let network = Network::default();
        let begun = Instant::now();
        for _ in 0..5 {
            network.turn().await;
        }
        assert!(begun.elapsed() >= RETRY_SPACING * 4);
    }

    #[tokio::test]
    async fn cancelled_attempts_leave_the_line() {
        let network = Arc::new(Network::default());
        let (started, mut waiting) = mpsc::channel(500);
        let mut line = JoinSet::new();
        for _ in 0..500 {
            let (network, started) = (network.clone(), started.clone());
            line.spawn(async move {
                started.send(()).await.unwrap();
                network.turn().await;
                std::future::pending::<()>().await;
            });
        }
        for _ in 0..500 {
            waiting.recv().await.unwrap();
        }
        line.shutdown().await;
        let next = timeout(Duration::from_secs(2), network.turn());
        assert!(
            next.await.is_ok(),
            "one attempt waits for 500 cancelled ones"
        );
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
