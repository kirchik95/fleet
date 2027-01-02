//! Optional local cache. Nothing here starts a worker job or accepts a command to run.
mod feed;
pub mod protocol;
mod server;
pub mod statistics;

use super::{Machine, Query, Reading, parse};
use crate::workers::executable;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::Semaphore;
use tokio::time::{sleep, timeout};

const HISTORY: usize = 12;
use protocol::{MAX_FRAME, ReadQuery, ReadReply};
const LOCAL_WAIT: Duration = Duration::from_millis(400);
/// Connections that one poll opens at once. Daemons up to 0.35.0 close every connection above 64,
/// and each closed one costs an SSH process.
const CACHED_AT_ONCE: u64 = 32;
/// A job read waits for its worker, so more of them run at once. They use at most half of the
/// descriptors: macOS terminals allow 256.
const READS_AT_ONCE: u64 = 512;

#[derive(Clone, Debug)]
pub struct Endpoint {
    directory: PathBuf,
    socket: PathBuf,
    turns: Option<Arc<Turns>>,
}

/// Local requests of one poll.
#[derive(Debug)]
struct Turns {
    free: Semaphore,
    answers: AtomicUsize,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Snapshot {
        name: String,
        ssh: String,
    },
    StageSupported {
        name: String,
        ssh: String,
        // Optional on the private local socket. An older daemon rejects unknown fields,
        // so it can never confirm a version it did not check.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_version: Option<String>,
    },
    Read {
        name: String,
        ssh: String,
        query: ReadQuery,
    },
    Status,
    Subscribe,
    Stop {
        pid: u32,
    },
}

#[derive(Serialize, Deserialize, Debug)]
pub struct WorkerStatus {
    pub agent_version: Option<String>,
    pub name: String,
    pub connected: bool,
    pub age_ms: Option<u64>,
    pub updates: u64,
    pub retries: u64,
    #[serde(default)]
    pub rpc: bool,
    #[serde(default)]
    pub rpc_requests: u64,
    #[serde(default)]
    pub rx_bytes: u64,
    #[serde(default)]
    pub saved_bytes: u64,
    #[serde(default)]
    pub tx_bytes: u64,
    pub error: Option<String>,
    /// Set while the worker counts as unreachable: the time since the last attempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_try_ms: Option<u64>,
}

/// SSH of the daemon could not reach the worker.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Unreachable {
    pub error: String,
    pub age_ms: u64,
}

/// What the daemon knows about one worker. Use `Unreachable` only to show a state. A launch and
/// every command for a named job have to try SSH for themselves. A search for a job tries SSH too,
/// but it may wait less for the answer.
///
/// An older client cannot read `Unreachable` and uses direct SSH, as it does without a reading.
#[derive(Serialize, Debug)]
#[serde(untagged)]
pub enum Answer<T> {
    Fresh(T),
    Unreachable { unreachable: Unreachable },
    Unknown,
}

impl<T> Answer<T> {
    fn unreachable(unreachable: Unreachable) -> Self {
        Self::Unreachable { unreachable }
    }

    fn and_then<U>(self, next: impl FnOnce(T) -> Option<U>) -> Answer<U> {
        match self {
            Self::Fresh(data) => next(data).map_or(Answer::Unknown, Answer::Fresh),
            Self::Unreachable { unreachable } => Answer::unreachable(unreachable),
            Self::Unknown => Answer::Unknown,
        }
    }
}

impl<T: serde::de::DeserializeOwned> Answer<T> {
    /// Readings can be large, so the frequent case is parsed first and only once.
    fn parse(line: &[u8]) -> Self {
        #[derive(Deserialize)]
        struct Refusal {
            unreachable: Unreachable,
        }
        serde_json::from_slice(line).map_or_else(
            |_| {
                serde_json::from_slice::<Refusal>(line)
                    .map_or(Self::Unknown, |r| Self::unreachable(r.unreachable))
            },
            Self::Fresh,
        )
    }
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Status {
    pub pid: u32,
    pub version: String,
    pub workers: Vec<WorkerStatus>,
    pub catalog_error: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Event {
    pub kind: String,
    pub host: Option<String>,
}

impl Event {
    fn new(kind: &str, host: Option<&str>) -> Self {
        Self {
            kind: kind.into(),
            host: host.map(str::to_owned),
        }
    }
}

pub struct Events(BufReader<UnixStream>);

impl Events {
    pub async fn next(&mut self) -> Result<Event> {
        let line = timeout(Duration::from_secs(25), read_line(&mut self.0, 16384)).await??;
        Ok(serde_json::from_slice(&line)?)
    }
}

impl Endpoint {
    /// Scope a daemon to both the catalog and SSH program, including executable overrides.
    pub fn new(state: &Path, catalog: &Path, ssh: &Path) -> Self {
        let ssh = if ssh.components().count() == 1 {
            executable(
                &std::env::var_os("PATH").unwrap_or_default(),
                &ssh.to_string_lossy(),
            )
            .unwrap_or_else(|| ssh.to_owned())
        } else {
            ssh.to_owned()
        };
        let mut hash = Sha256::new();
        for path in [catalog, ssh.as_path()] {
            let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
            hash.update(path.as_os_str().as_encoded_bytes());
            hash.update([0]);
        }
        let directory = state.join("daemon");
        let digest = hash.finalize();
        let key = u64::from_be_bytes(digest[..8].try_into().unwrap());
        let socket = directory.join(format!("v1-{key:016x}.sock"));
        Self {
            directory,
            socket,
            turns: None,
        }
    }

    /// Limit the connections of one poll. Its workers share the returned endpoint.
    pub(super) fn for_poll(mut self, jobs_only: bool) -> Self {
        let limit = if jobs_only {
            READS_AT_ONCE.min(server::file_limit().rlim_cur / 2)
        } else {
            CACHED_AT_ONCE
        };
        self.turns = Some(Arc::new(Turns {
            free: Semaphore::new(limit as usize),
            answers: AtomicUsize::new(0),
        }));
        self
    }

    /// Run one request in its turn. When a request times out and the whole poll got no answer in
    /// that time, the daemon is silent. Then the waiting requests give up too.
    async fn turn<T>(&self, request: impl Future<Output = Result<T>>) -> Result<T> {
        let Some(turns) = &self.turns else {
            return request.await;
        };
        let _turn = turns.free.acquire().await?;
        let (start, answers) = (Instant::now(), turns.answers.load(Ordering::Relaxed));
        let result = request.await;
        if result.is_ok() {
            turns.answers.fetch_add(1, Ordering::Relaxed);
        } else if start.elapsed() >= LOCAL_WAIT && turns.answers.load(Ordering::Relaxed) == answers
        {
            turns.free.close();
        }
        result
    }

    fn check_directory(&self) -> Result<()> {
        let meta = self.directory.symlink_metadata()?;
        // SAFETY: geteuid has no preconditions.
        ensure!(
            meta.is_dir() && meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0,
            "Expected a private user-owned directory: {}",
            self.directory.display()
        );
        Ok(())
    }

    async fn connect(&self, request: &Request) -> Result<BufReader<UnixStream>> {
        self.check_directory()?;
        let mut socket = UnixStream::connect(&self.socket).await?;
        send(&mut socket, request).await?;
        Ok(BufReader::new(socket))
    }

    async fn ask<T: serde::de::DeserializeOwned>(&self, request: Request) -> Result<T> {
        Ok(serde_json::from_slice(&self.ask_line(request).await?)?)
    }

    async fn ask_line(&self, request: Request) -> Result<Vec<u8>> {
        self.turn(async {
            timeout(LOCAL_WAIT, async {
                let mut socket = self.connect(&request).await?;
                read_line(&mut socket, MAX_FRAME).await
            })
            .await
            .context("Fleet daemon did not respond")?
        })
        .await
    }

    /// Capability only. Job submissions must travel over a separate SSH invocation.
    pub async fn supports_stage(&self, host: &crate::HostConfig) -> bool {
        self.supports_stage_version(host, None).await
    }

    /// Ask about a single fresh observation, including its SSH target and agent version.
    pub async fn supports_stage_version(
        &self,
        host: &crate::HostConfig,
        version: Option<&str>,
    ) -> bool {
        self.ask(Request::StageSupported {
            name: host.name.clone(),
            ssh: host.ssh.clone(),
            agent_version: version.map(str::to_owned),
        })
        .await
        .unwrap_or(false)
    }

    /// Every read is independent. A missing, old or busy daemon can be bypassed safely.
    pub async fn read(&self, host: &crate::HostConfig, query: ReadQuery) -> Option<ReadReply> {
        match self.lookup(host, query).await {
            Answer::Fresh(reply) => Some(reply),
            _ => None,
        }
    }

    /// The manifest of a finished job, together with its files if they are small.
    pub async fn files(&self, host: &crate::HostConfig, id: &str) -> Option<ReadReply> {
        let id = id.to_owned();
        let reply = self.read(host, ReadQuery::Files { id: id.clone() }).await;
        if reply.is_some() {
            return reply;
        }
        // An older daemon does not know the first query and closes the connection.
        self.read(host, ReadQuery::Manifest { id }).await
    }

    /// The same read for a view of the whole pool, which can show an unreachable worker as such,
    /// and for a search, which gives such a worker less time.
    pub async fn lookup(&self, host: &crate::HostConfig, query: ReadQuery) -> Answer<ReadReply> {
        let request = Request::Read {
            name: host.name.clone(),
            ssh: host.ssh.clone(),
            query,
        };
        let line = self.turn(async {
            let mut socket = timeout(LOCAL_WAIT, self.connect(&request)).await??;
            timeout(
                Duration::from_millis(2500),
                read_line(&mut socket, MAX_FRAME),
            )
            .await?
        });
        let Ok(line) = line.await else {
            return Answer::Unknown;
        };
        match Answer::parse(&line) {
            Answer::Fresh(ReadReply::Unavailable) => Answer::Unknown,
            answer => answer,
        }
    }

    pub(super) async fn jobs(&self, worker: &Machine, history: usize) -> Answer<Reading> {
        let answer = self.lookup(&worker.config, ReadQuery::Jobs { history });
        answer.await.and_then(|reply| {
            let ReadReply::Jobs {
                active,
                history,
                now,
            } = reply
            else {
                return None;
            };
            let mut host = worker.initial();
            host.transport = "agent".into();
            parse::job_rows(host, active, history, now).ok()
        })
    }

    /// `None` means that no daemon runs. A daemon closes the connection without an answer when it
    /// ends after the connection, or when it has too many clients. Then this function asks again.
    /// An ending daemon removes its socket first, so the next attempt finds nobody.
    pub async fn status(&self) -> Result<Option<Status>> {
        timeout(LOCAL_WAIT, async {
            loop {
                let error = match self.ask(Request::Status).await {
                    Ok(status) => return Ok(Some(status)),
                    Err(e) => e,
                };
                match error.downcast_ref().map(std::io::Error::kind) {
                    Some(ErrorKind::NotFound | ErrorKind::ConnectionRefused) => return Ok(None),
                    // macOS can report `NotConnected` for a write at the moment of the close.
                    Some(
                        ErrorKind::ConnectionReset
                        | ErrorKind::BrokenPipe
                        | ErrorKind::NotConnected
                        | ErrorKind::UnexpectedEof,
                    ) => sleep(Duration::from_millis(20)).await,
                    _ => return Err(error),
                }
            }
        })
        .await
        .context("Fleet daemon did not respond")?
    }

    pub async fn stop(&self, pid: u32) -> Result<()> {
        ensure!(
            self.ask::<bool>(Request::Stop { pid }).await?,
            "The daemon changed during the stop request"
        );
        Ok(())
    }

    pub async fn subscribe(&self) -> Result<Events> {
        Ok(Events(
            timeout(LOCAL_WAIT, self.connect(&Request::Subscribe)).await??,
        ))
    }

    pub(super) async fn cached(&self, worker: &Machine, query: &Query) -> Answer<Reading> {
        if query.history > HISTORY
            || !query.affinity_dir.is_empty()
            || !query.image_sets.is_empty()
            || query.cargo_project.is_some()
            || query.timeout != Query::default().timeout
        {
            return Answer::Unknown;
        }
        let request = Request::Snapshot {
            name: worker.config.name.clone(),
            ssh: worker.config.ssh.clone(),
        };
        let Ok(line) = self.ask_line(request).await else {
            return Answer::Unknown;
        };
        Answer::<String>::parse(&line).and_then(|raw| {
            let mut host = worker.initial();
            host.transport = "daemon".into();
            let mut row = parse::reading(host, worker, &raw).ok()?;
            let skip = row.history.len().saturating_sub(query.history);
            row.history.drain(..skip);
            row.host.history.drain(..skip);
            Some(row)
        })
    }
}

async fn read_line(input: &mut (impl AsyncBufRead + Unpin), limit: u64) -> Result<Vec<u8>> {
    let mut line = Vec::new();
    input.take(limit).read_until(b'\n', &mut line).await?;
    const DAMAGED: &str = "Missing or oversized Fleet frame";
    // The kind tells a closed connection from a damaged frame.
    ensure!(
        !line.is_empty(),
        std::io::Error::new(ErrorKind::UnexpectedEof, DAMAGED)
    );
    ensure!(line.pop() == Some(b'\n'), DAMAGED);
    Ok(line)
}

async fn send(stream: &mut UnixStream, item: &impl Serialize) -> Result<()> {
    let mut line = serde_json::to_vec(item)?;
    line.push(b'\n');
    timeout(Duration::from_secs(2), stream.write_all(&line)).await??;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn unversioned_stage_checks_keep_the_original_local_request() {
        let original =
            serde_json::json!({"op":"stage_supported","name":"worker","ssh":"build@worker"});
        let request: Request = serde_json::from_value(original.clone()).unwrap();
        assert_eq!(serde_json::to_value(request).unwrap(), original);
    }

    #[test]
    fn an_older_client_takes_a_failure_for_a_missing_reading() {
        let failed = Answer::<String>::unreachable(Unreachable {
            error: "lost".into(),
            age_ms: 7,
        });
        let line = serde_json::to_vec(&failed).unwrap();
        // Any other result of these two reads would stop the direct probe of that client.
        assert!(serde_json::from_slice::<Option<String>>(&line).is_err());
        assert!(serde_json::from_slice::<ReadReply>(&line).is_err());
        let Answer::Unreachable { unreachable } = Answer::<ReadReply>::parse(&line) else {
            panic!("{line:?}");
        };
        assert_eq!(
            (unreachable.error.as_str(), unreachable.age_ms),
            ("lost", 7)
        );
        // The answers of an older daemon.
        assert_eq!(
            serde_json::to_string(&Answer::<String>::Unknown).unwrap(),
            "null"
        );
        assert!(matches!(Answer::<String>::parse(b"null"), Answer::Unknown));
        assert!(matches!(Answer::<String>::parse(b"\"x\""), Answer::Fresh(x) if x == "x"));
    }

    #[tokio::test]
    async fn framed_reads_require_a_terminator_and_enforce_the_limit() {
        let mut bytes = &b"first\nsecond\n"[..];
        assert_eq!(read_line(&mut bytes, 6).await.unwrap(), b"first");
        assert!(read_line(&mut bytes, 6).await.is_err());
        assert!(read_line(&mut &b"incomplete"[..], 22).await.is_err());
    }

    /// Ask a daemon that closes the first connection without an answer.
    async fn ask(ends: bool, reads: bool) -> Result<Option<Status>> {
        let tmp = tempfile::tempdir().unwrap();
        let endpoint = Endpoint::new(tmp.path(), Path::new("/catalog"), Path::new("/ssh"));
        std::fs::create_dir(&endpoint.directory).unwrap();
        let private = std::fs::Permissions::from_mode(0o700);
        std::fs::set_permissions(&endpoint.directory, private).unwrap();
        let listener = tokio::net::UnixListener::bind(&endpoint.socket).unwrap();
        let socket = endpoint.socket.clone();
        let server = tokio::spawn(async move {
            let (mut first, _) = listener.accept().await.unwrap();
            // Linux reports a reset for a request that nobody read, and an end of file after it.
            first.readable().await.unwrap();
            if reads {
                read_line(&mut BufReader::new(&mut first), 100)
                    .await
                    .unwrap();
            }
            if ends {
                std::fs::remove_file(socket).unwrap();
                return;
            }
            drop(first);
            let (mut next, _) = listener.accept().await.unwrap();
            let status = serde_json::json!({"pid":7,"version":"1","workers":[]});
            send(&mut next, &status).await.unwrap();
        });
        let status = endpoint.status().await;
        server.await.unwrap();
        status
    }

    #[tokio::test]
    async fn a_connection_that_an_ending_daemon_closes_means_no_daemon() {
        for reads in [false, true] {
            assert!(ask(true, reads).await.unwrap().is_none());
            assert_eq!(ask(false, reads).await.unwrap().unwrap().pid, 7);
        }
    }

    /// Poll `count` workers through a daemon that behaves like 0.35.0: it closes connections above
    /// 64. Returns the rows from the daemon and the number of connections that it saw.
    async fn poll_old_daemon(count: usize, reply: Option<&str>) -> (usize, usize) {
        server::raise_file_limit();
        let tmp = tempfile::tempdir().unwrap();
        let catalog = tmp.path().join("hosts.json");
        let rows: Vec<_> = (0..count)
            .map(|i| serde_json::json!({"name":format!("n{i}"),"ssh":format!("n{i}")}))
            .collect();
        std::fs::write(&catalog, serde_json::to_vec(&rows).unwrap()).unwrap();
        let monitor = crate::monitor::Monitor::read_only(catalog, "false".into(), None)
            .with_daemon(tmp.path());
        let endpoint = monitor.daemon().unwrap();
        std::fs::create_dir(&endpoint.directory).unwrap();
        let private = std::fs::Permissions::from_mode(0o700);
        std::fs::set_permissions(&endpoint.directory, private).unwrap();
        let listener = tokio::net::UnixListener::bind(&endpoint.socket).unwrap();
        let seen = Arc::new(AtomicUsize::new(0));
        let total = seen.clone();
        let reply = reply.map(|line| format!("{line}\n"));
        let server = tokio::spawn(async move {
            let slots = Arc::new(Semaphore::new(64));
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                total.fetch_add(1, Ordering::Relaxed);
                let Ok(slot) = slots.clone().try_acquire_owned() else {
                    continue;
                };
                let reply = reply.clone();
                tokio::spawn(async move {
                    let _slot = slot;
                    let _ = read_line(&mut BufReader::new(&mut socket), 16384).await;
                    let Some(reply) = reply else {
                        return std::future::pending().await;
                    };
                    sleep(Duration::from_millis(2)).await;
                    let _ = socket.write_all(reply.as_bytes()).await;
                });
            }
        });
        let rows = monitor.snapshot(Query::default()).await.unwrap();
        server.abort();
        assert_eq!(rows.len(), count);
        let cached = rows.iter().filter(|r| r.host.transport == "daemon").count();
        (cached, seen.load(Ordering::Relaxed))
    }

    const READING: &str = r#""===META===\nCORES=8\n===JOBS===\n===HIST===\n===PROCS===\n""#;

    #[tokio::test]
    async fn one_poll_stays_below_the_connection_limit_of_older_daemons() {
        for count in [7, 100, 500] {
            assert_eq!(poll_old_daemon(count, Some(READING)).await, (count, count));
        }
    }

    #[tokio::test]
    async fn a_silent_daemon_delays_a_large_poll_only_once() {
        assert_eq!(
            poll_old_daemon(200, None).await,
            (0, CACHED_AT_ONCE as usize)
        );
    }

    #[tokio::test]
    async fn a_poll_of_unreachable_workers_does_not_take_the_daemon_for_silent() {
        let dead = r#"{"unreachable":{"error":"lost","age_ms":7}}"#;
        assert_eq!(poll_old_daemon(200, Some(dead)).await, (200, 200));
    }

    #[tokio::test]
    async fn an_older_daemon_still_gives_the_manifest() {
        let tmp = tempfile::tempdir().unwrap();
        let endpoint = Endpoint::new(tmp.path(), Path::new("/catalog"), Path::new("/ssh"));
        std::fs::create_dir(&endpoint.directory).unwrap();
        let private = std::fs::Permissions::from_mode(0o700);
        std::fs::set_permissions(&endpoint.directory, private).unwrap();
        let listener = tokio::net::UnixListener::bind(&endpoint.socket).unwrap();
        let server = tokio::spawn(async move {
            for op in ["files", "manifest"] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let line = read_line(&mut BufReader::new(&mut socket), 1000).await;
                let request: serde_json::Value = serde_json::from_slice(&line.unwrap()).unwrap();
                assert_eq!(request["query"], serde_json::json!({"op":op,"id":"job"}));
                if op == "manifest" {
                    let reply = serde_json::json!({"kind":"manifest","job":{"id":"job"}});
                    send(&mut socket, &reply).await.unwrap();
                }
            }
        });
        let host = serde_json::from_value(serde_json::json!({"name":"w1","ssh":"w1"})).unwrap();
        let reply = endpoint.files(&host, "job").await;
        assert!(matches!(reply, Some(ReadReply::Manifest { job }) if job["id"] == "job"));
        server.await.unwrap();
    }

    #[test]
    fn daemon_scope_includes_the_transport_and_rejects_shared_directories() {
        let tmp = tempfile::tempdir().unwrap();
        let make = |ssh: &str| Endpoint::new(tmp.path(), Path::new("/catalog"), Path::new(ssh));
        let first = make("/bin/one");
        assert_ne!(first.socket, make("/bin/two").socket);
        std::fs::create_dir(&first.directory).unwrap();
        std::fs::set_permissions(&first.directory, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(first.check_directory().is_err());
    }
}
