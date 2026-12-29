//! Explicitly saved desktop queue options. This format has no command field.
//! A draft never enters the scheduler until the user submits a new command.
use super::templates::{MAX_BYTES, private_text, read_private};
use crate::RunTaskRequest;
use crate::hosts_config::{edit_lock, replace_file};
use crate::monitor::{timestamp, valid_groups, valid_locks};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueueDraft {
    pub id: String,
    pub expires_at: u64,
    pub host: String,
    pub label: String,
    pub priority: String,
    pub groups: Vec<String>,
    pub cwd: String,
    pub sync_local_dir: Option<String>,
    pub locks: Vec<String>,
    pub exclusive: bool,
    pub bg: bool,
    pub capture_changes: bool,
    pub prefer_measured: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub forecast_choice: bool,
}

impl QueueDraft {
    /// Reserve an opaque ID for the app's child CLI. No files are created here.
    pub fn pending(req: &RunTaskRequest) -> Result<Self> {
        let mut bytes = [0; 8];
        std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
        Ok(Self {
            id: format!("q-{:016x}", u64::from_be_bytes(bytes)),
            expires_at: 0, // filled from the live ticket under the CLI queue lock
            host: req.host.clone(),
            label: req.label.clone(),
            priority: req.queue_priority.clone().unwrap_or_default(),
            groups: req.groups.clone(),
            cwd: req.cwd.clone(),
            sync_local_dir: req.sync_local_dir.clone(),
            locks: req.locks.clone(),
            exclusive: req.exclusive,
            bg: req.bg,
            capture_changes: req.capture_changes,
            prefer_measured: req.prefer_measured,
            forecast_choice: req.uses_forecast_choice(),
        })
    }

    pub fn remaining(&self) -> u64 {
        self.expires_at.saturating_sub(timestamp() as u64)
    }

    fn valid(&self) -> bool {
        self.id
            .strip_prefix("q-")
            .is_some_and(|s| s.len() == 16 && s.bytes().all(|c| c.is_ascii_hexdigit()))
            && self.expires_at > 0
            && self.expires_at <= i64::MAX as u64
            && matches!(self.priority.as_str(), "low" | "normal" | "high")
            && !self.host.trim().is_empty()
            && (!self.forecast_choice || self.host.trim() != "auto")
            && valid_groups(&self.groups)
            && valid_locks(&self.locks)
            && (!self.exclusive || self.locks.is_empty())
            && (!self.capture_changes || self.sync_local_dir.is_some())
            && self
                .sync_local_dir
                .as_ref()
                .is_none_or(|dir| !dir.trim().is_empty() && self.cwd.trim().is_empty())
            && [&self.host, &self.label, &self.cwd]
                .into_iter()
                .chain(self.sync_local_dir.iter())
                .all(|v| v.len() <= 8192 && !v.chars().any(char::is_control) && !private_text(v))
    }
}

pub fn load(catalog: &Path) -> Result<Vec<QueueDraft>> {
    let drafts = read_private::<QueueDraft>(&catalog.with_extension("queue-drafts.json"))?;
    let mut ids = std::collections::HashSet::new();
    for draft in &drafts {
        ensure!(
            draft.valid() && ids.insert(&draft.id),
            "Invalid queue drafts"
        );
    }
    Ok(drafts)
}

/// Keep the lock across preflight, withdrawal of all waiting tickets, and one atomic write.
/// Competing clients cannot edit the same drafts between validation and commit.
pub struct PreparedDrafts {
    _lock: std::fs::File,
    path: PathBuf,
    items: Vec<QueueDraft>,
}

impl PreparedDrafts {
    fn open(catalog: &Path) -> Result<Self> {
        let path = catalog.with_extension("queue-drafts.json");
        ensure!(
            !path.parent().is_some_and(Path::is_symlink),
            "Linked directory"
        );
        let lock = edit_lock(&path)?;
        let items = load(catalog)?;
        Ok(Self {
            _lock: lock,
            path,
            items,
        })
    }

    pub fn append(catalog: &Path, pending: &[QueueDraft]) -> Result<Self> {
        let mut batch = Self::open(catalog)?;
        batch.items.retain(|d| d.remaining() > 0);
        let mut ids = std::collections::HashSet::new();
        for draft in batch.items.iter().chain(pending) {
            ensure!(
                draft.valid() && draft.remaining() > 0,
                "Invalid or expired queue draft"
            );
            ensure!(ids.insert(&draft.id), "Duplicate queue draft");
        }
        batch.items.extend_from_slice(pending);
        batch.check_size()?;
        Ok(batch)
    }

    fn check_size(&self) -> Result<()> {
        ensure!(
            serde_json::to_vec_pretty(&self.items)?.len() < MAX_BYTES as usize,
            "Queue drafts too large"
        );
        Ok(())
    }

    pub fn commit(self) -> Result<()> {
        replace_file(&self.path, &self.items)
    }
}

pub fn insert(catalog: &Path, draft: QueueDraft) -> Result<()> {
    PreparedDrafts::append(catalog, &[draft])?.commit()
}

pub fn remove(catalog: &Path, draft: &QueueDraft) -> Result<()> {
    let mut batch = PreparedDrafts::open(catalog)?;
    let index = batch
        .items
        .iter()
        .position(|d| d == draft)
        .ok_or_else(|| anyhow::anyhow!("Queue draft changed or was already removed"))?;
    batch.items.remove(index);
    batch.items.retain(|d| d.remaining() > 0);
    batch.check_size()?;
    batch.commit()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    };

    fn request() -> RunTaskRequest {
        RunTaskRequest {
            host: "auto".into(),
            groups: vec!["local".into(), "spare".into()],
            label: "build".into(),
            cwd: String::new(),
            cmd: "SECRET=must-not-persist cargo test".into(),
            bg: false,
            exclusive: false,
            locks: vec!["test-db".into()],
            sync_local_dir: Some("/project".into()),
            capture_changes: true,
            queue_priority: Some("high".into()),
            prefer_measured: true,
            forecast_choice: false,
        }
    }

    #[test]
    fn options_survive_but_commands_and_old_requests_cannot_be_replayed() {
        let tmp = tempfile::tempdir().unwrap();
        let catalog = tmp.path().join("hosts.json");
        let path = catalog.with_extension("queue-drafts.json");
        let mut draft = QueueDraft::pending(&request()).unwrap();
        assert!(insert(&catalog, draft.clone()).is_err());
        assert!(!path.exists());
        draft.expires_at = timestamp() as u64 + 240;
        insert(&catalog, draft.clone()).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("forecast_choice"));
        assert!(
            !text.contains("must-not-persist")
                && !text.contains("cmd")
                && !text.contains("command")
        );
        let saved = load(&catalog).unwrap();
        assert!(saved == [draft.clone()]);
        assert!(saved[0].prefer_measured && saved[0].capture_changes);
        assert!(!saved[0].forecast_choice);
        assert!(insert(&catalog, draft.clone()).is_err());
        let mut stale = draft.clone();
        stale.label.push('!');
        assert!(remove(&catalog, &stale).is_err());
        remove(&catalog, &draft).unwrap();
        assert!(remove(&catalog, &draft).is_err());
        assert!(load(&catalog).unwrap().is_empty());
        assert!(!tmp.path().join("settings.json").exists());
    }

    #[test]
    fn draft_restores_the_forecast_choice_only_for_a_named_worker() {
        let mut req = request();
        req.prefer_measured = false;
        req.forecast_choice = true;
        assert!(!QueueDraft::pending(&req).unwrap().forecast_choice);
        req.host = "studio".into();
        let mut draft = QueueDraft::pending(&req).unwrap();
        draft.expires_at = timestamp() as u64 + 240;
        let tmp = tempfile::tempdir().unwrap();
        let catalog = tmp.path().join("hosts.json");
        insert(&catalog, draft.clone()).unwrap();
        let saved = load(&catalog).unwrap();
        assert!(saved[0].forecast_choice);
        assert!(saved == [draft]);
    }

    #[test]
    fn sensitive_or_unsafe_files_are_never_used() {
        let tmp = tempfile::tempdir().unwrap();
        let catalog = tmp.path().join("hosts.json");
        let path = catalog.with_extension("queue-drafts.json");
        let mut draft = QueueDraft::pending(&request()).unwrap();
        draft.expires_at = timestamp() as u64 + 300;
        let mut sensitive = draft.clone();
        sensitive.label = "run --token value".into();
        assert!(insert(&catalog, sensitive).is_err());
        assert!(!path.exists());
        let target = tmp.path().join("other.json");
        fs::write(&target, "[]").unwrap();
        symlink(&target, &path).unwrap();
        assert!(insert(&catalog, draft.clone()).is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), "[]");
        fs::remove_file(&path).unwrap();
        let mut injected = serde_json::to_value([draft.clone()]).unwrap();
        injected[0]["cmd"] = serde_json::json!("echo private");
        for (text, mode) in [
            ("[]".to_string(), 0o644),
            (injected.to_string(), 0o600),
            ("{".to_string(), 0o600),
        ] {
            fs::write(&path, &text).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            assert!(load(&catalog).is_err());
            assert!(insert(&catalog, draft.clone()).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
    }
}
