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
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::time::timeout;

const HISTORY: usize = 12;
use protocol::{MAX_FRAME, ReadQuery, ReadReply};
const LOCAL_WAIT: Duration = Duration::from_millis(400);

#[derive(Clone, Debug)]
pub struct Endpoint {
    directory: PathBuf,
    socket: PathBuf,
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
    #[serde(default)]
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
        Self { directory, socket }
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
        timeout(LOCAL_WAIT, async {
            let mut socket = self.connect(&request).await?;
            let reply = read_line(&mut socket, MAX_FRAME).await?;
            Ok::<_, anyhow::Error>(serde_json::from_slice(&reply)?)
        })
        .await
        .context("Fleet daemon did not respond")?
    }

    /// Capability only. Job submissions must travel over a separate SSH invocation.
    pub async fn supports_stage(&self, host: &crate::HostConfig) -> bool {
        self.ask(Request::StageSupported {
            name: host.name.clone(),
            ssh: host.ssh.clone(),
        })
        .await
        .unwrap_or(false)
    }

    /// Every read is independent. A missing, old or busy daemon can be bypassed safely.
    pub async fn read(&self, host: &crate::HostConfig, query: ReadQuery) -> Option<ReadReply> {
        query.validate().ok()?;
        let request = Request::Read {
            name: host.name.clone(),
            ssh: host.ssh.clone(),
            query,
        };
        let mut socket = timeout(LOCAL_WAIT, self.connect(&request))
            .await
            .ok()?
            .ok()?;
        let line = timeout(
            Duration::from_millis(2500),
            read_line(&mut socket, MAX_FRAME),
        )
        .await
        .ok()?
        .ok()?;
        match serde_json::from_slice(&line).ok()? {
            ReadReply::Unavailable => None,
            reply => Some(reply),
        }
    }

    pub(super) async fn jobs(&self, worker: &Machine, history: usize) -> Option<Reading> {
        let ReadReply::Jobs {
            active,
            history,
            now,
        } = self
            .read(&worker.config, ReadQuery::Jobs { history })
            .await?
        else {
            return None;
        };
        let mut host = worker.initial();
        host.transport = "agent".into();
        parse::job_rows(host, active, history, now).ok()
    }

    pub async fn status(&self) -> Result<Option<Status>> {
        match self.ask(Request::Status).await {
            Ok(status) => Ok(Some(status)),
            Err(e)
                if e.downcast_ref::<std::io::Error>().is_some_and(|io| {
                    matches!(
                        io.kind(),
                        ErrorKind::NotFound | ErrorKind::ConnectionRefused
                    )
                }) =>
            {
                Ok(None)
            }
            Err(e) => Err(e),
        }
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

    pub(super) async fn cached(&self, worker: &Machine, query: &Query) -> Option<Reading> {
        if query.history > HISTORY
            || !query.affinity_dir.is_empty()
            || !query.image_sets.is_empty()
            || query.timeout != Query::default().timeout
        {
            return None;
        }
        let request = Request::Snapshot {
            name: worker.config.name.clone(),
            ssh: worker.config.ssh.clone(),
        };
        let raw = self.ask::<Option<String>>(request).await.ok()??;
        let mut host = worker.initial();
        host.transport = "daemon".into();
        let mut row = parse::reading(host, worker, &raw).ok()?;
        let skip = row.history.len().saturating_sub(query.history);
        row.history.drain(..skip);
        row.host.history.drain(..skip);
        Some(row)
    }
}

async fn read_line(input: &mut (impl AsyncBufRead + Unpin), limit: u64) -> Result<Vec<u8>> {
    let mut line = Vec::new();
    input.take(limit).read_until(b'\n', &mut line).await?;
    ensure!(
        line.pop() == Some(b'\n'),
        "Missing or oversized Fleet frame"
    );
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

    #[tokio::test]
    async fn framed_reads_require_a_terminator_and_enforce_the_limit() {
        let mut bytes = &b"first\nsecond\n"[..];
        assert_eq!(read_line(&mut bytes, 6).await.unwrap(), b"first");
        assert!(read_line(&mut bytes, 6).await.is_err());
        assert!(read_line(&mut &b"incomplete"[..], 22).await.is_err());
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
