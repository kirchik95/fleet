//! A live caller owns each ticket. Only local metadata changes take the directory lock.
//! A dead caller releases its ticket lock automatically, even after SIGKILL.
use crate::client::{Client, Writer, nonce, value};
use anyhow::{Context, Result, bail, ensure};
use fleet_core::{
    HostStatus,
    monitor::{PickRejection, Requirements, timestamp},
    settings::drafts::{self, QueueDraft},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{Read, Seek, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Serialize, Deserialize)]
struct Row {
    id: String,
    host: String,
    label: String,
    project: String,
    priority: String,
    status: String,
    queued_at: i64,
    timeout_s: u64,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    #[serde(flatten)]
    row: Row,
    catalog: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    app_parent: Option<libc::pid_t>,
    sequence: u64,
    targets: Vec<String>,
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    locks: HashSet<String>,
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    resource_wait: HashSet<String>,
}

impl Entry {
    fn order(&self) -> (u8, u64) {
        let rank = match self.row.priority.as_str() {
            "high" => 0,
            "low" => 2,
            _ => 1,
        };
        (rank, self.sequence)
    }
}

fn valid(id: &str) -> bool {
    id.strip_prefix("q-")
        .is_some_and(|s| s.len() == 16 && s.bytes().all(|c| c.is_ascii_hexdigit()))
}

fn options() -> OpenOptions {
    let mut opts = OpenOptions::new();
    opts.read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .mode(0o600);
    opts
}

struct Directory {
    path: PathBuf,
    catalog: String,
}

impl Directory {
    fn open(c: &Client<'_>) -> Result<Self> {
        ensure!(
            !c.monitor.is_demo(),
            "The simulator has no local launch queue"
        );
        let path = crate::jobs::index(c)?.with_file_name("queue");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&path)?;
        ensure!(!path.is_symlink(), "Refusing a linked queue directory");
        let config = c
            .monitor
            .path()
            .canonicalize()
            .or_else(|_| std::path::absolute(c.monitor.path()))?;
        let catalog = crate::stage::hex(Sha256::digest(config.as_os_str().as_encoded_bytes()));
        Ok(Self { path, catalog })
    }

    fn lock(&self) -> Result<File> {
        let file = options().create(true).open(self.path.join(".lock"))?;
        ensure!(file.metadata()?.is_file(), "Invalid queue lock");
        file.lock()?;
        Ok(file)
    }

    fn file(&self, id: &str) -> PathBuf {
        self.path.join(format!("{id}.json"))
    }

    // Called with the directory lock. Skip the caller's own file: it holds that lock.
    fn live(&self, owner: &str) -> Result<Vec<Entry>> {
        let mut entries = Vec::new();
        for item in fs::read_dir(&self.path)? {
            let item = item?;
            let filename = item.file_name();
            let Some(id) = filename.to_str().and_then(|f| f.strip_suffix(".json")) else {
                continue;
            };
            if !valid(id) || id == owner || !item.file_type()?.is_file() {
                continue;
            }
            let file = options().open(item.path())?;
            match file.try_lock() {
                Ok(()) => {
                    // A crash can leave a partially written record. Check ownership before parsing.
                    fs::remove_file(item.path())?;
                    continue;
                }
                Err(TryLockError::WouldBlock) => {}
                Err(TryLockError::Error(e)) => return Err(e.into()),
            }
            let entry: Entry = serde_json::from_reader(file)?;
            ensure!(entry.row.id == id, "Queue ID mismatch");
            if entry.catalog == self.catalog {
                entries.push(entry);
            }
        }
        Ok(entries)
    }
}

// Called with the queue lock held. Validate the entire batch and the destination
// before withdrawing any tickets. A failed transfer preserves FIFO sequence numbers.
fn save_drafts(
    c: &Client<'_>,
    dir: &Directory,
    entries: &[Entry],
    mut pending: Vec<QueueDraft>,
) -> Result<Vec<String>> {
    // SAFETY: getppid reads the current parent PID without any arguments.
    let parent = unsafe { libc::getppid() };
    ensure!(
        parent > 1 && !pending.is_empty(),
        "Expected an app queue batch"
    );
    for draft in &mut pending {
        let entry = entries
            .iter()
            .find(|e| e.row.id == draft.id)
            .context("Queue changed during quit")?;
        ensure!(
            entry.app_parent == Some(parent) && entry.row.status == "waiting",
            "Expected a waiting request from this app"
        );
        draft.expires_at = (entry.row.queued_at as u64).saturating_add(entry.row.timeout_s);
    }
    let batch = drafts::PreparedDrafts::append(c.monitor.path(), &pending)?;
    let suffix = nonce(8)?;
    let mut moved = Vec::with_capacity(pending.len());
    let result = pending
        .iter()
        .try_for_each(|draft| -> Result<()> {
            let ticket = dir.file(&draft.id);
            let held = dir.path.join(format!(".{}-{suffix}.saving", draft.id));
            fs::rename(&ticket, &held)?;
            moved.push((ticket, held));
            Ok(())
        })
        .and_then(|_| {
            ensure!(
                pending.iter().all(|d| d.remaining() > 0),
                "Queue entry expired"
            );
            batch.commit()
        });
    if let Err(error) = result {
        // Try every rollback even if one of the files has become inaccessible.
        let mut failed = false;
        for (ticket, held) in moved.into_iter().rev() {
            failed |= fs::rename(held, ticket).is_err();
        }
        ensure!(!failed, "Could not return all requests to the queue");
        return Err(error);
    }
    for (_, held) in moved {
        let _ = fs::remove_file(held);
    }
    Ok(pending.into_iter().map(|d| d.id).collect())
}

pub fn dispatch(c: &Client<'_>, out: Writer<'_>) -> Result<u8> {
    // Read the bounded private request before locking. No input pipe can stall selection.
    let pending = if std::env::var_os("FLEET_APP_QUEUE_DRAFT").is_some() {
        ensure!(
            c.json
                && std::env::var("FLEET_APP_QUEUE_DRAFT").as_deref() == Ok("2")
                && c.a
                    .subcommand_matches("cancel")
                    .is_some_and(|a| value(a, "id") == "desktop-drafts"),
            "Unsupported queue draft transfer"
        );
        const MAX_BATCH: u64 = 512 * 1024;
        let mut bytes = Vec::new();
        std::io::stdin()
            .take(MAX_BATCH + 1)
            .read_to_end(&mut bytes)?;
        ensure!(bytes.len() as u64 <= MAX_BATCH, "Queue batch too large");
        Some(serde_json::from_slice::<Vec<QueueDraft>>(&bytes)?)
    } else {
        None
    };
    let dir = Directory::open(c)?;
    let lock = dir.lock()?;
    let mut entries = dir.live("")?;
    if let Some(pending) = pending {
        let saved = save_drafts(c, &dir, &entries, pending)?;
        drop(lock);
        writeln!(out, "{}", json!({"ok":true,"saved":saved}))?;
    } else if let Some(args) = c.a.subcommand_matches("cancel") {
        let id = value(args, "id");
        ensure!(valid(id), "Invalid queue ID");
        let entry = entries
            .iter()
            .find(|e| e.row.id == id)
            .context("No such local queue entry")?;
        ensure!(
            entry.row.status == "waiting",
            "Worker preparation has already started for {id}"
        );
        fs::remove_file(dir.file(id))?;
        drop(lock);
        c.emit(
            out,
            &json!({"ok":true, "id":id, "status":"cancelled"}),
            format!("Cancelled {id}"),
        )?;
    } else {
        drop(lock);
        entries.sort_by_key(Entry::order);
        let rows: Vec<_> = entries.into_iter().map(|e| e.row).collect();
        if c.json {
            let mut list = json!({"ok":true,"queue":rows});
            if std::env::var("FLEET_APP_QUEUE_PROBE").as_deref() == Ok("1") {
                list["drafts"] = json!(1);
            }
            writeln!(out, "{list}")?;
        } else if rows.is_empty() {
            writeln!(out, "No local launches in the queue.")?;
        } else {
            for row in rows {
                writeln!(
                    out,
                    "{}  {}  {}  {}  {}  {}",
                    row.id, row.priority, row.status, row.host, row.project, row.label
                )?;
            }
        }
    }
    Ok(0)
}

/// Only a fresh selection can narrow the workers that must respect this ticket.
/// A failed catalog read leaves the previous list intact.
#[derive(Default)]
pub struct Contention {
    pub targets: Option<Vec<String>>,
    pub local_only: bool,
    resource_wait: HashSet<String>,
}

impl Contention {
    pub fn hold_named(&mut self, host: &str, lock: Option<&str>) {
        self.targets = Some(vec![host.into()]);
        if lock.is_some() {
            self.resource_wait.insert(host.into());
        }
    }

    pub fn observe<'a>(
        &mut self,
        req: &Requirements,
        mut skipped: Vec<String>,
        workers: impl Iterator<Item = &'a HostStatus>,
    ) {
        // Keep our place for a slot, reservation or shared resource. A worker
        // short of RAM or disk can still take a different queued request.
        for h in workers {
            match req.evaluate(h) {
                Err(PickRejection::Resource(_)) => {
                    // Evaluation reports a lock conflict before checking slot capacity.
                    if h.occupied_slots() < h.effective_max_jobs() as usize {
                        self.resource_wait.insert(h.name.clone());
                    }
                    skipped.push(h.name.clone());
                }
                Err(
                    PickRejection::Reserved
                    | PickRejection::Exclusive(_)
                    | PickRejection::Slots { .. },
                ) => {
                    skipped.push(h.name.clone());
                }
                _ => {}
            }
        }
        self.targets = Some(skipped);
    }
}

pub struct Ticket {
    dir: Directory,
    entry: Entry,
    pub(crate) restored: bool,
    exclusive: bool,
    app_parent: Option<libc::pid_t>,
    deadline: Option<u64>,
    file: File,
    started: Instant,
    last_refusal: Option<String>,
}

impl Ticket {
    fn targets(c: &Client<'_>, req: &Requirements) -> Result<Vec<String>> {
        let host = value(c.a, "host");
        if host == "auto" {
            Ok(c.monitor
                .hosts()?
                .into_iter()
                .filter(|h| req.catalog_rejection(&h.config).is_none())
                .map(|h| h.config.name)
                .collect())
        } else {
            Ok(vec![c.launch_host(host)?.name])
        }
    }

    pub fn enter(
        c: &mut Client<'_>,
        req: &Requirements,
        project: &str,
        limit: Duration,
    ) -> Result<Self> {
        ensure!(!limit.is_zero(), "--queue requires a positive --wait-lock");
        let app_parent = if c.caller() == "fleet-next" {
            std::env::var("FLEET_APP_QUEUE_PARENT")
                .ok()
                .map(|pid| pid.parse())
                .transpose()
                .context("Invalid queue parent PID")?
        } else {
            None
        };
        let dir = Directory::open(c)?;
        let host = value(c.a, "host");
        let targets = Self::targets(c, req)?;
        let priority =
            c.a.get_one::<String>("priority")
                .cloned()
                .unwrap_or_else(|| "normal".into());
        // Only a child of the submitting app may use a preassigned ID or consume a draft.
        // SAFETY: getppid reads the current parent PID without any arguments.
        let desktop = app_parent.is_some_and(|pid| pid > 1 && pid == unsafe { libc::getppid() });
        let id = match std::env::var("FLEET_APP_QUEUE_ID") {
            Ok(id) if desktop => {
                ensure!(valid(&id), "Invalid desktop queue ID");
                id
            }
            _ => format!("q-{}", nonce(8)?),
        };
        let restore = std::env::var_os("FLEET_APP_QUEUE_RESTORE")
            .map(|s| QueueDraft::from_restore(s.to_str().context("Invalid queue draft encoding")?))
            .transpose()?;
        if let Some(draft) = &restore {
            ensure!(
                desktop && draft.id != id,
                "Expected a new desktop queue request"
            );
        }
        let lock = dir.lock()?;
        let sequence = dir
            .live("")?
            .iter()
            .map(|e| e.sequence)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .context("Queue sequence exhausted")?;
        // Never use the automatic display label, which contains words from the command.
        let label = if c.a.value_source("label") == Some(clap::parser::ValueSource::CommandLine) {
            value(c.a, "label").to_owned()
        } else {
            String::new()
        };
        let queued_at = timestamp();
        let timeout_s = restore.as_ref().map_or(limit.as_secs(), |draft| {
            draft
                .expires_at
                .saturating_sub(queued_at as u64)
                .min(limit.as_secs())
        });
        // The app also shows and saves a wall-clock deadline. On macOS, sleep can
        // advance that clock without advancing Instant. Terminal tickets keep their own timer.
        let deadline = desktop.then(|| (queued_at as u64).saturating_add(timeout_s));
        ensure!(timeout_s > 0, "Queue draft expired");
        let row = Row {
            id,
            host: if host == "auto" {
                "auto".into()
            } else {
                targets[0].clone()
            },
            label,
            project: project.into(),
            priority,
            status: "waiting".into(),
            queued_at,
            timeout_s,
        };
        let entry = Entry {
            row,
            app_parent: app_parent.filter(|_| desktop),
            catalog: dir.catalog.clone(),
            sequence,
            targets,
            locks: req.locks.iter().cloned().collect(),
            resource_wait: HashSet::new(),
        };
        let mut file = options().create_new(true).open(dir.file(&entry.row.id))?;
        file.lock()?;
        file.write_all(&serde_json::to_vec(&entry)?)?;
        // Consume once under the same queue lock, before exposing a runnable ticket.
        // Any earlier validation or file error leaves the draft available for review.
        if let Some(draft) = &restore
            && let Err(error) = drafts::remove(c.monitor.path(), draft)
        {
            let _ = fs::remove_file(dir.file(&entry.row.id));
            return Err(error);
        }
        drop(lock);
        c.extra["queue_id"] = json!(entry.row.id);
        if !c.json && !c.a.get_flag("quiet") {
            eprintln!(
                "fleet: queued {}. Cancel with fleet queue cancel {}",
                entry.row.id, entry.row.id
            );
        }
        Ok(Self {
            dir,
            entry,
            restored: restore.is_some(),
            exclusive: req.exclusive,
            app_parent,
            deadline,
            file,
            started: Instant::now(),
            last_refusal: None,
        })
    }

    fn path(&self) -> PathBuf {
        self.dir.file(&self.entry.row.id)
    }

    fn owns_ticket(&self) -> Result<bool> {
        let current = match self.path().symlink_metadata() {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            other => other?,
        };
        let owned = self.file.metadata()?;
        Ok(current.ino() == owned.ino() && current.dev() == owned.dev())
    }

    // On app exit the CLI is reparented. Only stop a waiting ticket, never
    // interrupt a submission that may have already reached the worker.
    fn app_exited(&self) -> bool {
        // SAFETY: getppid reads the current parent PID without any arguments.
        self.app_parent
            .is_some_and(|pid| unsafe { libc::getppid() } != pid)
    }

    fn check(&self, c: &mut Client<'_>) -> Result<()> {
        let id = &self.entry.row.id;
        if self.app_exited() || !self.owns_ticket()? {
            c.stage = "queue";
            c.code = 130;
            c.extra = json!({"queue_id":id,"status":"cancelled"});
            bail!("Queue entry {id} was cancelled")
        }
        if self.remaining().is_zero() {
            fs::remove_file(self.path())?;
            c.stage = "queue";
            c.code = 75;
            c.extra = json!({"queue_id":id,"queue_status":"timeout"});
            if let Some(why) = &self.last_refusal {
                c.extra["last_refusal"] = json!(why);
                bail!("Queue entry {id} timed out before launch: {why}")
            }
            bail!("Queue entry {id} timed out before launch")
        }
        Ok(())
    }

    fn occupied(&self) -> Result<HashSet<String>> {
        let mut entries = self.dir.live(&self.entry.row.id)?;
        entries.sort_by_key(Entry::order);
        let mut blocked = HashSet::new();
        let mut resources: HashMap<String, HashSet<String>> = HashMap::new();
        for entry in entries {
            if entry.row.status == "submitting" {
                blocked.extend(entry.targets);
                continue;
            }
            if entry.order() >= self.entry.order() {
                continue;
            }
            for host in entry.targets {
                // A request for db + cache waiting on db keeps its place for both locks.
                // A later cache request waits locally and must not block unrelated work either.
                if entry.resource_wait.contains(&host)
                    || resources
                        .get(&host)
                        .is_some_and(|locks| !locks.is_disjoint(&entry.locks))
                {
                    resources
                        .entry(host)
                        .or_default()
                        .extend(entry.locks.iter().cloned());
                } else {
                    blocked.insert(host);
                }
            }
        }
        for (host, locks) in resources {
            if self.exclusive || !locks.is_disjoint(&self.entry.locks) {
                blocked.insert(host);
            }
        }
        Ok(blocked)
    }

    pub fn blocked(&self, c: &mut Client<'_>) -> Result<HashSet<String>> {
        let _lock = self.dir.lock()?;
        self.check(c)?;
        self.occupied()
    }

    pub fn refused(
        &mut self,
        c: &mut Client<'_>,
        why: String,
        turn: Option<Contention>,
    ) -> Result<()> {
        self.last_refusal = Some(why);
        let _lock = self.dir.lock()?;
        self.check(c)?;
        if let Some(turn) = turn
            && let Some(targets) = turn.targets
            && (self.entry.targets != targets || self.entry.resource_wait != turn.resource_wait)
        {
            self.entry.targets = targets;
            self.entry.resource_wait = turn.resource_wait;
            self.save("waiting")?;
        }
        Ok(())
    }

    pub fn remaining(&self) -> Duration {
        remaining_wait(
            self.entry.row.timeout_s,
            self.started.elapsed(),
            self.deadline,
            timestamp() as u64,
        )
    }

    pub fn withdraw(&self, c: &mut Client<'_>) -> Result<()> {
        let _lock = self.dir.lock()?;
        self.check(c)?;
        fs::remove_file(self.path())?;
        Ok(())
    }

    pub async fn interrupted(&self) {
        while !self.app_exited() && self.path().exists() {
            let remaining = self.remaining();
            if remaining.is_zero() {
                break;
            }
            tokio::time::sleep(remaining.min(Duration::from_millis(150))).await;
        }
    }

    // The eligibility check and the switch to submitting are atomic with cancellation.
    pub fn claim(&mut self, c: &mut Client<'_>, host: &str) -> Result<bool> {
        let _lock = self.dir.lock()?;
        self.check(c)?;
        ensure!(
            self.entry.row.host == "auto" || self.entry.row.host == host,
            "Queued worker changed during selection"
        );
        if self.occupied()?.contains(host) {
            return Ok(false);
        }
        self.check(c)?;
        if !self.entry.targets.iter().any(|name| name == host) {
            self.entry.targets.push(host.into());
        }
        self.entry.resource_wait.remove(host);
        let all = std::mem::replace(&mut self.entry.targets, vec![host.into()]);
        self.save("submitting")?;
        self.entry.targets = all;
        Ok(true)
    }

    pub fn retry(&mut self) -> Result<()> {
        let _lock = self.dir.lock()?;
        self.save("waiting")
    }

    fn save(&mut self, status: &str) -> Result<()> {
        self.entry.row.status = status.into();
        self.file.rewind()?;
        self.file.set_len(0)?;
        self.file.write_all(&serde_json::to_vec(&self.entry)?)?;
        Ok(())
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if let Ok(_lock) = self.dir.lock()
            && self.owns_ticket().unwrap_or(false)
        {
            let _ = fs::remove_file(self.path());
        }
    }
}

fn remaining_wait(timeout_s: u64, elapsed: Duration, deadline: Option<u64>, now: u64) -> Duration {
    let remaining = Duration::from_secs(timeout_s).saturating_sub(elapsed);
    deadline.map_or(remaining, |end| {
        remaining.min(Duration::from_secs(end.saturating_sub(now)))
    })
}

#[test]
fn sleep_cannot_extend_an_app_request_or_shorten_a_terminal_request() {
    // Ten seconds awake, then the laptop slept through the absolute deadline.
    let elapsed = Duration::from_secs(10);
    assert_eq!(
        remaining_wait(600, elapsed, Some(1600), 1700),
        Duration::ZERO
    );
    assert_eq!(
        remaining_wait(600, elapsed, Some(1600), 1598),
        Duration::from_secs(2)
    );
    assert_eq!(
        remaining_wait(600, elapsed, None, 1700),
        Duration::from_secs(590)
    );
    // A backwards wall clock cannot extend the monotonic timer.
    assert_eq!(
        remaining_wait(600, elapsed, Some(1600), 900),
        Duration::from_secs(590)
    );
}
