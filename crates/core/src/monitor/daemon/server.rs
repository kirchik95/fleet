use super::{
    Answer, Endpoint, Event, Request, Status,
    feed::{Feed, Network},
    protocol::ReadReply,
    read_line, send,
};
use crate::monitor::{Machine, Monitor};
use anyhow::{Context, Result, ensure};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{Semaphore, broadcast, mpsc};
use tokio::time::{interval, timeout};

#[derive(Default)]
struct Registry {
    workers: BTreeMap<String, Feed>,
    catalog_error: Option<String>,
    network: Arc<Network>,
}

impl Registry {
    fn reload(
        &mut self,
        hosts: Result<Vec<Machine>>,
        ssh: &Path,
        updates: &broadcast::Sender<Event>,
        recorder: &mpsc::Sender<super::statistics::Sample>,
    ) {
        let mut machines = match hosts {
            Ok(machines) => {
                self.catalog_error = None;
                machines
            }
            Err(error) => {
                self.catalog_error = Some(error.to_string());
                Vec::new()
            }
        };
        machines.retain(|m| m.config.fleet_policy.current_mode() != crate::policy::Mode::Off);
        let old_count = self.workers.len();
        self.workers.retain(|name, feed| {
            machines
                .iter()
                .any(|m| &m.config.name == name && m.config == feed.config)
        });
        let changed = self.workers.len() != old_count || self.workers.len() != machines.len();
        for machine in machines {
            self.workers
                .entry(machine.config.name.clone())
                .or_insert_with(|| {
                    let network = self.network.clone();
                    Feed::spawn(
                        machine,
                        ssh.to_owned(),
                        updates.clone(),
                        recorder.clone(),
                        network,
                    )
                });
        }
        if changed {
            let _ = updates.send(Event::new("catalog", None));
        }
    }

    fn status(&self) -> Status {
        Status {
            pid: std::process::id(),
            version: env!("CARGO_PKG_VERSION").into(),
            workers: self
                .workers
                .iter()
                .map(|(name, feed)| feed.status(name))
                .collect(),
            catalog_error: self.catalog_error.clone(),
        }
    }
}

struct SocketGuard {
    path: PathBuf,
    _lock: File,
}

impl Drop for SocketGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

impl Endpoint {
    fn bind(&self) -> Result<(UnixListener, SocketGuard)> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.directory)?;
        self.check_directory()?;
        let lock = File::options()
            .create(true)
            .write(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(self.socket.with_extension("lock"))?;
        lock.try_lock().context("Fleet daemon already running")?;
        if let Ok(meta) = self.socket.symlink_metadata() {
            ensure!(
                meta.file_type().is_socket(),
                "Unexpected file at {}",
                self.socket.display()
            );
            fs::remove_file(&self.socket)?;
        }
        let listener = UnixListener::bind(&self.socket)
            .context("Bind Fleet socket (try a shorter state directory)")?;
        Ok((
            listener,
            SocketGuard {
                path: self.socket.clone(),
                _lock: lock,
            },
        ))
    }

    pub async fn serve(&self, monitor: &Monitor) -> Result<()> {
        let ssh = monitor
            .ssh_program()
            .context("Daemon requires a real catalog")?;
        let first = monitor.hosts()?;
        let (listener, _guard) = self.bind()?;
        let (shutdown, mut stop) = mpsc::channel(1);
        let (updates, _) = broadcast::channel(128);
        let registry = Arc::new(Mutex::new(Registry::default()));
        let recorder = self.statistics_writer();
        registry
            .lock()
            .unwrap()
            .reload(Ok(first), ssh, &updates, &recorder);
        let slots = Arc::new(Semaphore::new(64));
        let mut reload = interval(Duration::from_secs(3));
        reload.tick().await;
        let mut term = signal(SignalKind::terminate())?;
        loop {
            tokio::select! {
                _ = stop.recv() => break,
                _ = term.recv() => break,
                _ = tokio::signal::ctrl_c() => break,
                _ = reload.tick() => {
                    let hosts = monitor.hosts();
                    registry.lock().unwrap().reload(hosts, ssh, &updates,&recorder);
                },
                incoming = listener.accept() => {
                    let (socket, _) = incoming?;
                    let Ok(permit) = slots.clone().try_acquire_owned() else {continue};
                    let state = registry.clone();
                    let stop = shutdown.clone();
                    let events = updates.subscribe();
                    tokio::spawn(async move {
                        let _permit = permit;
                        let _ = respond(socket, state, events, stop).await;
                    });
                }
            }
        }
        registry.lock().unwrap().workers.clear();
        Ok(())
    }
}

async fn respond(
    mut socket: UnixStream,
    registry: Arc<Mutex<Registry>>,
    mut events: broadcast::Receiver<Event>,
    stop: mpsc::Sender<()>,
) -> Result<()> {
    let line = timeout(
        Duration::from_secs(2),
        read_line(&mut BufReader::new(&mut socket), 16384),
    )
    .await??;
    match serde_json::from_slice::<Request>(&line)? {
        Request::Snapshot { name, ssh } => {
            let answer = registry
                .lock()
                .unwrap()
                .workers
                .get(&name)
                .filter(|feed| feed.config.ssh == ssh)
                .map_or(Answer::Unknown, Feed::snapshot);
            send(&mut socket, &answer).await
        }
        Request::StageSupported {
            name,
            ssh,
            agent_version,
        } => {
            let supported = registry
                .lock()
                .unwrap()
                .workers
                .get(&name)
                .is_some_and(|feed| {
                    feed.config.ssh == ssh && feed.supports_stage(agent_version.as_deref())
                });
            send(&mut socket, &supported).await
        }
        Request::Read { name, ssh, query } => {
            query.validate()?;
            // Release the registry before waiting on a worker. Other hosts stay independent.
            let reply = registry
                .lock()
                .unwrap()
                .workers
                .get(&name)
                .filter(|feed| feed.config.ssh == ssh)
                .map_or(Answer::Unknown, |feed| feed.request(query));
            let result = match reply {
                Answer::Fresh(rx) => timeout(Duration::from_secs(2), rx)
                    .await
                    .ok()
                    .and_then(Result::ok),
                Answer::Unreachable { unreachable } => {
                    let answer = Answer::<ReadReply>::Unreachable { unreachable };
                    return send(&mut socket, &answer).await;
                }
                Answer::Unknown => None,
            };
            send(&mut socket, &result.unwrap_or(ReadReply::Unavailable)).await
        }
        Request::Status => {
            let status = registry.lock().unwrap().status();
            send(&mut socket, &status).await
        }
        Request::Stop { pid } => {
            if pid != std::process::id() {
                return send(&mut socket, &false).await;
            }
            send(&mut socket, &true).await?;
            let _ = stop.try_send(());
            Ok(())
        }
        Request::Subscribe => {
            send(&mut socket, &Event::new("ready", None)).await?;
            let mut end = [0];
            loop {
                let event = tokio::select! {
                    _ = socket.read(&mut end) => return Ok(()),
                    result = timeout(Duration::from_secs(10),events.recv()) => match result {
                        Err(_) => Event::new("heartbeat",None),
                        Ok(Ok(e)) => e,
                        Ok(Err(broadcast::error::RecvError::Lagged(_))) => Event::new("resync",None),
                        Ok(Err(broadcast::error::RecvError::Closed)) => return Ok(()),
                    }
                };
                send(&mut socket, &event).await?;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reload_follows_an_edited_worker() {
        let (updates, mut events) = broadcast::channel(8);
        let (recorder, _samples) = mpsc::channel(8);
        let mut registry = Registry::default();
        let mut reload = |slots: u32| {
            let original = serde_json::json!({"name":"w1","ssh":"w1","max_jobs":slots});
            let config = serde_json::from_value(original.clone()).unwrap();
            let machines = vec![Machine { config, original }];
            registry.reload(Ok(machines), Path::new("false"), &updates, &recorder);
            registry.workers["w1"].config.max_jobs
        };
        assert_eq!(reload(1), 1);
        assert!(events.try_recv().is_ok());
        // The same catalog keeps the connection. A new limit applies to the next sample.
        assert_eq!(reload(1), 1);
        assert!(events.try_recv().is_err());
        assert_eq!(reload(4), 4);
        assert!(events.try_recv().is_ok());
    }
}
