//! Explicitly saved desktop queue options. This format has no command field.
//! A draft never enters the scheduler until the user submits a new command.
use super::templates::{MAX_BYTES, private_text, read_private_bytes};
use crate::RunTaskRequest;
use crate::cli::valid_preview_name;
use crate::hosts_config::{edit_lock, replace_file};
use crate::monitor::{timestamp, valid_groups, valid_locks};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};

// Fleet 0.33 rejects extra fields both on disk and in FLEET_APP_QUEUE_RESTORE.
// Use a reserved host in both places so the old app requires a fresh selection.
// The actual launch target and --forecast-choice travel in separate arguments.
const FORECAST_HOST: &str = "--forecast-choice=";
const MAX_FIELD_BYTES: usize = 8192;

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

// The strict QueueDraft decoder rejects duplicate and unknown fields. Check
// the same snapshot for an explicit false, also unreadable by the old client.
#[derive(Deserialize)]
struct Experimental {
    forecast_choice: Option<bool>,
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

    fn decode_stored(&mut self, field: Experimental) -> Result<()> {
        if let Some(host) = self.host.strip_prefix(FORECAST_HOST) {
            ensure!(field.forecast_choice.is_none(), "Ambiguous queue draft");
            self.host = host.to_owned();
            self.forecast_choice = true;
        }
        ensure!(self.valid(), "Invalid queue draft");
        Ok(())
    }

    fn encode_stored(&mut self) {
        if self.forecast_choice {
            self.host.insert_str(0, FORECAST_HOST);
            self.forecast_choice = false;
        }
    }

    /// The original saved options identify the draft even after a new host choice.
    pub fn from_restore(text: &str) -> Result<Self> {
        let mut draft: Self = serde_json::from_str(text)?;
        draft.decode_stored(serde_json::from_str(text)?)?;
        Ok(draft)
    }

    pub(crate) fn restore_payload(&self) -> Result<String> {
        ensure!(self.valid(), "Invalid queue draft");
        let mut stored = self.clone();
        stored.encode_stored();
        Ok(serde_json::to_string(&stored)?)
    }

    fn valid(&self) -> bool {
        self.id
            .strip_prefix("q-")
            .is_some_and(|s| s.len() == 16 && s.bytes().all(|c| c.is_ascii_hexdigit()))
            && self.expires_at > 0
            && self.expires_at <= i64::MAX as u64
            && matches!(self.priority.as_str(), "low" | "normal" | "high")
            && !self.host.trim().is_empty()
            && !self.host.trim_start().starts_with('-')
            && (!self.forecast_choice
                || (valid_preview_name(&self.host)
                    && !self.host.eq_ignore_ascii_case("auto")
                    && self.host.len() <= MAX_FIELD_BYTES - FORECAST_HOST.len()))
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
                .all(|v| {
                    v.len() <= MAX_FIELD_BYTES
                        && !v.chars().any(char::is_control)
                        && !private_text(v)
                })
    }
}

fn read(path: &Path) -> Result<(Vec<QueueDraft>, bool)> {
    let Some(bytes) = read_private_bytes(path)? else {
        return Ok((Vec::new(), false));
    };
    let mut drafts: Vec<QueueDraft> = serde_json::from_slice(&bytes)?;
    let fields: Vec<Experimental> = serde_json::from_slice(&bytes)?;
    let mut migrate = false;
    let mut ids = std::collections::HashSet::new();
    for (draft, field) in drafts.iter_mut().zip(fields) {
        migrate |= field.forecast_choice.is_some();
        draft.decode_stored(field)?;
        ensure!(ids.insert(&draft.id), "Invalid queue drafts");
    }
    Ok((drafts, migrate))
}

fn prepare_file(items: &mut [QueueDraft]) -> Result<()> {
    for item in items.iter_mut() {
        item.encode_stored();
    }
    ensure!(
        serde_json::to_vec_pretty(items)?.len() < MAX_BYTES as usize,
        "Queue drafts too large"
    );
    Ok(())
}

pub fn load(catalog: &Path) -> Result<Vec<QueueDraft>> {
    let path = catalog.with_extension("queue-drafts.json");
    let (items, migrate) = read(&path)?;
    if !migrate {
        return Ok(items);
    }
    // Re-read under the same lock as append/remove. Never resurrect a draft
    // that another client consumed between reading and acquiring the lock.
    let _lock = edit_lock(&path)?;
    let (items, migrate) = read(&path)?;
    if migrate {
        let mut stored = items.clone();
        prepare_file(&mut stored)?;
        replace_file(&path, &stored)?;
    }
    Ok(items)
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
        let (items, _) = read(&path)?;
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
        prepare_file(&mut batch.items)?;
        Ok(batch)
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
    prepare_file(&mut batch.items)?;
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

    // Frozen v0.33.0 schema. This client rejects an unknown field in *any* row.
    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Draft033 {
        id: String,
        expires_at: u64,
        host: String,
        label: String,
        priority: String,
        groups: Vec<String>,
        cwd: String,
        sync_local_dir: Option<String>,
        locks: Vec<String>,
        exclusive: bool,
        bg: bool,
        capture_changes: bool,
        prefer_measured: bool,
    }

    fn pair() -> [QueueDraft; 2] {
        let mut req = request();
        let mut ordinary = QueueDraft::pending(&req).unwrap();
        ordinary.expires_at = timestamp() as u64 + 240;
        req.prefer_measured = false;
        req.forecast_choice = true;
        assert!(!QueueDraft::pending(&req).unwrap().forecast_choice);
        req.host = "studio".into();
        let mut draft = QueueDraft::pending(&req).unwrap();
        draft.expires_at = ordinary.expires_at;
        [ordinary, draft]
    }

    #[tokio::test]
    async fn restore_for_033_preserves_the_original_draft_and_never_retries_without_the_flag() {
        use crate::{FleetClient, monitor::Monitor};
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let catalog = root.join("hosts.json");
        let cli = root.join("fleet-033");
        fs::write(
            &cli,
            r#"#!/bin/sh
case "$1" in
  queue) echo '{"ok":true,"drafts":1,"queue":[]}' ;;
  run)
    printf '%s\n' "$FLEET_APP_QUEUE_RESTORE" >> "$HOME/restore"
    for arg in "$@"; do
      if [ "$arg" = --forecast-choice ]; then
        echo 'unknown option --forecast-choice' >&2
        exit 2
      fi
    done
    [ "$2" = --host ] && [ "$3" = auto ] || exit 3
    echo '{"ok":true,"host":"studio","job_id":"test"}' ;;
  *) exit 4 ;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
        let client = FleetClient::configured(
            Monitor::read_only(catalog.clone(), root.join("ssh"), None),
            cli,
            String::new(),
            [
                ("HOME", root.to_owned()),
                ("FLEET_CONFIG", catalog.clone()),
                ("FLEET_SSH", root.join("ssh")),
                ("FLEET_RSYNC", root.join("rsync")),
                ("FLEET_STATE_DIR", root.join("state")),
            ]
            .into_iter()
            .map(|(key, value)| (key.into(), value.display().to_string()))
            .collect(),
        );
        let mut req = request();
        req.host = "studio".into();
        req.prefer_measured = false;
        req.forecast_choice = true;
        let mut draft = QueueDraft::pending(&req).unwrap();
        draft.expires_at = timestamp() as u64 + 240;
        insert(&catalog, draft.clone()).unwrap();
        let restored = client
            .queued_launch("q-0000000000000001", Some(&draft))
            .unwrap();
        let error = restored.run_task(&req).await.unwrap_err();
        assert!(
            error
                .to_string()
                .contains("unknown option --forecast-choice")
        );
        assert!(load(&catalog).unwrap() == [draft.clone()]);

        req.host = "auto".into();
        req.forecast_choice = false;
        let restored = client
            .queued_launch("q-0000000000000002", Some(&draft))
            .unwrap();
        assert!(restored.run_task(&req).await.unwrap().ok);
        let old: Vec<Draft033> =
            super::super::templates::read_private(&catalog.with_extension("queue-drafts.json"))
                .unwrap();
        let payloads = fs::read_to_string(root.join("restore")).unwrap();
        assert_eq!(payloads.lines().count(), 2);
        for text in payloads.lines() {
            let restore: Draft033 = serde_json::from_str(text).unwrap();
            assert_eq!(
                serde_json::to_value(restore).unwrap(),
                serde_json::to_value(&old[0]).unwrap()
            );
            assert!(QueueDraft::from_restore(text).unwrap() == draft);
        }
        let experimental = serde_json::to_string(&draft).unwrap();
        assert!(QueueDraft::from_restore(&experimental).unwrap() == draft);
    }

    #[test]
    fn mixed_batch_keeps_ordinary_drafts_readable_and_forecast_workers_unavailable_on_033() {
        let tmp = tempfile::tempdir().unwrap();
        let catalog = tmp.path().join("hosts.json");
        let path = catalog.with_extension("queue-drafts.json");
        let drafts = pair();
        PreparedDrafts::append(&catalog, &drafts)
            .unwrap()
            .commit()
            .unwrap();
        let mut old: Vec<Draft033> = super::super::templates::read_private(&path).unwrap();
        assert_eq!(old.len(), 2);
        assert_eq!(
            serde_json::to_value(&old[0]).unwrap(),
            serde_json::to_value(&drafts[0]).unwrap()
        );
        // 0.33 accepts this string in a draft but cannot select it as a worker.
        let host = &old[1].host;
        assert_eq!(host, "--forecast-choice=studio");
        assert!(!host.trim().is_empty() && host.len() <= 8192);
        assert!(!host.chars().any(char::is_control) && !private_text(host));
        assert!(crate::hosts_config::validate_host_name(host).is_err());
        assert!(load(&catalog).unwrap() == drafts);

        // The old client consumes the ordinary row and rewrites the other.
        old.remove(0);
        replace_file(&path, &old).unwrap();
        let [_, forecast] = drafts;
        assert!(load(&catalog).unwrap() == [forecast.clone()]);
        let mut unchecked = forecast.clone();
        unchecked.forecast_choice = false;
        assert!(remove(&catalog, &unchecked).is_err());
        remove(&catalog, &forecast).unwrap();
        assert!(load(&catalog).unwrap().is_empty());
        assert!(remove(&catalog, &forecast).is_err());
    }

    #[test]
    fn manual_catalog_names_round_trip_within_the_033_byte_limit() {
        let mut longest = String::from("Сборка 2 ");
        longest.push_str(&"x".repeat(8192 - FORECAST_HOST.len() - longest.len()));
        for name in ["mac studio", "Сборка 2", &longest] {
            let tmp = tempfile::tempdir().unwrap();
            let catalog = tmp.path().join("hosts.json");
            let path = catalog.with_extension("queue-drafts.json");
            let mut drafts = pair();
            drafts[1].host = name.into();
            PreparedDrafts::append(&catalog, &drafts)
                .unwrap()
                .commit()
                .unwrap();
            let old: Vec<Draft033> = super::super::templates::read_private(&path).unwrap();
            assert_eq!(old[1].host, format!("{FORECAST_HOST}{name}"));
            assert!(old[1].host.len() <= 8192);
            assert!(load(&catalog).unwrap() == drafts);
        }
        let tmp = tempfile::tempdir().unwrap();
        let catalog = tmp.path().join("hosts.json");
        let path = catalog.with_extension("queue-drafts.json");
        let mut drafts = pair();
        drafts[1].host = format!("{longest}x");
        assert!(PreparedDrafts::append(&catalog, &drafts).is_err());
        assert!(!path.exists());
        drafts[1].host = format!("{FORECAST_HOST}{longest}x");
        drafts[1].forecast_choice = false;
        replace_file(&path, &drafts).unwrap();
        assert!(load(&catalog).is_err());
    }

    #[test]
    fn experimental_drafts_migrate_once_and_a_failed_write_leaves_every_row_intact() {
        let tmp = tempfile::tempdir().unwrap();
        let catalog = tmp.path().join("hosts.json");
        let path = catalog.with_extension("queue-drafts.json");
        let drafts = pair();
        let mut experimental = serde_json::to_value(&drafts).unwrap();
        experimental[0]["forecast_choice"] = false.into();
        assert_eq!(experimental[1]["forecast_choice"], true);
        replace_file(&path, &experimental).unwrap();
        let before = fs::read(&path).unwrap();
        assert!(serde_json::from_slice::<Vec<Draft033>>(&before).is_err());
        let collision = tmp.path().join(format!(
            ".hosts.queue-drafts.json.tmp.{}",
            std::process::id()
        ));
        fs::write(&collision, "occupied").unwrap();
        assert!(load(&catalog).is_err());
        assert!(remove(&catalog, &drafts[1]).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        fs::remove_file(&collision).unwrap();
        assert!(load(&catalog).unwrap() == drafts);
        let compatible = fs::read(&path).unwrap();
        assert_eq!(
            serde_json::from_slice::<Vec<Draft033>>(&compatible)
                .unwrap()
                .len(),
            2
        );
        fs::write(&collision, "occupied").unwrap();
        assert!(load(&catalog).unwrap() == drafts);
        assert!(
            PreparedDrafts::append(&catalog, &pair())
                .unwrap()
                .commit()
                .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), compatible);
        fs::remove_file(&collision).unwrap();
        remove(&catalog, &drafts[1]).unwrap();
        assert!(load(&catalog).unwrap() == drafts[..1]);
    }

    #[test]
    fn malformed_or_ambiguous_forecast_hosts_are_never_restored_or_rewritten() {
        let tmp = tempfile::tempdir().unwrap();
        let catalog = tmp.path().join("hosts.json");
        let path = catalog.with_extension("queue-drafts.json");
        let mut rows = serde_json::to_value(pair()).unwrap();
        rows[1].as_object_mut().unwrap().remove("forecast_choice");
        for invalid in [
            "",
            "  ",
            "auto",
            "AUTO",
            "-flag",
            "a/b",
            "a\\b",
            "one\ntwo",
            "one\u{2028}two",
            " studio",
            "studio ",
            "--forecast-choice=studio",
        ] {
            rows[1]["host"] = format!("{FORECAST_HOST}{invalid}").into();
            assert!(QueueDraft::from_restore(&rows[1].to_string()).is_err());
            replace_file(&path, &rows).unwrap();
            let before = fs::read(&path).unwrap();
            assert!(load(&catalog).is_err());
            assert!(insert(&catalog, pair()[0].clone()).is_err());
            assert_eq!(fs::read(&path).unwrap(), before);
        }
        rows[1]["host"] = "--forecast-choice=studio".into();
        for conflicting in [false, true] {
            rows[1]["forecast_choice"] = conflicting.into();
            assert!(QueueDraft::from_restore(&rows[1].to_string()).is_err());
            replace_file(&path, &rows).unwrap();
            assert!(load(&catalog).is_err());
        }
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
