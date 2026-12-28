//! The desktop always previews a batch and requests an acknowledgement per target.
//! An accepted submission is not a test result. Only worker history can resolve it.
use super::{FleetClient, JobIssue};
use crate::{HostStatus, L10n, Language, monitor::daemon::protocol::validate_id};
use anyhow::{Result, bail, ensure};
use serde_json::Value;
use std::collections::HashSet;

// Commands and paths may be private. Keep the approved parameters in memory only.
#[derive(Clone, PartialEq, Eq)]
pub struct ParallelRequest {
    pub project: String,
    pub command: String,
    pub targets: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParallelState {
    Planned,
    Submitted,
    Running,
    Passed,
    Failed(i32),
    Interrupted,
    Unknown,
    Rejected,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParallelTarget {
    pub target: String,
    pub host: String,
    pub job_id: Option<String>,
    pub state: ParallelState,
    pub error: Option<String>,
}

/// The request failed before submission. A previous run remains authoritative.
#[derive(Debug)]
pub struct ParallelNotStarted(String);

impl std::fmt::Display for ParallelNotStarted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ParallelNotStarted {}

// CLI errors can contain private paths, command arguments and remote output.
// Only display reasons derived from known protocol fields.
fn refusal(data: &Value, lang: Language, target_row: bool) -> Option<&'static str> {
    if data["ok"] != false || !data["job_id"].is_null() || data["unconfirmed"] == true {
        return None;
    }
    let (ru, en) = match data["stage"].as_str()? {
        "validate" => (
            "Проверьте параметры запуска.",
            "Check the launch parameters.",
        ),
        "select" => ("Не удалось подобрать машины.", "Could not select workers."),
        "sync" => (
            "Не удалось скопировать проект.",
            "Could not copy the project.",
        ),
        "launch" if data["status"] == "busy" => ("Машина занята.", "Worker is busy."),
        // The per-target launch protocol returns an ID with every ambiguous submission.
        // A batch-level failure (or a malformed row) gives no such guarantee.
        "launch"
            if target_row
                && data.get("job_id").is_none()
                && data["host"].as_str().is_some_and(|s| !s.is_empty())
                && data["code"].as_u64().is_some_and(|n| n != 0)
                && data["error"].is_string() =>
        {
            ("Машина отклонила запуск.", "Worker declined the launch.")
        }
        _ => return None,
    };
    Some(L10n::pick(lang, ru, en))
}

impl ParallelRequest {
    fn argv(&self, dry_run: bool, lang: Language) -> Result<Vec<String>> {
        ensure!(
            (self.project.starts_with('/') || self.project.starts_with("~/"))
                && !self.project.chars().any(char::is_control),
            "{}",
            L10n::pick(
                lang,
                "Укажите полный путь к папке проекта.",
                "Enter the full path to the project folder."
            )
        );
        let mut args = vec!["test".into(), "--bg".into(), "--json".into()];
        if dry_run {
            args.push("--dry-run".into());
        }
        let mut seen = HashSet::new();
        ensure!(
            !self.targets.is_empty(),
            "{}",
            L10n::pick(lang, "Укажите набор тестов.", "Enter a test target.")
        );
        for target in &self.targets {
            ensure!(
                !target.trim().is_empty()
                    && !target.chars().any(char::is_control)
                    && seen.insert(target),
                "{}",
                L10n::pick(
                    lang,
                    "Уберите пустые и повторяющиеся наборы.",
                    "Remove empty or duplicate targets."
                )
            );
            args.push(format!("--target={target}"));
        }
        // Split quotes here, never expand variables or evaluate this input with a local shell.
        let words = shlex::split(&self.command).unwrap_or_default();
        ensure!(
            !self.command.chars().any(char::is_control)
                && words.first().is_some_and(|s| !s.trim().is_empty()),
            "{}",
            L10n::pick(
                lang,
                "Проверьте команду и кавычки.",
                "Check the command and its quotes."
            )
        );
        args.push("--".into());
        args.extend(words);
        Ok(args)
    }

    fn decode(&self, data: &Value, dry_run: bool, lang: Language) -> Result<Vec<ParallelTarget>> {
        if data.get("targets").is_none()
            && let Some(message) = refusal(data, lang, false)
        {
            return Err(ParallelNotStarted(message.into()).into());
        }
        ensure!(
            data["bg"] == true && (data["dry_run"] == true) == dry_run,
            "{}",
            L10n::pick(
                lang,
                "Нужна команда fleet версии 0.27.0 или новее.",
                "Requires fleet CLI 0.27.0 or later."
            )
        );
        let rows = data["targets"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut result = Vec::new();
        let mut hosts = HashSet::new();
        for target in &self.targets {
            let item = rows
                .iter()
                .find(|row| row["target"].as_str() == Some(target.as_str()))
                .unwrap_or(&Value::Null);
            let host = item["host"].as_str().unwrap_or_default();
            let id = item["job_id"].as_str().filter(|id| validate_id(id).is_ok());
            let distinct = !host.is_empty() && hosts.insert(host);
            let reason = refusal(item, lang, true);
            let state = if dry_run {
                ensure!(
                    data["ok"] == true
                        && rows.len() == self.targets.len()
                        && item["ok"] == true
                        && distinct
                        && id.is_none(),
                    "{}",
                    reason.unwrap_or(L10n::pick(
                        lang,
                        "Не удалось проверить план запуска.",
                        "Could not verify the launch plan."
                    ))
                );
                ParallelState::Planned
            } else if item["ok"] == true && distinct && id.is_some() && item["unconfirmed"] != true
            {
                ParallelState::Submitted
            } else if reason.is_some() {
                ParallelState::Rejected
            } else {
                // Even a malformed or partial reply must not hide a different job's ID.
                ParallelState::Unknown
            };
            result.push(ParallelTarget {
                target: target.clone(),
                host: host.into(),
                job_id: id.map(str::to_owned),
                error: reason.map(str::to_owned),
                state,
            });
        }
        Ok(result)
    }
}

impl ParallelTarget {
    pub fn observe(&mut self, hosts: &[HostStatus]) {
        use ParallelState::*;
        if !matches!(self.state, Submitted | Running | Unknown) {
            return;
        }
        let Some(id) = self.job_id.as_deref() else {
            return;
        };
        let Some(worker) = hosts.iter().find(|h| {
            h.name == self.host
                && h.reachable
                && !matches!(h.transport.as_str(), "deferred" | "disabled")
        }) else {
            self.state = Unknown;
            return;
        };
        if worker.jobs.iter().any(|j| j.id == id) {
            self.state = Running;
        } else if let Some(job) = worker
            .history
            .iter()
            .find(|j| j.id == id && (j.host.is_empty() || j.host == self.host))
        {
            self.state = match job.issue() {
                _ if job.stopped == Some(true) || job.timed_out == Some(true) => Interrupted,
                None => Passed,
                // A signal-like exit code alone does not establish a stop.
                Some(JobIssue::Command) if (1..=255).contains(&job.exit_code) => {
                    Failed(job.exit_code)
                }
                Some(JobIssue::Setup) => Rejected,
                Some(JobIssue::JobTimeout | JobIssue::Stopped) => Interrupted,
                _ => Unknown,
            };
        } else if worker.starting_jobs == 0 || self.state != Submitted {
            self.state = Unknown;
        }
    }
}

impl FleetClient {
    pub async fn parallel_tests(
        &self,
        request: &ParallelRequest,
        dry_run: bool,
        lang: Language,
    ) -> Result<Vec<ParallelTarget>> {
        ensure!(!self.is_demo(), "Demo workers cannot start test batches");
        let args = request
            .argv(dry_run, lang)
            .map_err(|e| ParallelNotStarted(e.to_string()))?;
        let project = crate::workers::project_source(&request.project).map_err(|_| {
            ParallelNotStarted(
                L10n::pick(
                    lang,
                    "Папка проекта недоступна.",
                    "Project folder is unavailable.",
                )
                .into(),
            )
        })?;
        let child = self
            .fleet_cmd()
            .current_dir(project)
            .args(args)
            .spawn()
            .map_err(|_| {
                ParallelNotStarted(
                    L10n::pick(
                        lang,
                        "Не удалось запустить CLI Fleet.",
                        "Could not start the Fleet CLI.",
                    )
                    .into(),
                )
            })?;
        let out = child.wait_with_output().await?;
        // Parse stdout even on nonzero exits. A different target may have started.
        let data = serde_json::from_slice::<Value>(&out.stdout).map_err(|_| {
            anyhow::anyhow!(
                "{}",
                L10n::pick(
                    lang,
                    "CLI не вернул план. Проверьте, что установлен fleet 0.27.0 или новее.",
                    "No plan from the CLI. Check that fleet 0.27.0 or later is installed."
                )
            )
        })?;
        if dry_run && !out.status.success() && data["error"].is_null() {
            bail!(
                "{}",
                L10n::pick(
                    lang,
                    "Проверка плана завершилась ошибкой.",
                    "Plan check failed."
                )
            );
        }
        request.decode(&data, dry_run, lang)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FleetJob, HistoryJob};
    use serde_json::json;

    fn request() -> ParallelRequest {
        ParallelRequest {
            project: "~/Projects/web portal".into(),
            command: r#"cargo test -p 'web portal' --test"#.into(),
            targets: vec!["checkout".into(), "order state".into()],
        }
    }

    #[test]
    fn parallel_preview_and_submission_share_literal_arguments() {
        let mut req = request();
        req.command = r#"runner "$HOME" '$(touch local)' 'two words'"#.into();
        req.targets[0] = "--help".into();
        let mut preview = req.argv(true, Language::En).unwrap();
        assert_eq!(preview.remove(3), "--dry-run");
        assert_eq!(preview, req.argv(false, Language::Ru).unwrap());
        assert_eq!(
            preview,
            [
                "test",
                "--bg",
                "--json",
                "--target=--help",
                "--target=order state",
                "--",
                "runner",
                "$HOME",
                "$(touch local)",
                "two words"
            ]
        );
        req.command = "test '".into();
        assert!(req.argv(false, Language::En).is_err());
        let mut req = request();
        req.targets = vec!["a".into(), "a".into()];
        assert!(req.argv(true, Language::En).is_err());
        req.targets[1] = "".into();
        assert!(req.argv(true, Language::En).is_err());
        req.targets.pop();
        req.project = ".".into();
        assert!(req.argv(true, Language::Ru).is_err());
    }

    #[test]
    fn parallel_preview_requires_background_support_and_distinct_workers() {
        let req = request();
        let mut response = json!({"ok":true,"dry_run":true,"targets":[
            {"target":"checkout","host":"a","ok":true},
            {"target":"order state","host":"b","ok":true}
        ]});
        assert!(req.decode(&response, true, Language::En).is_err());
        response["bg"] = true.into();
        assert!(
            req.decode(&response, true, Language::En)
                .unwrap()
                .iter()
                .all(|r| r.state == ParallelState::Planned)
        );
        assert!(req.decode(&response, false, Language::En).is_err());
        response["targets"][1]["host"] = "a".into();
        assert!(req.decode(&response, true, Language::En).is_err());
    }

    #[test]
    fn parallel_partial_result_preserves_ids_and_missing_rows_are_unknown() {
        let reply = json!({"ok":false,"bg":true,"targets":[
           {"target":"order state","host":"b","ok":true,"job_id":"test-2"},
           {"target":"checkout","host":"a","ok":false,"unconfirmed":true,"job_id":"test-1"}
        ]});
        let mut req = request();
        req.targets.push("other".into());
        let rows = req.decode(&reply, false, Language::En).unwrap();
        assert_eq!(rows[0].job_id.as_deref(), Some("test-1"));
        assert_eq!(rows[0].state, ParallelState::Unknown);
        assert_eq!(rows[1].state, ParallelState::Submitted);
        assert_eq!(rows[2].state, ParallelState::Unknown);
        assert!(rows[2].job_id.is_none());
    }

    #[test]
    fn parallel_only_confirmed_command_failures_can_be_retried() {
        use ParallelState::*;
        let row = ParallelTarget {
            target: "checkout".into(),
            host: "a".into(),
            job_id: Some("id".into()),
            state: Submitted,
            error: None,
        };
        let mut worker = HostStatus {
            name: "a".into(),
            reachable: true,
            history: vec![HistoryJob {
                host: "a".into(),
                id: "id".into(),
                failed_stage: Some("run".into()),
                exit_code: 101,
                ..Default::default()
            }],
            ..Default::default()
        };
        let observed = |h: &HostStatus| {
            let mut r = row.clone();
            r.observe(std::slice::from_ref(h));
            r.state
        };
        for code in [101, 126, 127, 129, 130, 134, 137, 139, 143, 255] {
            worker.history[0].exit_code = code;
            assert_eq!(observed(&worker), Failed(code));
        }
        worker.history[0].exit_code = 101;
        worker.jobs.push(FleetJob {
            id: "id".into(),
            ..Default::default()
        });
        assert_eq!(observed(&worker), Running);
        worker.jobs.clear();
        worker.history[0].timed_out = Some(true);
        assert_eq!(observed(&worker), Interrupted);
        worker.history[0].timed_out = None;
        worker.history[0].stopped = Some(true);
        assert_eq!(observed(&worker), Interrupted);
        worker.history[0].stopped = None;
        worker.history[0].failed_stage = Some("setup".into());
        assert_eq!(observed(&worker), Rejected);
        worker.history[0].failed_stage = None;
        assert_eq!(observed(&worker), Unknown);
        worker.history[0].exit_code = 0;
        assert_eq!(observed(&worker), Passed);
        worker.history[0].host = "b".into();
        assert_eq!(observed(&worker), Unknown);
        worker.history.clear();
        assert_eq!(observed(&worker), Unknown);
        worker.reachable = false;
        assert_eq!(observed(&worker), Unknown);
    }

    #[test]
    fn only_a_confirmed_preflight_refusal_preserves_previous_results() {
        let req = request();
        for stage in ["validate", "select"] {
            let reply = json!({"ok":false,"stage":stage,"error":"secret argument"});
            let error = req.decode(&reply, false, Language::En).unwrap_err();
            assert!(error.is::<ParallelNotStarted>());
            assert!(!error.to_string().contains("secret"));
        }
        for reply in [
            json!({"ok":false,"stage":"launch","error":"lost connection"}),
            json!({"ok":false,"stage":"select","unconfirmed":true}),
            json!({"ok":false,"stage":"select","targets":"malformed"}),
        ] {
            let error = req.decode(&reply, false, Language::En).unwrap_err();
            assert!(!error.is::<ParallelNotStarted>());
        }
    }

    #[test]
    fn busy_and_sync_refusals_are_safe_to_display_but_uncertain_replies_are_not_rejected() {
        let mut reply = json!({"ok":false,"bg":true,"targets":[
            {"target":"checkout","host":"a","ok":false,"stage":"launch","status":"busy","code":75,"error":"secret argument"},
            {"target":"order state","host":"b","ok":false,"stage":"sync","error":"secret path"}
        ]});
        let rows = request().decode(&reply, false, Language::En).unwrap();
        assert!(rows.iter().all(|row| row.state == ParallelState::Rejected));
        assert_eq!(rows[0].error.as_deref(), Some("Worker is busy."));
        assert_eq!(
            rows[1].error.as_deref(),
            Some("Could not copy the project.")
        );
        let policy = json!({"target":"checkout","host":"a","ok":false,"stage":"launch","code":1,"error":"private path"});
        reply["targets"][0] = policy;
        let rows = request().decode(&reply, false, Language::En).unwrap();
        assert_eq!(rows[0].state, ParallelState::Rejected);
        assert_eq!(
            rows[0].error.as_deref(),
            Some("Worker declined the launch.")
        );
        reply["targets"][0]["unconfirmed"] = true.into();
        reply["targets"][1]["job_id"] = "test-1".into();
        let rows = request().decode(&reply, false, Language::Ru).unwrap();
        assert!(
            rows.iter()
                .all(|row| row.state == ParallelState::Unknown && row.error.is_none())
        );
        assert_eq!(rows[1].job_id.as_deref(), Some("test-1"));
    }
}
