//! Download only manifest entries. Publish a directory only after verifying every file.
use super::{Direction, hex, nul_list, rsync};
use crate::{client::*, project::expand};
use anyhow::{Context, Result, bail, ensure};
use fleet_core::HostConfig;
use fleet_core::monitor::daemon::protocol::{ReadQuery, ReadReply};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::ffi::CString;
use std::fs::{self, File};
use std::io::Read;
use std::mem::MaybeUninit;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use tokio::process::Command;

const PARTIAL: &str = ".fleet-partial-";
const PARTIAL_AGE: Duration = Duration::from_secs(24 * 3600);

#[derive(Deserialize)]
struct Artifact {
    path: String,
    size: u64,
    sha256: String,
}

fn validate(items: &[Artifact], limit: u64) -> Result<u64> {
    let mut total = 0u64;
    let mut paths = HashSet::new();
    for file in items {
        let name = &file.path;
        ensure!(
            !name.starts_with('~')
                && !name.contains(['\\', '\0'])
                && name.split('/').all(|s| !matches!(s, "" | "." | ".."))
                && paths.insert(name),
            "Unsafe or duplicate artifact path: {name:?}"
        );
        ensure!(
            file.sha256.len() == 64 && file.sha256.bytes().all(|c| c.is_ascii_hexdigit()),
            "Invalid SHA-256"
        );
        total = total
            .checked_add(file.size)
            .context("Artifact size overflow")?;
    }
    ensure!(
        limit == 0 || total <= limit.saturating_mul(1024 * 1024),
        "Artifacts exceed --max-mb"
    );
    Ok(total)
}
fn verify(dir: &Path, items: &[Artifact]) -> Result<()> {
    let mut buf = [0; 65536];
    for item in items {
        let mut path = dir.to_owned();
        for part in item.path.split('/') {
            path.push(part);
            ensure!(!path.is_symlink(), "Linked artifact: {}", path.display());
        }
        let info = path.metadata()?;
        ensure!(
            info.is_file() && info.len() == item.size,
            "Incorrect artifact size or type: {}",
            item.path
        );
        let mut f = File::open(&path)?;
        let mut digest = Sha256::new();
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            digest.update(&buf[..n]);
        }
        ensure!(
            hex(digest.finalize()) == item.sha256,
            "SHA-256 mismatch for {}",
            item.path
        );
    }
    Ok(())
}
/// The files of one pull before Fleet publishes them. After a lost connection the same pull
/// continues with them. A lock keeps other pulls and their cleanup away.
struct Staging {
    path: PathBuf,
    lock: Option<Lock>,
    discard: bool,
}

/// A process that another thread starts holds a copy of the descriptor for a moment.
/// Closing would leave the lock to this copy.
struct Lock(File);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Lock a directory that no other pull uses.
fn claim(path: &Path) -> Result<Lock> {
    let dir = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(path)?;
    dir.try_lock()?;
    let dir = Lock(dir);
    // The previous owner can publish or remove the directory just before the lock.
    let (held, named) = (dir.0.metadata()?, path.symlink_metadata()?);
    ensure!(
        (held.dev(), held.ino()) == (named.dev(), named.ino()),
        "Replaced directory"
    );
    Ok(dir)
}

/// Keep only regular files that belong to this manifest: complete ones with the right hash
/// and shorter ones, which rsync completes. Links could lead rsync out of the directory.
fn prune(root: &Path, dir: &Path, items: &HashMap<PathBuf, &Artifact>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let (path, info) = (entry.path(), entry.metadata()?);
        if info.is_dir() {
            prune(root, &path, items)?;
            // This fails for a directory that still holds files.
            let _ = fs::remove_dir(&path);
        } else if !(info.is_file() && info.nlink() == 1)
            || !items.get(path.strip_prefix(root)?).is_some_and(|item| {
                info.len() < item.size || verify(root, std::slice::from_ref(*item)).is_ok()
            })
        {
            fs::remove_file(&path)?;
        }
    }
    Ok(())
}

impl Staging {
    fn open(parent: &Path, id: &str, items: &[Artifact]) -> Result<Self> {
        let mut key = Sha256::new();
        for item in items {
            // A path cannot contain NUL. Another manifest of the job gets another directory.
            key.update(format!("{}\0{}\0{}\0", item.path, item.size, item.sha256));
        }
        let path = parent.join(format!("{PARTIAL}{id}-{}", &hex(key.finalize())[..16]));
        let names = items.iter().map(|i| (PathBuf::from(&i.path), i)).collect();
        let _ = fs::create_dir(&path);
        let (path, lock) = if let Ok(lock) = claim(&path)
            && prune(&path, &path, &names).is_ok()
        {
            (path, Some(lock))
        } else {
            // Another pull of this job works there, or this disk has no locks. Start from zero.
            let path = parent.join(format!("{PARTIAL}{}", nonce(8)?));
            fs::create_dir(&path)?;
            let lock = claim(&path).ok();
            (path, lock)
        };
        let staging = Self {
            path,
            lock,
            discard: true,
        };
        staging.sweep(1);
        Ok(staging)
    }

    /// Remove what earlier pulls to this place left, except the newest `spare` ones of the last
    /// day. A running pull holds its lock.
    fn sweep(&self, spare: usize) {
        let entries = self.path.parent().and_then(|dir| fs::read_dir(dir).ok());
        let mut others: Vec<_> = entries
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                let entry = entry.ok()?;
                let name = entry.file_name();
                let path = entry.path();
                if !name.as_bytes().starts_with(PARTIAL.as_bytes()) || path == self.path {
                    return None;
                }
                let lock = claim(&path).ok()?;
                Some((lock.0.metadata().ok()?.modified().ok()?, path, lock))
            })
            .collect();
        others.sort_by_key(|(changed, ..)| std::cmp::Reverse(*changed));
        for (index, (changed, path, _lock)) in others.iter().enumerate() {
            if index >= spare || changed.elapsed().is_ok_and(|age| age >= PARTIAL_AGE) {
                let _ = fs::remove_dir_all(path);
            }
        }
    }

    /// Let rsync hold the lock too. It can outlive a killed pull and still write here.
    fn lend(&self, cmd: &mut Command) {
        let Some(fd) = self.lock.as_ref().map(|lock| lock.0.as_raw_fd()) else {
            return;
        };
        // SAFETY: Only fcntl runs between fork and exec. The descriptor stays open in `self`.
        unsafe {
            cmd.pre_exec(move || match libc::fcntl(fd, libc::F_SETFD, 0) {
                0 => Ok(()),
                _ => Err(std::io::Error::last_os_error()),
            });
        }
    }

    /// Leave the received data for the next attempt, and only this data for this worker and
    /// destination. A disk without room for all files of the job gets its space back.
    fn keep(&mut self, total: u64) -> bool {
        let empty = fs::read_dir(&self.path).map_or(true, |mut list| list.next().is_none());
        self.discard = empty || free_space(&self.path).is_none_or(|free| free < total.into());
        if !self.discard {
            if let Some(lock) = &self.lock {
                let _ = lock.0.set_modified(SystemTime::now());
            }
            self.sweep(0);
        }
        !self.discard
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        if self.discard {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

fn free_space(path: &Path) -> Option<u128> {
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut info = MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: The path ends with NUL, and the call fills the structure when it returns 0.
    let info = unsafe {
        if libc::statvfs(path.as_ptr(), info.as_mut_ptr()) != 0 {
            return None;
        }
        info.assume_init()
    };
    Some(u128::from(info.f_bavail) * u128::from(info.f_frsize))
}

pub async fn pull(
    c: &Client<'_>,
    h: &HostConfig,
    id: &str,
    dest: &str,
    limit: u64,
    overwrite: bool,
) -> Result<Value> {
    let started = std::time::Instant::now();
    validate_id(id)?;
    // The name becomes a directory. A catalog edited by hand can hold any text.
    ensure!(
        !h.name.contains('/') && !matches!(h.name.as_str(), "." | ".."),
        "Invalid destination host"
    );
    let manifest: Value = if let Some(endpoint) = c.endpoint()
        && let Some(ReadReply::Manifest { job }) = endpoint
            .read(h, ReadQuery::Manifest { id: id.into() })
            .await
    {
        job
    } else {
        let script = crate::stage::artifacts()
            + &include_str!("../worker/manifest.sh").replace("@@q_jid@@", &quote(id));
        serde_json::from_str(&checked(c.remote(h, &script, 20).await?)?)?
    };
    ensure!(
        manifest["artifact_error"] != true,
        "Worker failed to hash artifacts. The files are still on {} in ~/.local/state/fleet/out/{id}",
        h.name
    );
    ensure!(manifest["id"] == id, "Unexpected manifest ID");
    let items: Vec<Artifact> =
        serde_json::from_value(manifest.get("artifacts").cloned().unwrap_or(json!([])))?;
    let total = validate(&items, limit)?;
    let names: Vec<_> = items.iter().map(|f| f.path.clone()).collect();
    let mut filename = "result.json".to_string();
    while names
        .iter()
        .any(|name| name.split('/').next() == Some(&filename))
    {
        filename = format!("fleet-{filename}");
    }
    let root = expand(dest)?;
    ensure!(!root.is_symlink(), "Refusing a linked output directory");
    fs::create_dir_all(&root)?;
    let parent = root.canonicalize()?.join(&h.name);
    let target = parent.join(id);
    ensure!(
        !parent.is_symlink() && !target.is_symlink(),
        "Refusing linked destination"
    );
    fs::create_dir_all(&parent)?;
    let receipt = target.join(&filename);
    let reused = target.try_exists()? && !overwrite;
    if reused {
        ensure!(
            !receipt.is_symlink() && receipt.is_file() && verify(&target, &items).is_ok(),
            "Destination differs. Use --overwrite to replace this job's directory"
        );
    } else {
        let mut staging = Staging::open(&parent, id, &items)?;
        let dir = staging.path.clone();
        if !items.is_empty() {
            let mut cmd = rsync(c, h, Direction::Pull).await?;
            // A temporary file would be lost when rsync is killed. The rsync of macOS also
            // replaces a long partial file by a shorter one after a second drop.
            cmd.args([
                "--inplace",
                "--files-from=-",
                "--from0",
                "--no-links",
                "--no-devices",
                "--no-specials",
            ])
            .arg(format!("{}:.local/state/fleet/out/{id}/", h.ssh))
            .arg(format!("{}/", dir.display()));
            staging.lend(&mut cmd);
            // Something can stop this pull at any time from here.
            staging.discard = false;
            let sent = capture(cmd, Some(&nul_list(&names)), 3600).await;
            if let Err(error) = sent.and_then(checked) {
                return Err(error).context(if staging.keep(total) {
                    "rsync pull failed. The next pull to this place continues with the received data"
                } else {
                    "rsync pull failed"
                });
            }
            staging.discard = true;
            verify(&dir, &items)?;
        }
        let receipt = File::create_new(dir.join(&filename))?;
        serde_json::to_writer_pretty(receipt, &manifest)?;
        if target.try_exists()? {
            ensure!(
                overwrite && target.is_dir() && !target.is_symlink(),
                "Destination exists"
            );
            let backup = tempfile::tempdir_in(&parent)?;
            let previous = backup.path().join("previous");
            fs::rename(&target, &previous)?;
            if let Err(e) = fs::rename(&dir, &target) {
                if fs::rename(&previous, &target).is_err() {
                    let saved = backup.keep();
                    bail!(
                        "Publish failed: {e}. Original preserved in {}",
                        saved.display()
                    )
                }
                return Err(e.into());
            }
        } else {
            fs::rename(&dir, &target)?;
        }
        // Another pull may already use the name again.
        staging.discard = false;
    }
    crate::statistics::observe_result(
        c,
        h,
        &manifest,
        (!reused).then(|| (started.elapsed(), total)),
    );
    let mut result = json!({"ok":true,"host":h.name,"job_id":id,"dest":target,"files":items.len(),
        "bytes":total,"reused":reused,"manifest":receipt});
    // A reused directory may contain extra files. Only point the UI at a verified preview.
    if manifest["capture_changes"] == true
        && items
            .iter()
            .any(|f| f.path == "changes/preview.diff" && f.size <= 256 * 1024)
        && items.iter().any(|f| f.path == "changes/manifest.json")
    {
        result["changes_preview"] = json!(target.join("changes/preview.diff"));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(path: &str) -> Artifact {
        Artifact {
            path: path.into(),
            size: 3,
            sha256: hex(Sha256::digest(b"abc")),
        }
    }
    fn left(dir: &Path) -> Vec<String> {
        let list = fs::read_dir(dir).unwrap();
        let mut names: Vec<_> = list
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
    #[test]
    fn staging_continues_only_with_data_of_the_same_manifest() {
        let tmp = tempfile::tempdir().unwrap();
        let (parent, outside) = (tmp.path().join("w1"), tmp.path().join("outside"));
        fs::create_dir(&parent).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("mine"), "ab").unwrap();
        let items = ["part", "full", "bad", "long", "hard", "soft", "d/x"].map(sample);
        let mut first = Staging::open(&parent, "job", &items).unwrap();
        let dir = first.path.clone();
        for (name, data) in [
            ("part", "ab"),
            ("full", "abc"),
            ("bad", "xyz"),
            ("long", "abcd"),
            (".part.Xy12", "ab"),
        ] {
            fs::write(dir.join(name), data).unwrap();
        }
        fs::hard_link(outside.join("mine"), dir.join("hard")).unwrap();
        std::os::unix::fs::symlink(outside.join("mine"), dir.join("soft")).unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("d")).unwrap();
        fs::create_dir_all(dir.join("other/empty")).unwrap();
        assert!(first.keep(1));
        drop(first);

        let second = Staging::open(&parent, "job", &items).unwrap();
        assert_eq!(second.path, dir);
        assert_eq!(left(&dir), ["full", "part"]);
        assert_eq!(left(&outside), ["mine"]);
        // Another manifest or job never sees these files.
        for (id, items) in [("job", &items[..2]), ("job2", &items[..])] {
            let other = Staging::open(&parent, id, items).unwrap();
            assert!(other.path != dir && left(&other.path).is_empty());
        }
        drop(second);
        assert!(left(&parent).is_empty());
    }
    #[test]
    fn interrupted_pulls_cannot_fill_the_disk_or_disturb_a_running_one() {
        let tmp = tempfile::tempdir().unwrap();
        let open = |id| {
            let staging = Staging::open(tmp.path(), id, &[sample("a")]).unwrap();
            fs::write(staging.path.join("a"), "ab").unwrap();
            staging
        };
        let running = open("running");
        // The second pull of a job works alone.
        let twin = open("running");
        assert_ne!(running.path, twin.path);
        drop(twin);
        for id in ["one", "two"] {
            assert!(open(id).keep(1));
        }
        let kept = left(tmp.path());
        assert_eq!(kept.len(), 2, "{kept:?}");
        assert!(kept[1].contains("-two-"), "{kept:?}");
        // There is no room for the files, or nothing has arrived.
        assert!(!open("huge").keep(u64::MAX));
        let mut empty = Staging::open(tmp.path(), "empty", &[]).unwrap();
        assert!(!empty.keep(0));
        drop(empty);
        assert_eq!(left(tmp.path()), kept);
        let day = SystemTime::now() - PARTIAL_AGE;
        let old = File::open(tmp.path().join(&kept[1])).unwrap();
        old.set_modified(day).unwrap();
        drop(open("later"));
        assert_eq!(left(tmp.path()), kept[..1]);
        assert!(running.path.join("a").exists());
    }
    #[test]
    fn rejects_traversal_duplicates_wrong_hash_and_linked_parents() {
        for name in [
            "",
            "../a",
            "/a",
            "a/../b",
            "./x",
            "a\\b",
            "a//b",
            "~user/dir",
        ] {
            assert!(validate(&[sample(name)], 1).is_err());
        }
        assert!(validate(&[sample("a"), sample("a")], 1).is_err());
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a"), "xyz").unwrap();
        assert!(verify(dir.path(), &[sample("a")]).is_err());
        fs::write(dir.path().join("a"), "abc").unwrap();
        verify(dir.path(), &[sample("a")]).unwrap();
        std::os::unix::fs::symlink(dir.path(), dir.path().join("linked")).unwrap();
        assert!(verify(dir.path(), &[sample("linked/a")]).is_err());
    }
}
