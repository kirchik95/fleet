use super::{FleetClient, RunTaskRequest, RunTaskResponse};
use anyhow::{Context, Result, bail};
use serde::de::DeserializeOwned;

const CHOSEN_HOST: &str = "<selected-host>";

/// Only the operations the desktop client can observe. A combined `run --sync`
/// reports no intermediate steps, so it remains a submission until the reply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaunchStep {
    Selecting,
    Syncing(String),
    Submitting,
}

#[derive(Debug)]
pub struct MeasuredUnavailable;

impl std::fmt::Display for MeasuredUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Fleet CLI 0.29.0 or later is required for --prefer-measured")
    }
}

impl std::error::Error for MeasuredUnavailable {}

/// Why a command failed. With `--json` the command writes the reason to stdout.
pub(super) fn reason(out: &std::process::Output) -> String {
    let json = serde_json::from_slice::<serde_json::Value>(&out.stdout).ok();
    if let Some(error) = json.as_ref().and_then(|v| v["error"].as_str()) {
        return error.to_owned();
    }
    let text = |bytes| String::from_utf8_lossy(bytes).trim().to_owned();
    let detail = text(&out.stderr);
    if detail.is_empty() {
        text(&out.stdout)
    } else {
        detail
    }
}

/// The preview and execution share the same argument vectors. A separate pick is
/// needed only when sync has an explicit destination outside the default worktree.
struct LaunchPlan {
    pick: Option<Vec<String>>,
    sync: Option<Vec<String>>,
    run: Vec<String>,
}

impl LaunchPlan {
    fn build(req: &RunTaskRequest, resolved: Option<&str>, wait: Option<u64>) -> Self {
        let cwd = req.cwd.trim();
        let local = req
            .sync_local_dir
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty());
        let target = local.filter(|_| !cwd.is_empty());
        let auto = req.host.trim() == "auto";
        let needs_pick = auto && target.is_some();
        let host = resolved.unwrap_or(if needs_pick {
            CHOSEN_HOST
        } else {
            req.host.trim()
        });
        let groups = |args: &mut Vec<String>| {
            for (key, name) in ["--group", "--fallback-group"].into_iter().zip(&req.groups) {
                args.extend([key.into(), name.clone()]);
            }
        };
        let reservation = |args: &mut Vec<String>| {
            groups(args);
            if req.exclusive {
                args.push("--exclusive".into());
            }
            for name in &req.locks {
                args.extend(["--lock".into(), name.clone()]);
            }
        };
        let pick = needs_pick.then(|| {
            let mut args = vec!["pick".into(), "--json".into(), "--fast-single".into()];
            reservation(&mut args);
            args
        });
        let sync = target.map(|dir| {
            let mut args = vec![
                "sync".into(),
                dir.into(),
                format!("{host}:{cwd}"),
                "--json".into(),
            ];
            groups(&mut args);
            args
        });
        let mut run = vec!["run".into(), "--host".into(), host.to_owned()];
        let forecast_choice = req.uses_forecast_choice();
        let measured = req.prefer_measured && (host == "auto" || forecast_choice);
        if let Some(dir) = local.filter(|_| cwd.is_empty()) {
            run.extend(["--sync".into(), dir.into()]);
            // Only isolated copies can match previous runs of the same Git inputs.
            if measured || req.capture_changes {
                run.push("--isolated".into());
            }
            if req.capture_changes {
                run.push("--capture-changes".into());
            }
        }
        run.extend([
            "--caller".into(),
            "fleet-next".into(),
            "--bg".into(),
            "--json".into(),
        ]);
        if !req.bg {
            run.push("--no-rex".into());
        }
        reservation(&mut run);
        if let Some(priority) = &req.queue_priority {
            run.extend(["--queue".into(), "--priority".into(), priority.clone()]);
            if let Some(seconds) = wait {
                run.extend(["--wait-lock".into(), seconds.to_string()]);
            }
        }
        if host == "auto" {
            run.push("--fast-single".into());
            if measured {
                run.push("--prefer-measured".into());
            }
        } else if forecast_choice {
            run.push("--forecast-choice".into());
        }
        if !req.label.trim().is_empty() {
            run.extend(["--label".into(), req.label.trim().into()]);
        }
        if !cwd.is_empty() {
            run.extend(["--cwd".into(), cwd.into()]);
        }
        run.extend(["--".into(), req.cmd.trim().into()]);
        Self { pick, sync, run }
    }
}

pub(super) fn display_arg(value: &str) -> String {
    if !value.is_empty()
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.:/".contains(&c))
    {
        return value.to_owned();
    }
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

impl RunTaskRequest {
    pub(crate) fn uses_forecast_choice(&self) -> bool {
        self.forecast_choice && !matches!(self.host.trim(), "" | "auto")
    }

    pub fn cli_preview(&self) -> String {
        self.preview_with("fleet-next", None)
    }

    fn preview_with(&self, program: &str, wait: Option<u64>) -> String {
        let mut plan = LaunchPlan::build(self, None, wait);
        if self.cmd.trim().is_empty() {
            *plan.run.last_mut().unwrap() = "<command>".into();
        }
        plan.pick
            .iter()
            .chain(plan.sync.iter())
            .chain([&plan.run])
            .map(|args| {
                let text = args
                    .iter()
                    .map(|arg| display_arg(arg))
                    .collect::<Vec<_>>()
                    .join(" ");
                format!("{program} {text}")
            })
            .collect::<Vec<_>>()
            .join(" → ")
    }
}

impl FleetClient {
    // Test only the explicit opt-in, before a copy, queue ticket or launch. Never
    // retry a submission with a flag removed, even after a CLI error.
    pub(super) async fn check_measured_support(&self) -> Result<()> {
        let help = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            self.fleet_cmd()
                .args(["run", "--help"])
                .kill_on_drop(true)
                .output(),
        )
        .await
        .context("Checking fleet run options timed out")?
        .context("Cannot check fleet run options")?;
        anyhow::ensure!(
            help.status.success()
                && String::from_utf8_lossy(&help.stdout)
                    .lines()
                    .any(|line| line.split_whitespace().next() == Some("--prefer-measured")),
            MeasuredUnavailable
        );
        Ok(())
    }

    /// Exercise the exact executable and environment used by dashboard actions.
    pub async fn check_live_cli(&self) -> Result<()> {
        anyhow::ensure!(
            !self.is_demo(),
            "Live CLI check requires the live dashboard"
        );
        let response: serde_json::Value = self
            .request_json(&["hosts".into(), "--json".into()])
            .await?;
        anyhow::ensure!(
            response["ok"] == true && response["config"] == serde_json::json!(self.catalog()),
            "The bundled CLI and dashboard read different worker catalogs"
        );
        Ok(())
    }

    pub fn preview(&self, request: &RunTaskRequest) -> String {
        self.preview_with_wait(request, None)
    }

    pub fn preview_with_wait(&self, request: &RunTaskRequest, wait: Option<u64>) -> String {
        if self.is_demo() {
            return request.cli_preview();
        }
        let config = display_arg(&self.catalog().to_string_lossy());
        let cli = display_arg(&self.fleet_bin.to_string_lossy());
        request.preview_with(&format!("FLEET_CONFIG={config} {cli}"), wait)
    }

    pub async fn set_daemon_running(&self, enable: bool) -> Result<()> {
        anyhow::ensure!(!self.is_demo(), "The simulator cannot manage a daemon");
        let action = if enable { "start" } else { "stop" };
        let response: serde_json::Value = self
            .request_json(&["daemon".into(), action.into(), "--json".into()])
            .await?;
        anyhow::ensure!(response["running"] == enable, "Unexpected daemon response");
        Ok(())
    }

    pub(super) async fn request_json<T: DeserializeOwned>(&self, args: &[String]) -> Result<T> {
        let action = &args[0];
        let out = self
            .fleet_cmd()
            .args(args)
            .output()
            .await
            .with_context(|| format!("Cannot start fleet {action}"))?;
        if !out.status.success() {
            let message = format!("fleet {action} failed ({}): {}", out.status, reason(&out));
            if action == "run" {
                let ticket = super::QueueDetails::from_json(&out.stdout);
                let end = ticket.as_ref().and_then(|t| t.end);
                let error = match ticket {
                    Some(details) => anyhow::Error::new(details).context(message),
                    None => anyhow::anyhow!(message),
                };
                if let Some(launch) = super::UnconfirmedLaunch::from_json(&out.stdout) {
                    return Err(error.context(launch));
                }
                if let Some(end) = end {
                    return Err(error.context(end));
                }
                return Err(error);
            }
            bail!(message);
        }
        serde_json::from_slice(&out.stdout)
            .with_context(|| format!("Invalid response from fleet {action}"))
    }

    pub async fn run_task(&self, req: &RunTaskRequest) -> Result<RunTaskResponse> {
        self.run_task_with_preview(req, None).await
    }

    pub async fn run_task_with_preview(
        &self,
        req: &RunTaskRequest,
        preview: Option<&str>,
    ) -> Result<RunTaskResponse> {
        self.run_task_observed(req, preview, |_| {}).await
    }

    fn validated_plan(&self, req: &RunTaskRequest, wait: Option<u64>) -> Result<LaunchPlan> {
        anyhow::ensure!(
            !req.capture_changes
                || (req.cwd.trim().is_empty()
                    && req
                        .sync_local_dir
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty())),
            "Capturing changes requires a local project and an empty worker folder"
        );
        if let Some(priority) = &req.queue_priority {
            anyhow::ensure!(!self.is_demo(), "The simulator cannot queue tasks");
            anyhow::ensure!(
                matches!(priority.as_str(), "low" | "normal" | "high"),
                "Invalid queue priority"
            );
            // A standalone sync would pick a worker and modify its files before admission.
            anyhow::ensure!(
                req.cwd.trim().is_empty() || req.sync_local_dir.is_none(),
                "Queued project sync requires an empty worker folder"
            );
        }
        if req.cmd.trim().is_empty() {
            bail!("command is empty");
        }
        anyhow::ensure!(
            crate::monitor::valid_locks(&req.locks) && (!req.exclusive || req.locks.is_empty()),
            "Invalid resource locks or incompatible reservation"
        );
        anyhow::ensure!(
            crate::monitor::valid_groups(&req.groups),
            "Invalid worker groups"
        );
        let plan = LaunchPlan::build(req, None, wait);
        // A standalone sync would write to the worker before run rechecks it.
        anyhow::ensure!(
            !req.uses_forecast_choice() || plan.sync.is_none(),
            "Sync to a recommended worker requires an empty worker folder"
        );
        Ok(plan)
    }

    pub(super) fn dry_run_args(&self, req: &RunTaskRequest) -> Result<Vec<String>> {
        let mut plan = self.validated_plan(req, None)?;
        anyhow::ensure!(
            req.host.trim() == "auto" && plan.pick.is_none() && plan.sync.is_none(),
            "This launch does not use automatic selection in fleet run"
        );
        // Keep the flag ahead of all user input, including a literal "--" command.
        plan.run.insert(1, "--dry-run".into());
        Ok(plan.run)
    }

    pub async fn run_task_observed(
        &self,
        req: &RunTaskRequest,
        preview: Option<&str>,
        mut report: impl FnMut(LaunchStep),
    ) -> Result<RunTaskResponse> {
        // A demo launch uses the very same scoring as the preview. The simulator still
        // checks its lock and capacity again when admitting the job.
        let wait = self
            .extra_env
            .iter()
            .find(|(k, _)| k == "FLEET_APP_QUEUE_RESTORE")
            .map(|(_, text)| serde_json::from_str::<crate::settings::drafts::QueueDraft>(text))
            .transpose()?
            .map(|draft| draft.remaining());
        if let Some(seconds) = wait {
            anyhow::ensure!(
                seconds > 0 && req.queue_priority.is_some(),
                "Queue draft expired"
            );
            self.draft_queue().await?;
        }
        let mut plan = self.validated_plan(req, wait)?;
        if req.prefer_measured && req.host.trim() == "auto" {
            anyhow::ensure!(!self.is_demo(), "The simulator cannot compare past runs");
            anyhow::ensure!(
                plan.pick.is_none(),
                "Using past run times with sync requires an empty worker folder"
            );
            self.check_measured_support().await?;
        }
        let mut target = req.host.trim().to_owned();
        let mut change = None;
        if plan.pick.is_some() || (self.monitor.is_demo() && req.host.trim() == "auto") {
            let project_dir = req
                .sync_local_dir
                .as_deref()
                .filter(|_| !self.monitor.is_demo())
                .map(|dir| crate::workers::project_source(dir.trim()))
                .transpose()?;
            report(LaunchStep::Selecting);
            let candidates = self
                .monitor
                .direct()
                .snapshot(crate::monitor::Query {
                    project_dir,
                    groups: req.groups.clone(),
                    ..Default::default()
                })
                .await?;
            let needs = crate::monitor::Requirements {
                fast_single: true,
                exclusive: req.exclusive,
                groups: req.groups.clone(),
                locks: req.locks.clone(),
                ..Default::default()
            };
            let host = needs
                .pick(candidates.iter().map(|r| &r.host))
                .map_err(|why| anyhow::anyhow!("fleet pick: {why}"))?;
            if let Some(name) = preview.filter(|name| *name != host.name) {
                let previous = candidates
                    .iter()
                    .map(|r| &r.host)
                    .find(|row| row.name == name);
                change = Some(needs.explain_change(host, previous));
            }
            target.clone_from(&host.name);
            plan = LaunchPlan::build(req, Some(&target), wait);
        }
        if let Some(args) = &plan.sync {
            report(LaunchStep::Syncing(target));
            let _: serde_json::Value = self.request_json(args).await?;
        }
        let mut runner = self.clone();
        if req.queue_priority.is_some() {
            runner.extra_env.push((
                "FLEET_APP_QUEUE_PARENT".into(),
                std::process::id().to_string(),
            ));
        }
        if let Some(name) = preview.filter(|_| req.host.trim() == "auto") {
            runner
                .extra_env
                .push(("FLEET_APP_PREVIEW_WORKER".into(), name.into()));
        }
        report(LaunchStep::Submitting);
        let mut result: RunTaskResponse = runner.request_json(&plan.run).await?;
        if change.is_some() {
            result.pick_change = change;
        }
        if !self.is_demo() && result.launched_via == "simulation" {
            bail!("The live dashboard received a simulated launch");
        }
        if !result.ok || result.job_id.is_empty() || result.host.is_empty() {
            bail!(
                "fleet run: {}",
                result.error.as_deref().unwrap_or("missing host or job id")
            );
        }
        Ok(result)
    }

    async fn container_action(&self, action: &str, ssh: &str, ids: &[String]) -> Result<usize> {
        crate::hosts_config::validate_ssh_target(ssh)?;
        if ids
            .iter()
            .any(|id| id.len() != 64 || !id.bytes().all(|c| c.is_ascii_hexdigit()))
        {
            bail!("Refresh the container list to obtain full IDs");
        }
        let mut args = vec!["container".to_owned(), action.into(), ssh.into()];
        args.extend_from_slice(ids);
        args.push("--json".into());
        if action == "remove" {
            args.push("--confirm".into());
        }
        let _: serde_json::Value = self.request_json(&args).await?;
        Ok(ids.len())
    }

    pub async fn stop_containers(&self, ssh: &str, ids: &[String]) -> Result<usize> {
        self.container_action("stop", ssh, ids).await
    }

    pub async fn remove_containers(&self, ssh: &str, ids: &[String]) -> Result<usize> {
        self.container_action("remove", ssh, ids).await
    }
}
