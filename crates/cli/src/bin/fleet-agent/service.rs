use crate::{PROTOCOL, VERSION, monitor};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{Notify, Semaphore, watch};
use tokio::time::{sleep, timeout};

const STATUS: u8 = 1;
const STREAM: u8 = 2;
const STOP: u8 = 3;

pub struct Agent {
    dir: PathBuf,
    socket: PathBuf,
    enabled: PathBuf,
}

impl Agent {
    pub fn new() -> Result<Self> {
        let home = PathBuf::from(std::env::var_os("HOME").context("Missing HOME")?);
        ensure!(home.is_absolute(), "Expected an absolute HOME");
        let dir = home.join(".local/state/fleet/agent");
        Ok(Self {
            socket: dir.join("v1.sock"),
            enabled: dir.join("enabled"),
            dir,
        })
    }

    fn check(&self) -> Result<()> {
        let info = self.dir.symlink_metadata()?;
        // SAFETY: geteuid has no preconditions.
        ensure!(
            info.is_dir() && info.mode() & 0o077 == 0 && info.uid() == unsafe { libc::geteuid() },
            "Agent state must be a private user-owned directory"
        );
        Ok(())
    }

    fn prepare(&self) -> Result<()> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.dir)?;
        self.check()
    }

    async fn request(&self, op: u8) -> Result<Option<Value>> {
        if !self.dir.try_exists()? {
            return Ok(None);
        }
        self.check()?;
        timeout(Duration::from_secs(2), async {
            loop {
                let socket = match UnixStream::connect(&self.socket).await {
                    Ok(s) => s,
                    Err(e)
                        if matches!(
                            e.kind(),
                            ErrorKind::NotFound | ErrorKind::ConnectionRefused
                        ) =>
                    {
                        return Ok(None);
                    }
                    Err(e) => return Err(e.into()),
                };
                if let Some(response) = exchange(socket, op).await? {
                    let info: Value = serde_json::from_slice(&response)?;
                    ensure!(info["protocol"] == PROTOCOL, "Incompatible worker agent");
                    return Ok(Some(info));
                }
                // An ending agent removes its socket first, so the next attempt finds nobody.
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .context("Agent did not respond")?
    }

    async fn start(&self) -> Result<Value> {
        ensure!(self.enabled.is_file(), "Agent monitoring is disabled");
        if let Some(info) = self.request(STATUS).await? {
            return Ok(info);
        }
        let mut cmd = Command::new(std::env::current_exe()?);
        cmd.arg("serve")
            .current_dir(&self.dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // SAFETY: setsid is async-signal-safe. This worker must outlive the SSH relay.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = cmd.spawn()?;
        // The socket lock arbitrates simultaneous first connections.
        for _ in 0..60 {
            sleep(Duration::from_millis(50)).await;
            if let Some(info) = self.request(STATUS).await? {
                return Ok(info);
            }
            if child.try_wait()?.is_some() && !self.enabled.is_file() {
                break;
            }
        }
        let _ = child.kill();
        let _ = child.wait();
        bail!("Agent startup failed. Check fleet-agent serve on the worker")
    }

    pub async fn control(&self, action: &str) -> Result<Value> {
        if (action == "stop" || action == "restart") && self.dir.try_exists()? {
            self.check()?;
            if self.enabled.try_exists()? {
                fs::remove_file(&self.enabled)?;
            }
            if self.request(STOP).await?.is_some() {
                for _ in 0..50 {
                    if !self.socket.try_exists()? {
                        break;
                    }
                    sleep(Duration::from_millis(40)).await;
                }
                ensure!(!self.socket.try_exists()?, "Agent did not stop");
            }
        }
        let info = if action == "start" || action == "restart" {
            self.prepare()?;
            File::options()
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&self.enabled)?;
            Some(self.start().await?)
        } else {
            self.request(STATUS).await?
        };
        let mut result = info.unwrap_or_else(|| json!({"running":false}));
        result["enabled"] = self.enabled.is_file().into();
        result["installed"] = true.into();
        result["installed_version"] = VERSION.into();
        Ok(result)
    }

    pub async fn serve(&self) -> Result<()> {
        self.prepare()?;
        let lock = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(self.dir.join("v1.lock"))?;
        lock.try_lock().context("Agent already running")?;
        ensure!(
            self.enabled.is_file(),
            "Enable monitoring with fleet-agent start"
        );
        if let Ok(meta) = self.socket.symlink_metadata() {
            ensure!(
                meta.file_type().is_socket(),
                "Unexpected file at agent socket"
            );
            fs::remove_file(&self.socket)?;
        }
        let listener = UnixListener::bind(&self.socket)?;
        let _guard = SocketGuard(&self.socket);
        let mut term = signal(SignalKind::terminate())?;
        let (frames, _) = watch::channel(None);
        let refresh = Arc::new(Notify::new());
        let sampler = tokio::spawn(monitor::run(
            self.dir.parent().unwrap().to_owned(),
            frames.clone(),
            refresh.clone(),
        ));
        let shutdown = Arc::new(Notify::new());
        let limit = Arc::new(Semaphore::new(64));
        loop {
            tokio::select! {
                _ = shutdown.notified()=>break,
                _ = term.recv()=>break,
                _ = tokio::signal::ctrl_c()=>break,
                conn = listener.accept()=>{
                    let (socket,_) = conn?;
                    let Ok(permit)=limit.clone().try_acquire_owned() else {continue};
                    let (frames,refresh,shutdown)=(frames.clone(),refresh.clone(),shutdown.clone());
                    tokio::spawn(async move {
                        let _permit=permit;
                        let _=respond(socket,frames,refresh,shutdown).await;
                    });
                }
            }
        }
        sampler.abort();
        Ok(())
    }

    pub async fn relay(&self) -> Result<()> {
        self.start().await?;
        let mut socket = UnixStream::connect(&self.socket).await?;
        socket.write_u8(STREAM).await?;
        crate::relay::run(socket, self.dir.parent().unwrap().to_owned()).await
    }
}

struct SocketGuard<'a>(&'a std::path::Path);
impl Drop for SocketGuard<'_> {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0);
    }
}

/// `None` means that the agent closed the connection without an answer. It does so when it
/// ends after the connection, or when it has too many clients.
async fn exchange(mut socket: UnixStream, op: u8) -> Result<Option<Vec<u8>>> {
    let mut response = Vec::new();
    let result = async {
        socket.write_u8(op).await?;
        socket.take(4096).read_to_end(&mut response).await
    }
    .await;
    match result {
        Ok(0) => Ok(None),
        Ok(_) => Ok(Some(response)),
        // macOS can report `NotConnected` for a write at the moment of the close.
        Err(e)
            if matches!(
                e.kind(),
                ErrorKind::BrokenPipe | ErrorKind::ConnectionReset | ErrorKind::NotConnected
            ) =>
        {
            Ok(None)
        }
        Err(e) => Err(e.into()),
    }
}

async fn respond(
    mut socket: UnixStream,
    frames: watch::Sender<monitor::Frame>,
    refresh: Arc<Notify>,
    shutdown: Arc<Notify>,
) -> Result<()> {
    match timeout(Duration::from_secs(2), socket.read_u8()).await?? {
        op @ (STATUS | STOP) => {
            let info = json!({"pid":std::process::id(),"running":true,"version":VERSION,
                "protocol":PROTOCOL,"subscribers":frames.receiver_count()});
            socket.write_all(info.to_string().as_bytes()).await?;
            socket.shutdown().await?;
            if op == STOP {
                shutdown.notify_one()
            }
        }
        STREAM => {
            let mut rx = frames.subscribe();
            // Always start with a sample taken for a live subscriber, never an old idle reading.
            refresh.notify_one();
            loop {
                tokio::select! {
                    _=socket.read_u8()=>break,
                    ready=rx.changed()=>{
                        ready?;
                        let frame=rx.borrow_and_update().clone().context("Probe unavailable")?;
                        timeout(Duration::from_secs(3),socket.write_all(&frame)).await??;
                    }
                }
            }
        }
        _ => bail!("Unknown agent operation"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ask an agent that closes the first connection without an answer.
    async fn ask(ends: bool) -> Option<Value> {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("agent");
        let agent = Agent {
            socket: dir.join("v1.sock"),
            enabled: dir.join("enabled"),
            dir,
        };
        agent.prepare().unwrap();
        let listener = UnixListener::bind(&agent.socket).unwrap();
        let guard = agent.socket.clone();
        let server = tokio::spawn(async move {
            let (first, _) = listener.accept().await.unwrap();
            // Linux reports a reset for a request that nobody read, macOS an end of file.
            first.readable().await.unwrap();
            if ends {
                fs::remove_file(guard).unwrap();
                return;
            }
            drop(first);
            let (mut next, _) = listener.accept().await.unwrap();
            assert_eq!(next.read_u8().await.unwrap(), STATUS);
            let info = json!({"running":true,"protocol":PROTOCOL});
            next.write_all(info.to_string().as_bytes()).await.unwrap();
        });
        let info = agent.request(STATUS).await.unwrap();
        server.await.unwrap();
        info
    }

    #[tokio::test]
    async fn a_connection_that_an_ending_agent_closes_means_no_agent() {
        assert_eq!(ask(true).await, None);
        assert_eq!(ask(false).await.unwrap()["running"], true);
    }
}
