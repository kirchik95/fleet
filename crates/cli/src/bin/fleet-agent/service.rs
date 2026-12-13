use crate::{PROTOCOL, VERSION, monitor};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{Notify, Semaphore, mpsc, watch};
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
            let mut socket = match UnixStream::connect(&self.socket).await {
                Ok(s) => s,
                Err(e)
                    if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) =>
                {
                    return Ok(None);
                }
                Err(e) => return Err(e.into()),
            };
            socket.write_u8(op).await?;
            let mut response = Vec::new();
            socket.take(4096).read_to_end(&mut response).await?;
            let info: Value = serde_json::from_slice(&response)?;
            ensure!(info["protocol"] == PROTOCOL, "Incompatible worker agent");
            Ok(Some(info))
        })
        .await
        .context("Agent did not respond")?
    }

    async fn start(&self) -> Result<Value> {
        self.check()?;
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
        // SSH sends one heartbeat per frame. EOF must end the relay even on an idle worker.
        let (tx, mut rx) = mpsc::channel(1);
        std::thread::spawn(move || {
            let mut input = std::io::stdin().lock();
            let mut byte = [0];
            while input.read_exact(&mut byte).is_ok() && byte[0] == b'\n' {
                if tx.blocking_send(()).is_err() {
                    break;
                }
            }
        });
        let mut buf = vec![0; 65536];
        let mut out = std::io::stdout().lock();
        let deadline = sleep(Duration::from_secs(40));
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                _=&mut deadline=>break,
                beat=rx.recv()=>{
                    if beat.is_none() {break}
                    deadline.as_mut().reset(tokio::time::Instant::now()+Duration::from_secs(40));
                }
                n=socket.read(&mut buf)=>{
                    let n=n?;
                    if n==0 {break}
                    out.write_all(&buf[..n])?;
                    out.flush()?;
                }
            }
        }
        Ok(())
    }
}

struct SocketGuard<'a>(&'a std::path::Path);
impl Drop for SocketGuard<'_> {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0);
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
