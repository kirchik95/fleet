//! Download only manifest entries. Publish a directory only after verifying every file.
use super::{Direction, hex, nul_list, rsync};
use crate::{client::*, project::expand};
use anyhow::{Context, Result, bail, ensure};
use fleet_core::HostConfig;
use fleet_core::monitor::daemon::protocol::{ReadQuery, ReadReply, SmallFile};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::{self, File, Permissions};
use std::io::{BufWriter, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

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

/// Write the files that came with the manifest into an empty directory. They have no subdirectories.
fn unpack(dir: &Path, items: &[Artifact], files: &[SmallFile]) -> Result<()> {
    ensure!(files.len() == items.len(), "Incomplete reply with files");
    for (item, file) in items.iter().zip(files) {
        let bytes: Result<Vec<u8>, _> = file.contents.chars().map(u8::try_from).collect();
        let mut out = File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(dir.join(&item.path))?;
        out.write_all(&bytes?)?;
        out.set_modified(file.modified)?;
        out.set_permissions(Permissions::from_mode(file.mode & 0o777))?;
    }
    Ok(())
}

/// rsync reads through a link in place of the result or of a directory in it. Before rsync
/// starts, the worker prints every link below `out` on its own line.
fn refuse_links(out: &str, names: &[String], links: &str) -> Result<()> {
    let links: HashSet<_> = links.split('\n').collect();
    for name in names {
        let file = format!("{out}/{name}");
        for (end, _) in file[out.len()..].match_indices('/') {
            let dir = &file[..out.len() + end];
            // A name with a line break takes several lines. The last one is enough to refuse it.
            let line = dir.rsplit('\n').next().unwrap_or(dir);
            ensure!(
                !links.contains(line),
                "Refusing a link in place of a directory on the worker: {dir}"
            );
        }
    }
    Ok(())
}

/// `serde_json` writes every token on its own, so an unbuffered file costs one system call each.
fn write_receipt(out: impl Write, manifest: &Value) -> Result<()> {
    let mut out = BufWriter::new(out);
    serde_json::to_writer_pretty(&mut out, manifest)?;
    // A drop of the buffer would hide the error of the last write.
    out.flush().context("Cannot save the job receipt")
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
    let reply = match c.endpoint() {
        // A repeated pull only compares the existing files with the manifest.
        Some(endpoint) if !overwrite && expand(dest)?.join(&h.name).join(id).exists() => {
            let query = ReadQuery::Manifest { id: id.into() };
            endpoint.read(h, query).await
        }
        Some(endpoint) => endpoint.files(h, id).await,
        None => None,
    };
    let (manifest, small): (Value, _) = match reply {
        Some(ReadReply::Manifest { job }) => (job, None),
        Some(ReadReply::Files { job, files }) => (job, Some(files)),
        _ => {
            let script = crate::stage::artifacts()
                + &include_str!("../worker/manifest.sh").replace("@@q_jid@@", &quote(id));
            let manifest = checked(c.remote(h, &script, 20).await?)?;
            (serde_json::from_str(&manifest)?, None)
        }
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
        // Nobody else can enter the outer directory before the files have their permissions.
        // The inner one gets the usual permissions of a new directory.
        let staging = tempfile::Builder::new()
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in(&parent)?;
        let dir = &staging.path().join("files");
        fs::create_dir(dir)?;
        // For root, rsync also copies the owner of the files.
        let root = dir.metadata()?.uid() == 0;
        if let Some(files) = small.filter(|_| !root) {
            unpack(dir, &items, &files)?;
            verify(dir, &items)?;
        } else if !items.is_empty() {
            let out = format!(".local/state/fleet/out/{id}");
            let mut cmd = rsync(c, h, Direction::Pull).await?;
            cmd.args([
                "--files-from=-",
                "--from0",
                "--no-links",
                "--no-devices",
                "--no-specials",
            ])
            // No quotes: openrsync splits this option into words, and GNU rsync does not.
            .arg(format!("--rsync-path=find {out} -type l >&2; rsync"))
            .arg(format!("{}:{out}/", h.ssh))
            .arg(format!("{}/", dir.display()));
            let output = capture(cmd, Some(&nul_list(&names)), 3600).await?;
            refuse_links(&out, &names, &String::from_utf8_lossy(&output.stderr))?;
            checked(output).context("rsync pull failed")?;
            verify(dir, &items)?;
        }
        write_receipt(File::create_new(dir.join(&filename))?, &manifest)?;
        if target.try_exists()? {
            ensure!(
                overwrite && target.is_dir() && !target.is_symlink(),
                "Destination exists"
            );
            let backup = tempfile::tempdir_in(&parent)?;
            let previous = backup.path().join("previous");
            fs::rename(&target, &previous)?;
            if let Err(e) = fs::rename(dir, &target) {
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
            fs::rename(dir, &target)?;
        }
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
    struct Counter(Vec<u8>, usize);
    impl Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.1 += 1;
            self.0.write(bytes)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    #[test]
    fn receipt_needs_few_writes_and_reports_a_full_disk() {
        let files = vec![json!({"path":"dir/a","size":3,"sha256":"0".repeat(64)}); 1000];
        let manifest = json!({"id":"job","artifacts":files});
        let expected = serde_json::to_vec_pretty(&manifest).unwrap();
        let mut file = Counter(vec![], 0);
        write_receipt(&mut file, &manifest).unwrap();
        assert_eq!(file.0, expected);
        assert!(file.1 <= expected.len() / 4096, "{} writes", file.1);
        // Only the last flush can find that one byte is missing.
        let mut disk = vec![0; expected.len() - 1];
        assert!(write_receipt(&mut disk[..], &manifest).is_err());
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
