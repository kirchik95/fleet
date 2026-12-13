//! The installed CLI owns the shared guide. A refresh never rewrites local rules.
use crate::client::{Client, Writer, value};
use anyhow::{Context, Result, ensure};
use clap::{Arg, Command};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

const GUIDE: &[u8] = include_bytes!("../../../skill/SKILL.md");
// Unmodified guides from the releases that predate the ownership record (v0.4–v0.10).
const LEGACY: &[&str] = &[
    "1e7c7203674e0f4c65dad42262530f6486ab91a396cb199ba35972fd84e27829",
    "242ef65b74f4ee95eb29f0d82c4f924f41fe782cd1a0c0aefd76ee4e61e47a28",
    "e38cea356ba9261248d616d0983fdd580bc1fbe7bb9e629da1ee0f1becb42fe2",
    "7d917b982e9286da61912148293e22b29325ade79cab853522648b7aa829f589",
    "811d2bc8b6bcfeeca174e5e4f73186e28c716b67edb1edbf84c036249052399a",
    "156469d1d4d486d8a195365ccd062c7841ecdf4a20e9c34ac2920ab1613ca513",
];

pub fn command() -> Command {
    Command::new("skill")
        .about("Inspect or refresh the shared remote-hosts guide without contacting workers")
        .arg(Arg::new("action")
            .value_parser(["status", "sync", "migrate"])
            .default_value("status")
            .help("sync keeps custom guides. migrate backs up a custom guide and copies it to a new LOCAL.md. \
                   If LOCAL.md already exists, migration of a custom guide stops and preserves both files."))
}

fn digest(bytes: &[u8]) -> String {
    crate::transfer::hex(Sha256::digest(bytes))
}

fn read_regular(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                meta.is_file(),
                "Expected a regular file at {}",
                path.display()
            );
            Ok(Some(fs::read(path)?))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn stage(dir: &Path, data: &[u8]) -> Result<NamedTempFile> {
    let mut tmp = NamedTempFile::new_in(dir)?;
    tmp.write_all(data)?;
    tmp.as_file().sync_all()?;
    Ok(tmp)
}

fn apply(dir: &Path, action: &str, guide: &[u8]) -> Result<Value> {
    let file = dir.join("SKILL.md");
    let local = dir.join("LOCAL.md");
    let marker = dir.join(".fleet-skill.sha256");
    ensure!(
        !dir.is_symlink(),
        "Refusing to manage a linked skill directory"
    );
    let write = action != "status";
    // Serialize Fleet writers without creating a lock file on a read-only status check.
    let _lock = if write {
        fs::create_dir_all(dir)?;
        let lock = fs::File::open(dir)?;
        lock.lock()
            .context("Could not lock the shared skill directory")?;
        Some(lock)
    } else {
        None
    };
    let original = read_regular(&file)?;
    let recorded = read_regular(&marker)?;
    let expected = digest(guide);
    let mut state = match original.as_deref() {
        None => "missing",
        Some(bytes) if bytes == guide => "current",
        Some(bytes) => {
            let hash = digest(bytes);
            if LEGACY.contains(&hash.as_str()) || recorded.as_deref() == Some(hash.as_bytes()) {
                "outdated"
            } else {
                "custom"
            }
        }
    };
    let mut backup = None;
    let mut changed = false;
    if write && (state != "custom" || action == "migrate") {
        if state == "custom" {
            let bytes = original.as_deref().context("Missing skill")?;
            ensure!(
                !local.is_symlink() && !local.try_exists()?,
                "LOCAL.md already exists. Merge your custom instructions before migrating. Both files were kept."
            );
            let mut tmp = tempfile::Builder::new()
                .prefix("SKILL.md.bak.")
                .tempfile_in(dir)?;
            tmp.write_all(bytes)?;
            tmp.as_file().sync_all()?;
            backup = Some(tmp.keep()?.1);
            stage(dir, bytes)?.persist_noclobber(&local)?;
        }
        if state != "current" {
            let next = stage(dir, guide)?;
            ensure!(
                read_regular(&file)? == original,
                "Skill changed during update. Retry."
            );
            if original.is_some() {
                next.persist(&file)?;
            } else {
                next.persist_noclobber(&file)?;
            }
            state = "current";
            changed = true;
        }
        if recorded.as_deref() != Some(expected.as_bytes()) {
            stage(dir, expected.as_bytes())?.persist(&marker)?;
            changed = true;
        }
    }
    Ok(
        json!({"ok":true, "version":env!("CARGO_PKG_VERSION"), "state":state,
        "changed":changed, "path":file, "local":local.is_file(), "backup":backup}),
    )
}

pub fn run(c: &Client<'_>, out: Writer<'_>) -> Result<u8> {
    let home = PathBuf::from(std::env::var_os("HOME").context("Missing HOME")?);
    let dir = home.join(".agents/skills/remote-hosts");
    let result = apply(&dir, value(c.a, "action"), GUIDE)?;
    let state = result["state"].as_str().unwrap_or_default();
    let mut message = format!("remote-hosts: {state} ({})", dir.display());
    if let Some(backup) = result["backup"].as_str() {
        message.push_str(&format!(
            "\nPrevious instructions saved to LOCAL.md and {backup}"
        ));
    } else if state == "custom" {
        message.push_str(if result["local"] == true {
            "\nCustom SKILL.md and LOCAL.md kept. Back up both, merge personal rules into LOCAL.md, \
             move SKILL.md aside, then run fleet skill sync."
        } else {
            "\nCustom SKILL.md kept. Use fleet skill migrate to split personal rules."
        });
    }
    c.emit(out, &result, message)?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn refresh_and_rollback_preserve_local_content() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("remote-hosts");
        assert_eq!(apply(&dir, "status", b"v1").unwrap()["state"], "missing");
        assert!(!dir.exists());
        apply(&dir, "sync", b"v1").unwrap();
        fs::write(dir.join("LOCAL.md"), b"operator rules").unwrap();
        assert_eq!(apply(&dir, "status", b"v2").unwrap()["state"], "outdated");
        assert_eq!(fs::read(dir.join("SKILL.md")).unwrap(), b"v1");
        for guide in [b"v2", b"v1"] {
            assert_eq!(apply(&dir, "sync", guide).unwrap()["changed"], true);
            assert_eq!(fs::read(dir.join("SKILL.md")).unwrap(), guide);
            assert_eq!(fs::read(dir.join("LOCAL.md")).unwrap(), b"operator rules");
            assert_eq!(apply(&dir, "sync", guide).unwrap()["changed"], false);
        }
    }

    #[test]
    fn edits_require_migration_and_keep_a_backup() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        apply(dir, "sync", b"stock").unwrap();
        let custom = "Правила пользователя\n".as_bytes();
        fs::write(dir.join("SKILL.md"), custom).unwrap();
        assert_eq!(apply(dir, "sync", GUIDE).unwrap()["state"], "custom");
        assert_eq!(fs::read(dir.join("SKILL.md")).unwrap(), custom);
        assert!(!dir.join("LOCAL.md").exists());
        let res = apply(dir, "migrate", GUIDE).unwrap();
        assert_eq!(fs::read(res["backup"].as_str().unwrap()).unwrap(), custom);
        assert_eq!(fs::read(dir.join("LOCAL.md")).unwrap(), custom);
        assert_eq!(fs::read(dir.join("SKILL.md")).unwrap(), GUIDE);
        assert_eq!(apply(dir, "migrate", GUIDE).unwrap()["changed"], false);
        fs::write(dir.join("SKILL.md"), b"new edits").unwrap();
        assert!(apply(dir, "migrate", GUIDE).is_err());
        assert_eq!(fs::read(dir.join("LOCAL.md")).unwrap(), custom);
        assert_eq!(fs::read(dir.join("SKILL.md")).unwrap(), b"new edits");
    }

    #[test]
    fn concurrent_refreshes_share_one_guide_and_leave_local_rules_alone() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        fs::write(dir.join("LOCAL.md"), b"keep").unwrap();
        std::thread::scope(|scope| {
            let writers = (0..6)
                .map(|_| scope.spawn(|| apply(dir, "sync", GUIDE).unwrap()))
                .collect::<Vec<_>>();
            let changed = writers
                .into_iter()
                .map(|t| t.join().unwrap())
                .filter(|r| r["changed"] == true)
                .count();
            assert_eq!(changed, 1);
        });
        assert_eq!(fs::read(dir.join("SKILL.md")).unwrap(), GUIDE);
        assert_eq!(fs::read(dir.join("LOCAL.md")).unwrap(), b"keep");
    }

    #[test]
    fn never_replace_links_or_write_through_them() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tmp.path().join("other");
        fs::write(&outside, b"original").unwrap();
        for name in ["SKILL.md", "LOCAL.md", ".fleet-skill.sha256"] {
            let dir = tempfile::tempdir().unwrap();
            if name != "SKILL.md" {
                fs::write(dir.path().join("SKILL.md"), b"custom").unwrap();
            }
            symlink(&outside, dir.path().join(name)).unwrap();
            assert!(apply(dir.path(), "migrate", GUIDE).is_err());
            assert!(dir.path().join(name).is_symlink());
        }
        let link = tmp.path().join("linked-skill");
        symlink(tmp.path(), &link).unwrap();
        assert!(apply(&link, "sync", GUIDE).is_err());
        assert_eq!(fs::read(outside).unwrap(), b"original");
    }
}
