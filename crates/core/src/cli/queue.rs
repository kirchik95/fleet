//! Queue operations use the bundled CLI, which checks ownership and serializes cancellation.
use super::FleetClient;
use crate::settings::drafts::QueueDraft;
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use tokio::io::AsyncWriteExt;

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct QueueEntry {
    pub id: String,
    pub host: String,
    pub label: String,
    pub project: String,
    pub priority: String,
    pub status: String,
    pub queued_at: u64,
    pub timeout_s: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueEnd {
    Cancelled,
    Expired,
}

impl std::fmt::Display for QueueEnd {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Cancelled => "Queue request cancelled",
            Self::Expired => "Queue wait expired",
        })
    }
}

impl std::error::Error for QueueEnd {}

/// Details of the local request. Preserve these independently of the remote
/// job ID, which is only assigned once the CLI submits a launch.
#[derive(Debug)]
pub struct QueueDetails {
    pub id: String,
    pub last_refusal: Option<String>,
    pub(super) end: Option<QueueEnd>,
}

impl std::fmt::Display for QueueDetails {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Queue entry {}", self.id)
    }
}

impl std::error::Error for QueueDetails {}

impl QueueDetails {
    pub(super) fn from_json(bytes: &[u8]) -> Option<Self> {
        let v = serde_json::from_slice::<serde_json::Value>(bytes).ok()?;
        let id = v["queue_id"].as_str()?.trim();
        if id.is_empty() {
            return None;
        }
        let end = match (v["stage"].as_str(), v["status"].as_str()) {
            (Some("queue"), Some("cancelled")) => Some(QueueEnd::Cancelled),
            (Some("queue"), Some("busy")) if v["queue_status"] == "timeout" => {
                Some(QueueEnd::Expired)
            }
            _ => None,
        };
        Some(Self {
            id: id.into(),
            last_refusal: v["last_refusal"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            end,
        })
    }
}

impl FleetClient {
    /// Scope the ID and optional restore to one child process, never to queue polling.
    pub fn queued_launch(&self, id: &str, restore: Option<&QueueDraft>) -> Result<Self> {
        let mut client = self.clone();
        client
            .extra_env
            .push(("FLEET_APP_QUEUE_ID".into(), id.into()));
        if let Some(draft) = restore {
            ensure!(draft.remaining() > 0, "Queue draft expired");
            client.extra_env.push((
                "FLEET_APP_QUEUE_RESTORE".into(),
                serde_json::to_string(draft)?,
            ));
        }
        Ok(client)
    }

    // Older CLIs ignore private environment variables. Refuse to cancel or launch
    // through one that cannot transfer ownership of a desktop draft.
    pub(super) async fn draft_queue(&self) -> Result<Vec<QueueEntry>> {
        ensure!(!self.is_demo(), "The simulator cannot save queue requests");
        let mut client = self.clone();
        client
            .extra_env
            .push(("FLEET_APP_QUEUE_PROBE".into(), "1".into()));
        let list: serde_json::Value = client
            .request_json(&["queue".into(), "--json".into()])
            .await?;
        ensure!(
            list["ok"] == true && list["drafts"] == 1,
            "The bundled CLI does not support queue drafts"
        );
        Ok(serde_json::from_value(list["queue"].clone())?)
    }

    /// Hand off a single batch without exposing paths in process arguments or
    /// relying on the OS environment size limit. An old CLI rejects this non-ticket ID.
    pub async fn save_waiting(&self, pending: &[QueueDraft]) -> Result<()> {
        let live = self.draft_queue().await?;
        let mut waiting = Vec::new();
        for draft in pending {
            let ticket = live
                .iter()
                .find(|row| row.id == draft.id)
                .context("Queue changed during quit")?;
            match ticket.status.as_str() {
                "submitting" => continue,
                "waiting" => waiting.push(draft),
                _ => anyhow::bail!("Unexpected queue state"),
            }
        }
        if waiting.is_empty() {
            return Ok(());
        }
        let payload = serde_json::to_vec(&waiting)?;
        let mut child = self
            .fleet_cmd()
            .args(["queue", "cancel", "desktop-drafts", "--json"])
            .env("FLEET_APP_QUEUE_DRAFT", "2")
            .stdin(std::process::Stdio::piped())
            .spawn()?;
        let mut input = child.stdin.take().context("Missing draft input")?;
        let sent = input.write_all(&payload).await;
        drop(input);
        let output = child.wait_with_output().await?;
        sent?;
        ensure!(output.status.success(), "Queue drafts were not saved");
        let receipt: serde_json::Value = serde_json::from_slice(&output.stdout)?;
        let ids = waiting.iter().map(|d| &d.id).collect::<Vec<_>>();
        ensure!(
            receipt["ok"] == true && receipt["saved"] == serde_json::json!(ids),
            "Draft transfer was not confirmed"
        );
        Ok(())
    }

    pub async fn queue(&self) -> Result<Vec<QueueEntry>> {
        ensure!(
            !self.is_demo(),
            "The simulator cannot inspect the live queue"
        );
        // Avoid spawning a process on every monitor tick when there are no tickets.
        if let Some((_, state)) = self.extra_env.iter().find(|(k, _)| k == "FLEET_STATE_DIR") {
            match std::fs::read_dir(std::path::Path::new(state).join("queue")) {
                Ok(files) => {
                    for entry in files {
                        if entry?.file_name().to_string_lossy().starts_with("q-") {
                            return self.read_queue().await;
                        }
                    }
                    return Ok(Vec::new());
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
                Err(e) => return Err(e.into()),
            }
        }
        self.read_queue().await
    }

    async fn read_queue(&self) -> Result<Vec<QueueEntry>> {
        #[derive(Deserialize)]
        struct List {
            ok: bool,
            queue: Vec<QueueEntry>,
        }
        let list: List = self
            .request_json(&["queue".into(), "--json".into()])
            .await?;
        ensure!(list.ok, "Could not read the queue");
        Ok(list.queue)
    }

    pub async fn cancel_queued(&self, id: &str) -> Result<()> {
        ensure!(!self.is_demo(), "The simulator cannot cancel a queued task");
        ensure!(
            id.strip_prefix("q-")
                .is_some_and(|s| s.len() == 16 && s.bytes().all(|c| c.is_ascii_hexdigit())),
            "Invalid queue id"
        );
        let v: serde_json::Value = self
            .request_json(&["queue".into(), "cancel".into(), id.into(), "--json".into()])
            .await?;
        ensure!(
            v["ok"] == true && v["status"] == "cancelled" && v["id"] == id,
            "Queue cancellation was not confirmed"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn queue_outcomes_do_not_hide_an_uncertain_launch_or_a_job_timeout() {
        let end = |bytes: &[u8]| QueueDetails::from_json(bytes).and_then(|d| d.end);
        assert_eq!(
            end(br#"{"stage":"queue","status":"cancelled","queue_id":"q-1"}"#),
            Some(QueueEnd::Cancelled)
        );
        assert_eq!(
            end(br#"{"stage":"launch","status":"cancelled","queue_id":"q-1"}"#),
            None
        );
        assert_eq!(
            end(br#"{"stage":"queue","status":"timeout","queue_id":"q-1"}"#),
            None
        );
        assert_eq!(
            end(br#"{"stage":"queue","status":"busy","queue_status":"timeout","queue_id":"q-1"}"#),
            Some(QueueEnd::Expired)
        );
    }
}
