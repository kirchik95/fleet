//! Only the SSH helper can manage disk space. The monitoring protocol is read-only.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

const DAY: Duration = Duration::from_secs(86400);
/// A low disk shortens the period, but there must be time to look into a new failure.
const FRESH: Duration = Duration::from_secs(3600);
/// A launch that has not published its job by then is lost. `stage.sh` has the same limit.
const START_LIMIT: Duration = Duration::from_secs(30);

fn period(days: &str) -> Result<Duration> {
    let days = days.parse()?;
    ensure!((1..=3650).contains(&days), "Expected 1..3650 days");
    Ok(DAY * days)
}

/// Free bytes on the disk that holds `path`.
fn free_space(path: &Path) -> Result<u64> {
    let df = Command::new("df").arg("-kP").arg(path).output()?;
    let text = String::from_utf8(df.stdout)?;
    let row = text.lines().last().context("Missing disk row")?;
    let kb = row
        .split_whitespace()
        .nth(3)
        .context("Missing free space")?;
    Ok(kb.parse::<u64>()? * 1024)
}

fn safe(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 255
        && !s.starts_with('.')
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
}

fn isolated(name: &str) -> bool {
    let mut parts = name.rsplitn(3, '-');
    safe(name)
        && parts
            .next()
            .is_some_and(|p| p.len() == 4 && p.bytes().all(|v| v.is_ascii_hexdigit()))
        && parts
            .next()
            .is_some_and(|t| t.len() == 6 && t.bytes().all(|v| v.is_ascii_digit()))
        && parts.next().is_some_and(|p| !p.is_empty())
}

fn directory(path: &Path) -> Result<fs::Metadata> {
    ensure!(
        path.canonicalize()? == path,
        "Expected a direct Fleet directory"
    );
    let md = path.symlink_metadata()?;
    ensure!(md.is_dir(), "Expected a directory");
    Ok(md)
}

/// Measure without following symlinks or walking into mounted filesystems.
fn measure(
    root: &Path,
    newer_than: Option<SystemTime>,
    mut fingerprint: Option<&mut Sha256>,
) -> Result<u64> {
    let device = directory(root)?.dev();
    let mut pending = vec![root.to_owned()];
    let mut bytes = 0u64;
    while let Some(path) = pending.pop() {
        let meta = path.symlink_metadata()?;
        ensure!(meta.dev() == device, "Nested mount");
        if let Some(t) = newer_than {
            ensure!(meta.modified()? <= t, "Changed since the run");
        }
        if let Some(hash) = &mut fingerprint {
            let name = path.as_os_str().as_encoded_bytes();
            hash.update(name.len().to_le_bytes());
            hash.update(name);
            hash.update(meta.ino().to_le_bytes());
            hash.update(meta.len().to_le_bytes());
            hash.update(meta.ctime().to_le_bytes());
            hash.update(meta.ctime_nsec().to_le_bytes());
            hash.update(meta.mtime().to_le_bytes());
            hash.update(meta.mtime_nsec().to_le_bytes());
        }
        if meta.is_dir() {
            let start = pending.len();
            for e in fs::read_dir(path)? {
                pending.push(e?.path())
            }
            if fingerprint.is_some() {
                pending[start..].sort_unstable();
            }
        } else if meta.is_file() {
            bytes = bytes.saturating_add(meta.len())
        }
    }
    Ok(bytes)
}

/// Check a process, or a process group for a negative number.
fn running(id: i32) -> bool {
    // SAFETY: Signal 0 checks the target without sending a signal.
    unsafe { libc::kill(id, 0) == 0 }
}

/// Read a PID. The negative form of 0 and 1 would address other processes.
fn read_pid(path: &Path) -> Option<i32> {
    let text = fs::read_to_string(path).ok()?;
    text.trim().parse().ok().filter(|pid| *pid > 1)
}

/// A file that has just disappeared also counts: a launch or a job changes it right now.
fn recent(path: &Path) -> bool {
    let changed = path.symlink_metadata().and_then(|md| md.modified());
    !changed.is_ok_and(|time| time.elapsed().is_ok_and(|age| age >= START_LIMIT))
}

/// A job counts while its runner or the process group of its command is alive.
fn active_job(record: &Path) -> bool {
    let job: Value = fs::read(record)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let runner = job["pid"].as_i64().and_then(|n| i32::try_from(n).ok());
    let group = read_pid(&record.with_extension("pgid"));
    group.is_some_and(|id| running(-id))
        || runner
            .filter(|pid| *pid > 1)
            .map_or_else(|| recent(record), running)
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    name: String,
    dev: u64,
    ino: u64,
}

struct Store {
    state: PathBuf,
    work: PathBuf,
    caches: PathBuf,
}

impl Store {
    fn new(home: &Path) -> Result<Self> {
        let home = home.canonicalize()?;
        let state = home.join(".local/state/fleet");
        directory(&state)?;
        Ok(Self {
            state,
            work: home.join("fleet-work"),
            caches: home.join("fleet-cache/cargo-target"),
        })
    }
    fn failed(&self, id: &str) -> Result<()> {
        ensure!(safe(id), "Invalid job ID");
        let p = self.state.join("results").join(format!("{id}.json"));
        ensure!(p.canonicalize()? == p && p.is_file(), "Missing job result");
        let job: Value = serde_json::from_slice(&fs::read(p)?)?;
        ensure!(
            job["id"] == id && job["exit_code"].as_i64().is_some_and(|n| n != 0),
            "Not a failed job"
        );
        Ok(())
    }
    fn record(&self, id: &str, path: &Path) -> Result<()> {
        use std::io::Write;
        self.failed(id)?;
        let name = path
            .file_name()
            .and_then(|v| v.to_str())
            .context("Missing copy name")?;
        ensure!(
            isolated(name) && path.canonicalize()? == self.work.join(name) && !path.is_symlink(),
            "Expected a disposable copy"
        );
        let md = directory(&self.work.join(name))?;
        let dir = self.state.join("failed-copies");
        fs::create_dir_all(&dir)?;
        directory(&dir)?;
        let data = Receipt {
            name: name.to_string(),
            dev: md.dev(),
            ino: md.ino(),
        };
        let mut receipt = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(dir.join(id))?;
        receipt.write_all(&serde_json::to_vec(&data)?)?;
        Ok(())
    }
    /// A restart of the worker leaves records behind, so a file alone does not mean a job.
    fn idle(&self) -> Result<bool> {
        let lock = self.state.join("exclusive.lock");
        if lock.try_exists()? && read_pid(&lock.join("pid")).map_or_else(|| recent(&lock), running)
        {
            return Ok(false);
        }
        let jobs = self.state.join("jobs");
        if jobs.try_exists()? {
            directory(&jobs)?;
            for e in fs::read_dir(jobs)? {
                let path = e?.path();
                let busy = match path.extension().and_then(|s| s.to_str()) {
                    Some("json") => active_job(&path),
                    Some("starting" | "claim") => recent(&path),
                    _ => false,
                };
                if busy {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// Receipts of failed copies with their age, the oldest first.
    fn receipts(&self) -> Result<Vec<(Duration, PathBuf)>> {
        let dir = self.state.join("failed-copies");
        let mut list = vec![];
        if dir.try_exists()? {
            directory(&dir)?;
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                let age = entry.metadata()?.modified()?.elapsed().unwrap_or_default();
                list.push((age, entry.path()));
            }
        }
        list.sort_unstable();
        list.reverse();
        Ok(list)
    }

    /// The job's results are outside the copy and do not depend on it.
    fn candidate(&self, receipt: &Path) -> Result<(String, u64)> {
        let id = receipt
            .file_name()
            .and_then(|s| s.to_str())
            .context("Bad receipt")?;
        let md = receipt.symlink_metadata()?;
        ensure!(md.is_file() && md.len() < 1024, "Receipt not eligible");
        self.failed(id)?;
        let item: Receipt = serde_json::from_slice(&fs::read(receipt)?)?;
        ensure!(isolated(&item.name), "Unexpected directory");
        let work = self.work.join(&item.name);
        let current = directory(&work)?;
        ensure!(
            (current.dev(), current.ino()) == (item.dev, item.ino),
            "Reused path"
        );
        let bytes = measure(&work, Some(md.modified()?), None)?;
        Ok((item.name, bytes))
    }

    /// Drop the receipt of a copy that is gone. `fleet gc` and a second cleanup also remove
    /// copies, so the receipt can be gone too.
    fn forget(&self, receipt: &Path) {
        let name = fs::read(receipt)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Receipt>(&bytes).ok())
            .map(|item| item.name);
        if let Some(name) = name
            && let Err(e) = self.work.join(name).symlink_metadata()
            && e.kind() == std::io::ErrorKind::NotFound
        {
            let _ = fs::remove_file(receipt);
        }
    }

    /// Remove copies older than `limit`, the oldest first. While the disk lacks `missing`
    /// bytes, younger copies go too.
    fn sweep(&self, limit: Duration, mut missing: u64) -> Result<Value> {
        ensure!(self.idle()?, "Worker is busy");
        let (mut copies, mut bytes) = (0, 0);
        for (age, receipt) in self.receipts()? {
            let keep = if missing > 0 { FRESH } else { limit };
            if age < keep {
                break;
            }
            let Ok((name, size)) = self.candidate(&receipt) else {
                self.forget(&receipt);
                continue;
            };
            // A launch waits only five seconds for the lock, so do the slow removal without it.
            // If it stops halfway, `fleet gc` finds the rest under the new name.
            let old = self.work.join(format!("removed-{name}"));
            if let Err(e) = self.change(|| Ok(fs::rename(self.work.join(name), &old)?)) {
                ensure!(copies > 0, e);
                break;
            }
            // A container can leave files of another user. rm removes all the others.
            if Command::new("rm").arg("-rf").arg(old).status()?.success() {
                self.forget(&receipt);
                copies += 1;
                bytes += size;
                missing = missing.saturating_sub(size);
            }
        }
        Ok(json!({"removed":copies,"bytes":bytes}))
    }

    fn cache(&self, name: &str) -> Result<Value> {
        ensure!(
            safe(name) && super::stage::slug(name, 80) == name,
            "Invalid project cache"
        );
        let path = self.caches.join(name);
        let mut digest = Sha256::new();
        let bytes = measure(&path, None, Some(&mut digest))?;
        let token: String = digest
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        Ok(json!({"name":name,"bytes":bytes,"token":token}))
    }
    fn report(&self, limit: Duration) -> Result<Value> {
        let (mut copies, mut bytes) = (0, 0);
        for (age, receipt) in self.receipts()? {
            if age < limit {
                break;
            }
            if let Ok((_, size)) = self.candidate(&receipt) {
                copies += 1;
                bytes += size;
            }
        }
        let mut caches = vec![];
        if self.caches.try_exists()? {
            directory(&self.caches)?;
            for entry in fs::read_dir(&self.caches)? {
                if let Some(name) = entry?.file_name().to_str()
                    && let Ok(item) = self.cache(name)
                {
                    caches.push(item);
                }
            }
        }
        caches.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
        let days = limit.as_secs() / DAY.as_secs();
        Ok(json!({"idle":self.idle()?,"days":days,"copies":copies,"bytes":bytes,"caches":caches}))
    }

    /// The existing launcher also takes admit.lock while reserving a slot.
    fn change<T>(&self, action: impl FnOnce() -> Result<T>) -> Result<T> {
        let lock = self.state.join("admit.lock");
        let owner = std::process::id().to_string();
        fs::create_dir(&lock).context("Another launch or cleanup is in progress")?;
        struct Guard(PathBuf);
        impl Drop for Guard {
            fn drop(&mut self) {
                let _ = fs::remove_file(self.0.join("cleanup.pid"));
                let _ = fs::remove_dir(&self.0);
            }
        }
        let _lock = Guard(lock.clone());
        fs::write(lock.join("cleanup.pid"), owner)?;
        ensure!(self.idle()?, "Worker is busy");
        action()
    }
    fn clear(&self, name: &str, token: &str) -> Result<Value> {
        let row = self.cache(name)?;
        ensure!(
            row["token"] == token,
            "Cache changed. Inspect storage again"
        );
        fs::remove_dir_all(self.caches.join(name))?;
        Ok(json!({"removed":name,"bytes":row["bytes"]}))
    }
}

pub fn command(action: &str, args: &[&str]) -> Result<()> {
    let home = std::env::var_os("HOME").context("Missing HOME")?;
    let store = Store::new(Path::new(&home))?;
    let reply = match (action, args) {
        ("record", [id, path]) => return store.record(id, Path::new(path)),
        ("inspect", [days]) => store.report(period(days)?)?,
        ("sweep", [days]) => store.sweep(period(days)?, 0)?,
        ("sweep", [days, gib]) => {
            let keep = (gib.parse::<f64>()? * f64::from(1 << 30)) as u64;
            // An unknown amount of free space is no reason to hurry.
            let free = free_space(&store.work).unwrap_or(u64::MAX);
            store.sweep(period(days)?, keep.saturating_sub(free))?
        }
        ("clear", [name, token]) => store.change(|| store.clear(name, token))?,
        _ => bail!("Unknown storage action"),
    };
    println!("{reply}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    fn setup() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join(".local/state/fleet/results")).unwrap();
        let store = Store::new(dir.path()).unwrap();
        (dir, store)
    }
    fn touch(path: &Path, age: Duration) {
        let time = SystemTime::now() - age;
        fs::File::open(path).unwrap().set_modified(time).unwrap();
    }
    /// The copy of a job that failed this long ago. It holds three bytes.
    fn failed(s: &Store, id: &str, age: Duration) -> PathBuf {
        let work = s.work.join(format!("{id}-031112-df98"));
        fs::create_dir_all(&work).unwrap();
        fs::write(work.join("a"), b"abc").unwrap();
        fs::write(
            s.state.join(format!("results/{id}.json")),
            json!({"id":id,"exit_code":1}).to_string(),
        )
        .unwrap();
        s.record(id, &work).unwrap();
        let receipt = s.state.join("failed-copies").join(id);
        for path in [&work.join("a"), &work, &receipt] {
            touch(path, age);
        }
        work
    }
    #[test]
    fn only_failed_owned_copies_are_eligible() {
        let (_home, s) = setup();
        let work = failed(&s, "job", Duration::ZERO);
        let receipt = s.state.join("failed-copies/job");
        assert_eq!(s.candidate(&receipt).unwrap().1, 3);
        fs::rename(&work, s.work.join("previous")).unwrap();
        fs::create_dir(&work).unwrap();
        assert!(s.candidate(&receipt).is_err());
        // Another directory has the name now. Its receipt goes only after the directory.
        touch(&receipt, DAY * 2);
        s.sweep(DAY, 0).unwrap();
        assert!(receipt.exists() && work.exists());
        fs::remove_dir(&work).unwrap();
        assert_eq!(s.sweep(DAY, 0).unwrap()["removed"], 0);
        assert!(!receipt.exists());
        assert!(!isolated("../escape-123456-abcd"));
        assert!(!isolated("shared-copy"));
    }
    #[test]
    fn a_low_disk_takes_the_oldest_copies_and_spares_fresh_ones() {
        let (home, s) = setup();
        assert!(free_space(home.path()).unwrap() > 0);
        let [next, old, fresh, edited, second, foreign] = [
            ("next", FRESH * 3),
            ("old", FRESH * 9),
            ("fresh", FRESH / 2),
            ("edited", FRESH * 8),
            ("second", FRESH * 7),
            ("foreign", FRESH * 10),
        ]
        .map(|(id, age)| failed(&s, id, age));
        fs::write(edited.join("a"), "my fix").unwrap();
        // This account cannot empty the directory, as with files from a container.
        let mode = |dir, bits| fs::set_permissions(dir, fs::Permissions::from_mode(bits)).unwrap();
        let cache = foreign.join("cache");
        fs::create_dir(&cache).unwrap();
        fs::write(cache.join("b"), "abc").unwrap();
        mode(&cache, 0o555);
        for path in [&cache.join("b"), &cache, &foreign] {
            touch(path, FRESH * 11);
        }
        // With enough space all of them stay until the end of the period.
        assert_eq!(s.sweep(DAY, 0).unwrap()["removed"], 0);
        // Two copies give the missing four bytes. The other two do not stop the cleanup.
        let report = s.sweep(DAY, 4).unwrap();
        assert_eq!(report, json!({"removed":2,"bytes":6}));
        assert!(!old.exists() && !second.exists() && next.exists());
        let rest = s.work.join("removed-foreign-031112-df98");
        assert!(!rest.join("a").exists() && rest.join("cache/b").exists());
        mode(&rest.join("cache"), 0o755);
        fs::create_dir(s.state.join("jobs")).unwrap();
        let job = s.state.join("jobs/active.json");
        fs::write(&job, "1").unwrap();
        assert!(s.sweep(DAY, u64::MAX).is_err() && next.exists());
        fs::remove_file(job).unwrap();
        assert_eq!(s.sweep(DAY, u64::MAX).unwrap()["removed"], 1);
        assert!(!next.exists() && fresh.exists() && edited.exists());
        assert!(!s.state.join("admit.lock").exists());
    }
    #[test]
    fn records_of_dead_jobs_do_not_block_the_cleanup() {
        use std::os::unix::process::CommandExt;
        let (_home, s) = setup();
        let jobs = s.state.join("jobs");
        let lock = s.state.join("exclusive.lock");
        for dir in [&jobs, &lock] {
            fs::create_dir(dir).unwrap();
        }
        let mut child = Command::new("true").spawn().unwrap();
        let dead = child.id();
        child.wait().unwrap();
        let record = jobs.join("job.json");
        let write = |pid| fs::write(&record, json!({"id":"job","pid":pid}).to_string()).unwrap();
        write(dead);
        fs::write(lock.join("pid"), dead.to_string()).unwrap();
        let old = START_LIMIT * 2;
        for name in ["lost.starting", "lost.claim", "empty.json"] {
            fs::write(jobs.join(name), "").unwrap();
            assert!(!s.idle().unwrap(), "{name}");
            touch(&jobs.join(name), old);
            assert!(s.idle().unwrap(), "{name}");
        }
        let work = failed(&s, "old", DAY * 2);
        assert_eq!(s.sweep(DAY, 0).unwrap()["removed"], 1);
        assert!(!work.exists());

        // The runner is gone, but its command still runs in its own group.
        let mut command = Command::new("sleep")
            .arg("60")
            .process_group(0)
            .spawn()
            .unwrap();
        fs::write(jobs.join("job.pgid"), command.id().to_string()).unwrap();
        assert!(!s.idle().unwrap());
        command.kill().unwrap();
        command.wait().unwrap();
        assert!(s.idle().unwrap());

        let this = std::process::id();
        write(this);
        assert!(!s.idle().unwrap());
        write(dead);
        fs::write(lock.join("pid"), this.to_string()).unwrap();
        assert!(!s.idle().unwrap());
        // An exclusive launch creates the lock before its runner writes the PID.
        fs::remove_file(lock.join("pid")).unwrap();
        assert!(!s.idle().unwrap());
        touch(&lock, old);
        assert!(s.idle().unwrap());
    }
    #[test]
    fn cache_confirmation_is_bound_to_directory_and_idle_state() {
        let (home, s) = setup();
        let c = s.caches.join("shop");
        fs::create_dir_all(&c).unwrap();
        let old = s.cache("shop").unwrap();
        fs::write(c.join("object"), b"changed").unwrap();
        assert!(s.clear("shop", old["token"].as_str().unwrap()).is_err());
        let nested = c.join("debug/target");
        fs::create_dir_all(&nested).unwrap();
        let object = nested.join("object");
        fs::write(&object, b"one").unwrap();
        let reviewed = s.cache("shop").unwrap();
        fs::write(&object, b"two").unwrap();
        fs::File::open(object)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH)
            .unwrap();
        assert!(
            s.clear("shop", reviewed["token"].as_str().unwrap())
                .is_err()
        );
        let target = home.path().join("my-files");
        fs::create_dir(&target).unwrap();
        symlink(&target, s.caches.join("link")).unwrap();
        assert!(s.cache("link").is_err());
        assert!(s.cache("../my-files").is_err());
        let new = s.cache("shop").unwrap();
        let clear = || s.change(|| s.clear("shop", new["token"].as_str().unwrap()));
        fs::create_dir(s.state.join("jobs")).unwrap();
        for f in [
            "jobs/pending.starting",
            "jobs/active.json",
            "exclusive.lock",
        ] {
            fs::write(s.state.join(f), "1").unwrap();
            assert!(clear().is_err());
            assert!(c.exists());
            fs::remove_file(s.state.join(f)).unwrap();
        }
        assert!(clear().is_ok());
        assert!(!c.exists() && target.exists());
    }
}
