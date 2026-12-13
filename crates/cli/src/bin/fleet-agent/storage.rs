//! Only the SSH helper can manage disk space. The monitoring protocol is read-only.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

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
    fn idle(&self) -> Result<bool> {
        if self.state.join("exclusive.lock").try_exists()? {
            return Ok(false);
        }
        let jobs = self.state.join("jobs");
        if jobs.try_exists()? {
            directory(&jobs)?;
            for e in fs::read_dir(jobs)? {
                if matches!(
                    e?.path().extension().and_then(|s| s.to_str()),
                    Some("json" | "starting" | "claim")
                ) {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    fn candidate(&self, receipt: &Path, age: Duration) -> Result<(PathBuf, u64)> {
        let id = receipt
            .file_name()
            .and_then(|s| s.to_str())
            .context("Bad receipt")?;
        let md = receipt.symlink_metadata()?;
        ensure!(
            md.is_file() && md.len() < 1024 && md.modified()?.elapsed()? >= age,
            "Receipt not eligible"
        );
        self.failed(id)?;
        let item: Receipt = serde_json::from_slice(&fs::read(receipt)?)?;
        ensure!(isolated(&item.name), "Unexpected directory");
        let work = self.work.join(&item.name);
        let current = directory(&work)?;
        ensure!(
            (current.dev(), current.ino()) == (item.dev, item.ino),
            "Reused path"
        );
        let out = self.state.join("out").join(id);
        if out.try_exists()? {
            directory(&out)?;
            ensure!(fs::read_dir(out)?.next().is_none(), "Outputs retained");
        }
        let bytes = measure(&work, Some(md.modified()?), None)?;
        Ok((work, bytes))
    }

    fn copies(&self, days: u16, apply: bool) -> Result<(u64, u64)> {
        ensure!((1..=3650).contains(&days), "Expected 1..3650 days");
        let mut count = 0;
        let mut bytes = 0;
        let dir = self.state.join("failed-copies");
        if dir.try_exists()? {
            directory(&dir)?;
            for entry in fs::read_dir(&dir)? {
                let path = entry?.path();
                let Ok((copy, size)) =
                    self.candidate(&path, Duration::from_secs(u64::from(days) * 86400))
                else {
                    continue;
                };
                if apply {
                    fs::remove_dir_all(&copy)?;
                    fs::remove_file(path)?;
                }
                count += 1;
                bytes += size;
            }
        }
        Ok((count, bytes))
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
    fn report(&self, days: u16) -> Result<Value> {
        let (copies, bytes) = self.copies(days, false)?;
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
        Ok(json!({"idle":self.idle()?,"days":days,"copies":copies,"bytes":bytes,"caches":caches}))
    }

    /// The existing launcher also takes admit.lock while reserving a slot.
    fn change(&self, action: impl FnOnce() -> Result<Value>) -> Result<Value> {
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
        ("inspect", [days]) => store.report(days.parse()?)?,
        ("sweep", [days]) => store.change(|| {
            let (copies, bytes) = store.copies(days.parse()?, true)?;
            Ok(json!({"removed":copies,"bytes":bytes}))
        })?,
        ("clear", [name, token]) => store.change(|| store.clear(name, token))?,
        _ => bail!("Unknown storage action"),
    };
    println!("{reply}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    fn setup() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join(".local/state/fleet/results")).unwrap();
        let store = Store::new(dir.path()).unwrap();
        (dir, store)
    }
    #[test]
    fn only_failed_owned_copies_are_eligible() {
        let (_home, s) = setup();
        let work = s.work.join("sample-031112-df98");
        fs::create_dir_all(&work).unwrap();
        fs::write(work.join("a"), b"abc").unwrap();
        fs::write(
            s.state.join("results/job.json"),
            br#"{"id":"job","exit_code":1}"#,
        )
        .unwrap();
        s.record("job", &work).unwrap();
        let receipt = s.state.join("failed-copies/job");
        assert_eq!(s.candidate(&receipt, Duration::ZERO).unwrap().1, 3);
        assert_eq!(s.copies(1, true).unwrap().0, 0);
        assert!(work.exists());
        fs::create_dir_all(s.state.join("out/job")).unwrap();
        fs::write(s.state.join("out/job/unpulled"), "result").unwrap();
        assert!(s.candidate(&receipt, Duration::ZERO).is_err());
        fs::remove_dir_all(s.state.join("out/job")).unwrap();
        fs::rename(&work, s.work.join("previous")).unwrap();
        fs::create_dir(&work).unwrap();
        assert!(s.candidate(&receipt, Duration::ZERO).is_err());
        assert!(!isolated("../escape-123456-abcd"));
        assert!(!isolated("shared-copy"));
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
