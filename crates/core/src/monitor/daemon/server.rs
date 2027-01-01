use super::{
    Answer, Endpoint, Event, LOCAL_WAIT, Request, Status,
    feed::{Feed, Network},
    protocol::ReadReply,
    read_line, send,
};
use crate::monitor::{Machine, Monitor};
use anyhow::{Context, Result, ensure};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, broadcast, mpsc};
use tokio::time::{interval, sleep, timeout};

/// Short requests answered at the same time. The others wait for a turn.
const TURNS: usize = 64;
/// Subscriptions and job reads can last long. They never take a turn from a short request.
const LONG_CALLS: usize = 512;
/// Descriptors that neither clients nor worker connections take: the database, locks, signals and
/// the listener use a half, the catalog, new SSH processes and `ssh HOST true` the other half.
const OWN_FILES: u64 = 32;
/// How long a silent client keeps its place when all places are taken.
const SILENCE: Duration = Duration::from_millis(20);
/// The three pipes of one SSH process. Linux adds a process descriptor.
const FILES_PER_WORKER: u64 = if cfg!(target_os = "linux") { 4 } else { 3 };
/// Enough for thousands of workers. macOS refuses a higher soft limit on some versions.
const FILES: u64 = 10_240;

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
        let machines = match hosts {
            Ok(machines) => {
                self.catalog_error = None;
                machines
            }
            Err(error) => {
                self.catalog_error = Some(error.to_string());
                Vec::new()
            }
        };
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

struct Limits {
    files: u64,
    /// One place per local connection.
    clients: Arc<Semaphore>,
    /// All places are taken. Clients without a request leave.
    crowded: Notify,
    turns: Semaphore,
    long_calls: Semaphore,
}

impl Limits {
    fn new(files: u64) -> Self {
        // Fixed shares: clients get a quarter, `OWN_FILES` stay free and workers get the rest.
        let clients = files.min(FILES) as usize / 4;
        Self {
            files,
            clients: Arc::new(Semaphore::new(clients)),
            crowded: Notify::new(),
            turns: Semaphore::new(TURNS),
            // Long calls leave at least a half of the places to short requests.
            long_calls: Semaphore::new(LONG_CALLS.min(clients / 2)),
        }
    }

    /// Workers above the descriptor limit stay on direct SSH. Otherwise they would take the last
    /// descriptors, and then no worker could use the daemon. Workers that are off need none.
    fn observed(&self, mut machines: Vec<Machine>) -> Vec<Machine> {
        machines.retain(|m| m.config.fleet_policy.current_mode() != crate::policy::Mode::Off);
        let most = (self.files - self.files / 4).saturating_sub(OWN_FILES) / FILES_PER_WORKER;
        machines.truncate(most.try_into().unwrap_or(usize::MAX));
        machines
    }

    /// Nothing is accepted during this wait, so every silent client had `SILENCE` to send its line.
    async fn place(&self) -> OwnedSemaphorePermit {
        loop {
            let place = self.clients.clone().acquire_owned();
            match timeout(SILENCE, place).await {
                Ok(place) => return place.expect("never closed"),
                Err(_) => self.crowded.notify_waiters(),
            }
        }
    }
}

/// Open files allowed for this process.
pub(super) fn file_limit() -> libc::rlimit {
    let mut limit = libc::rlimit {
        rlim_cur: libc::RLIM_INFINITY,
        rlim_max: libc::RLIM_INFINITY,
    };
    // SAFETY: the pointer refers to a local value. A failed call leaves the limit unknown.
    unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) };
    limit
}

/// Every worker connection needs two or three descriptors. macOS gives 256 to a login item.
pub(super) fn raise_file_limit() -> u64 {
    let old = file_limit();
    let new = libc::rlimit {
        rlim_cur: old.rlim_cur.max(FILES.min(old.rlim_max)),
        ..old
    };
    // SAFETY: the pointer refers to a local value.
    if new.rlim_cur > old.rlim_cur && unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &new) } == 0 {
        return new.rlim_cur;
    }
    old.rlim_cur
}

/// A full descriptor table or a client that left early. The next client can succeed.
fn transient(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(
            libc::EMFILE
                | libc::ENFILE
                | libc::ENOBUFS
                | libc::ENOMEM
                | libc::ECONNABORTED
                | libc::EINTR
        )
    )
}

fn shortage(error: &anyhow::Error) -> bool {
    error.downcast_ref().is_some_and(transient)
}

async fn accept(
    listener: &UnixListener,
    limits: &Limits,
    reported: &mut bool,
) -> io::Result<(UnixStream, OwnedSemaphorePermit)> {
    let place = limits.place().await;
    loop {
        match listener.accept().await {
            Ok((socket, _)) => return Ok((socket, place)),
            Err(error) if transient(&error) => {
                if !std::mem::replace(reported, true) {
                    eprintln!("Fleet daemon cannot accept a client: {error}. It tries again");
                }
                // The listener stays ready, so a retry without a pause would use a full core.
                sleep(Duration::from_millis(20)).await;
            }
            Err(error) => return Err(error),
        }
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
        let limits = Arc::new(Limits::new(raise_file_limit()));
        let mut reported = false;
        let (shutdown, mut stop) = mpsc::channel(1);
        let (updates, _) = broadcast::channel(128);
        let registry = Arc::new(Mutex::new(Registry::default()));
        let recorder = self.statistics_writer();
        registry
            .lock()
            .unwrap()
            .reload(Ok(limits.observed(first)), ssh, &updates, &recorder);
        let mut reload = interval(Duration::from_secs(3));
        reload.tick().await;
        let mut term = signal(SignalKind::terminate())?;
        loop {
            tokio::select! {
                _ = stop.recv() => break,
                _ = term.recv() => break,
                _ = tokio::signal::ctrl_c() => break,
                _ = reload.tick() => {
                    let hosts = monitor.hosts().map(|all| limits.observed(all));
                    // A full descriptor table is not a broken catalog. Keep the connections.
                    if !hosts.as_ref().is_err_and(shortage) {
                        registry.lock().unwrap().reload(hosts, ssh, &updates,&recorder);
                    }
                },
                incoming = accept(&listener, &limits, &mut reported) => {
                    let (socket, place) = incoming?;
                    let limits = limits.clone();
                    let state = registry.clone();
                    let stop = shutdown.clone();
                    let events = updates.subscribe();
                    tokio::spawn(async move {
                        let _place = place;
                        let _ = admit(socket, state, events, stop, &limits).await;
                    });
                }
            }
        }
        registry.lock().unwrap().workers.clear();
        Ok(())
    }
}

/// Read one request, then wait for a turn. A client that sends nothing holds no turn.
async fn admit(
    mut socket: UnixStream,
    registry: Arc<Mutex<Registry>>,
    events: broadcast::Receiver<Event>,
    stop: mpsc::Sender<()>,
    limits: &Limits,
) -> Result<()> {
    let line = {
        let mut input = BufReader::new(&mut socket);
        tokio::select! {
            // A request that has already arrived wins.
            biased;
            line = timeout(Duration::from_secs(2), read_line(&mut input, 16384)) => line??,
            _ = limits.crowded.notified() => return Ok(()),
        }
    };
    let request = serde_json::from_slice(&line)?;
    match request {
        Request::Subscribe | Request::Read { .. } => {
            let _call = limits.long_calls.try_acquire()?;
            respond(socket, request, registry, events, stop).await
        }
        Request::Stop { .. } => respond(socket, request, registry, events, stop).await,
        // Clients give up after `LOCAL_WAIT`. Nobody reads a later reply.
        _ => {
            timeout(LOCAL_WAIT, async {
                let _turn = limits.turns.acquire().await?;
                respond(socket, request, registry, events, stop).await
            })
            .await?
        }
    }
}

async fn respond(
    mut socket: UnixStream,
    request: Request,
    registry: Arc<Mutex<Registry>>,
    mut events: broadcast::Receiver<Event>,
    stop: mpsc::Sender<()>,
) -> Result<()> {
    match request {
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
    use tokio::io::AsyncWriteExt;

    /// Send one message to `admit` without a listener.
    async fn client(limits: &Arc<Limits>, message: &str) -> UnixStream {
        client_of(limits, Arc::default(), message).await
    }

    async fn client_of(
        limits: &Arc<Limits>,
        registry: Arc<Mutex<Registry>>,
        message: &str,
    ) -> UnixStream {
        let (mut client, server) = UnixStream::pair().unwrap();
        client.write_all(message.as_bytes()).await.unwrap();
        let limits = limits.clone();
        let (updates, events) = broadcast::channel(8);
        tokio::spawn(async move {
            let _updates = updates;
            let (stop, _) = mpsc::channel(1);
            let _ = admit(server, registry, events, stop, &limits).await;
        });
        client
    }

    async fn reply(client: &mut UnixStream) -> Option<String> {
        let line = read_line(&mut BufReader::new(client), 16384).await.ok()?;
        Some(String::from_utf8(line).unwrap())
    }

    const STATUS: &str = "{\"op\":\"status\"}\n";
    const SUBSCRIBE: &str = "{\"op\":\"subscribe\"}\n";
    const READ: &str = "{\"op\":\"read\",\"name\":\"w\",\"ssh\":\"w\",\"query\":{\"op\":\"jobs\",\"history\":0}}\n";

    #[tokio::test]
    async fn short_requests_wait_for_a_turn_until_their_client_gives_up() {
        let limits = Arc::new(Limits::new(u64::MAX));
        let all = limits.turns.acquire_many(TURNS as u32).await.unwrap();
        let mut waiting = client(&limits, STATUS).await;
        let early = timeout(Duration::from_millis(50), reply(&mut waiting)).await;
        assert!(early.is_err(), "{early:?}");
        drop(all);
        assert!(reply(&mut waiting).await.unwrap().contains("workers"));

        let _all = limits.turns.acquire_many(TURNS as u32).await.unwrap();
        let mut late = client(&limits, STATUS).await;
        assert_eq!(reply(&mut late).await, None);
        // The owner of the daemon can stop it even when all turns are taken.
        let mut stop = client(&limits, "{\"op\":\"stop\",\"pid\":0}\n").await;
        assert_eq!(reply(&mut stop).await.unwrap(), "false");
    }

    #[tokio::test]
    async fn silent_clients_and_long_calls_take_no_turn() {
        raise_file_limit();
        let limits = Arc::new(Limits::new(u64::MAX));
        let mut open = Vec::new();
        for message in ["", SUBSCRIBE] {
            for _ in 0..TURNS {
                open.push(client(&limits, message).await);
            }
        }
        assert!(reply(open.last_mut().unwrap()).await.is_some());
        assert_eq!(limits.turns.available_permits(), TURNS);
        assert!(reply(&mut client(&limits, STATUS).await).await.is_some());

        // Over their own limit long calls end at once. Then the client uses SSH.
        let left = limits.long_calls.available_permits() as u32;
        let _rest = limits.long_calls.acquire_many(left).await.unwrap();
        let full = Arc::new(Limits::new(0));
        for limits in [&limits, &full] {
            for message in [SUBSCRIBE, READ] {
                assert_eq!(reply(&mut client(limits, message).await).await, None);
            }
            assert!(reply(&mut client(limits, STATUS).await).await.is_some());
        }
    }

    #[tokio::test]
    async fn a_crowd_of_silent_clients_makes_room_for_requests() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("s");
        let listener = UnixListener::bind(&path).unwrap();
        let limits = Arc::new(Limits::new(64));
        let places = limits.clients.available_permits();
        // All turns are taken, so a request keeps its place until the end of the test.
        let turns = limits.turns.acquire_many(TURNS as u32).await.unwrap();
        let shared = limits.clone();
        let server = tokio::spawn(async move {
            let (updates, _) = broadcast::channel(8);
            loop {
                let (socket, place) = accept(&listener, &shared, &mut false).await.unwrap();
                let (limits, events) = (shared.clone(), updates.subscribe());
                tokio::spawn(async move {
                    let _place = place;
                    let (stop, _) = mpsc::channel(1);
                    let _ = admit(socket, Arc::default(), events, stop, &limits).await;
                });
            }
        });
        let connect = async |message: &str| {
            let mut client = UnixStream::connect(&path).await.unwrap();
            client.write_all(message.as_bytes()).await.unwrap();
            client
        };
        let mut request = connect(STATUS).await;
        let mut silent = Vec::new();
        for _ in 0..3 * places {
            silent.push(connect("{\"op\":").await);
        }
        let mut late = connect("{\"op\":\"stop\",\"pid\":0}\n").await;
        assert_eq!(reply(&mut late).await.unwrap(), "false");
        // The first silent client left before its own deadline of two seconds.
        assert_eq!(silent[0].try_read(&mut [0]).unwrap(), 0);
        drop(turns);
        assert!(reply(&mut request).await.unwrap().contains("workers"));
        server.abort();
    }

    #[tokio::test]
    async fn a_full_descriptor_table_ends_neither_the_loop_nor_the_catalog() {
        const FULL: u64 = 64;
        if file_limit().rlim_cur != FULL {
            // The limit belongs to the process. Run this test again in its own one.
            let name = "monitor::daemon::server::tests::a_full_descriptor_table_ends_neither_the_loop_nor_the_catalog";
            let out = std::process::Command::new("/bin/sh")
                .args(["-c", "ulimit -n 64; exec \"$0\" --nocapture --exact \"$1\""])
                .arg(std::env::current_exe().unwrap())
                .arg(name)
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success() && text.contains("1 passed"), "{text}");
            // Linux repeats the attempt every 20 ms. The daemon reports only the first one.
            let log = String::from_utf8_lossy(&out.stderr);
            assert_eq!(log.matches("cannot accept a client").count(), 1, "{log}");
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let catalog = tmp.path().join("hosts.json");
        fs::write(&catalog, r#"[{"name":"w","ssh":"w"}]"#).unwrap();
        let monitor = Monitor::read_only(catalog, "false".into(), None);
        let path = tmp.path().join("s");
        let listener = UnixListener::bind(&path).unwrap();
        // macOS closes a client that it cannot accept. Linux keeps it waiting.
        let _first = UnixStream::connect(&path).await.unwrap();
        let limits = Limits::new(FULL);
        let mut table = Vec::new();
        while let Ok(file) = File::open("/dev/null") {
            table.push(file);
        }
        let mut reported = false;
        let wait = Duration::from_millis(100);
        let early = timeout(wait, accept(&listener, &limits, &mut reported)).await;
        assert!(early.is_err() && reported);
        assert!(shortage(&monitor.hosts().unwrap_err()));
        drop(table);
        let _second = UnixStream::connect(&path).await.unwrap();
        assert!(accept(&listener, &limits, &mut reported).await.is_ok());
        assert!(monitor.hosts().is_ok());
    }

    #[tokio::test]
    async fn an_unreachable_worker_holds_no_turn_and_no_long_call() {
        let tmp = tempfile::tempdir().unwrap();
        let ssh = tmp.path().join("ssh");
        let script = r#"#!/bin/sh
case " $* " in *' w2 '*) echo 'ssh: connect to host w2 port 22: Operation timed out' >&2; exit 255;; esac
printf '%s\n' '{"protocol":"1","version":"test","snapshot":"===META===\nCORES=8\n===JOBS===\n===HIST===\n===PROCS===\n"}'
exec sleep 60
"#;
        fs::write(&ssh, script).unwrap();
        fs::set_permissions(&ssh, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        let (updates, _events) = broadcast::channel(8);
        let (recorder, _samples) = mpsc::channel(8);
        let machines = ["w1", "w2"].map(|name| {
            let original = serde_json::json!({"name":name,"ssh":name});
            let config = serde_json::from_value(original.clone()).unwrap();
            Machine { config, original }
        });
        let registry = Arc::<Mutex<Registry>>::default();
        registry
            .lock()
            .unwrap()
            .reload(Ok(machines.into()), &ssh, &updates, &recorder);

        // One place is left for each kind of request. Nobody gives it back later than its reply.
        let limits = Arc::new(Limits::new(u64::MAX));
        let _turns = limits.turns.acquire_many(TURNS as u32 - 1).await.unwrap();
        let others = LONG_CALLS as u32 - 1;
        let _calls = limits.long_calls.acquire_many(others).await.unwrap();
        let ask = async |message: &str| {
            reply(&mut client_of(&limits, registry.clone(), message).await).await
        };
        let snapshot = "{\"op\":\"snapshot\",\"name\":\"w2\",\"ssh\":\"w2\"}\n";
        let read = READ.replace("\"w\"", "\"w2\"");
        let dead = |answer: Option<String>| answer.is_some_and(|a| a.contains("unreachable"));
        timeout(Duration::from_secs(20), async {
            while !dead(ask(snapshot).await) {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        for _ in 0..50 {
            assert!(dead(ask(snapshot).await));
            assert!(dead(ask(&read).await));
        }
    }

    #[test]
    fn only_a_shortage_lets_the_accept_loop_continue() {
        for code in [libc::EMFILE, libc::ENFILE, libc::ECONNABORTED] {
            assert!(transient(&io::Error::from_raw_os_error(code)));
        }
        for code in [libc::EBADF, libc::EINVAL, libc::ENOTSOCK] {
            assert!(!transient(&io::Error::from_raw_os_error(code)));
        }
    }

    #[tokio::test]
    async fn workers_that_are_off_take_no_place_in_the_descriptor_limit() {
        let limits = Limits::new(64);
        let most = (16 / FILES_PER_WORKER) as usize;
        let now = crate::monitor::timestamp();
        let (updates, _events) = broadcast::channel(8);
        let (recorder, _samples) = mpsc::channel(8);
        let mut registry = Registry::default();
        // The first workers fill the limit. The mode of all of them ends at `until`.
        let mut observed = |until: i64| {
            let machine = |name: String, policy: serde_json::Value| {
                let original = serde_json::json!({"name":name,"ssh":name,"fleet_policy":policy});
                let config = serde_json::from_value(original.clone()).unwrap();
                Machine { config, original }
            };
            let off = serde_json::json!({"mode":"off","until":until});
            let mut machines: Vec<_> = (0..most)
                .map(|i| machine(format!("a{i}"), off.clone()))
                .collect();
            machines.push(machine("last".into(), serde_json::json!({})));
            let hosts = Ok(limits.observed(machines));
            registry.reload(hosts, Path::new("false"), &updates, &recorder);
            registry.workers.keys().cloned().collect::<Vec<_>>()
        };
        let all: Vec<_> = (0..most).map(|i| format!("a{i}")).collect();
        assert_eq!(observed(now + 3600), ["last"]);
        assert_eq!(observed(now), all);
        assert_eq!(observed(now + 3600), ["last"]);
    }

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
