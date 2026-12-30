//! Download only manifest entries. Publish a directory only after verifying every file.
use super::{Direction, hex, nul_list, rsync};
use crate::{client::*, project::expand};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use fleet_core::HostConfig;
use fleet_core::monitor::daemon::protocol::{FileInfo, ReadQuery, ReadReply};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::{self, File, Permissions};
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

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
/// Write the files that came with the manifest into the empty staging directory.
/// They keep their permissions and times, as with rsync.
fn unpack(dir: &Path, items: &[Artifact], files: &[FileInfo], base64: &str) -> Result<()> {
    let data = STANDARD.decode(base64)?;
    ensure!(files.len() == items.len(), "Incomplete reply with files");
    let mut rest = &data[..];
    for (item, info) in items.iter().zip(files) {
        let (contents, next) = usize::try_from(item.size)
            .ok()
            .and_then(|size| rest.split_at_checked(size))
            .context("Incomplete reply with files")?;
        rest = next;
        let path = dir.join(&item.path);
        fs::create_dir_all(path.parent().context("Missing artifact directory")?)?;
        let mut file = File::create_new(path)?;
        file.write_all(contents)?;
        file.set_permissions(Permissions::from_mode(info.mode & 0o777))?;
        let time = UNIX_EPOCH.checked_add(Duration::new(info.mtime, info.nsec.min(999_999_999)));
        file.set_modified(time.context("Invalid file time")?)?;
    }
    ensure!(rest.is_empty(), "Unexpected data after the files");
    Ok(())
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
    // A repeated pull only compares the existing files with the manifest.
    let repeated = !overwrite && expand(dest)?.join(&h.name).join(id).exists();
    let reply = match c.endpoint() {
        Some(endpoint) if repeated => {
            endpoint
                .read(h, ReadQuery::Manifest { id: id.into() })
                .await
        }
        Some(endpoint) => endpoint.files(h, id).await,
        None => None,
    };
    let (manifest, small): (Value, _) = match reply {
        Some(ReadReply::Manifest { job }) => (job, None),
        Some(ReadReply::Files { job, files, base64 }) => (job, Some((files, base64))),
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
        let staging = tempfile::tempdir_in(&parent)?;
        let dir = staging.path();
        if let Some((files, base64)) = small {
            unpack(dir, &items, &files, &base64)?;
            verify(dir, &items)?;
        } else if !items.is_empty() {
            let mut cmd = rsync(c, h, Direction::Pull).await?;
            cmd.args([
                "--files-from=-",
                "--from0",
                "--no-links",
                "--no-devices",
                "--no-specials",
            ])
            .arg(format!("{}:.local/state/fleet/out/{id}/", h.ssh))
            .arg(format!("{}/", dir.display()));
            checked(capture(cmd, Some(&nul_list(&names)), 3600).await?)
                .context("rsync pull failed")?;
            verify(dir, &items)?;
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
