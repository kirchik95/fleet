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

const EPHEMERAL_ENV_KEYS: &[&str] = &[
    "FLEET_APP_QUEUE_ID",
    "FLEET_APP_QUEUE_RESTORE",
    "FLEET_APP_QUEUE_DRAFT",
    "FLEET_APP_QUEUE_PARENT",
    "FLEET_APP_PREVIEW_WORKER",
];

fn cacheable_extra_env(extra_env: &[(String, String)]) -> Vec<(String, String)> {
    extra_env
        .iter()
        .filter(|(k, _)| !EPHEMERAL_ENV_KEYS.contains(&k.as_str()))
        .cloned()
        .collect()
}

impl FleetClient {
    async fn executable_stamp(&self) -> Option<super::ExecutableStamp> {
        use std::os::unix::fs::MetadataExt;
        let fleet_bin = self.fleet_bin.clone();
        let enriched_path = self.enriched_path.clone();
        let extra_env = cacheable_extra_env(&self.extra_env);
        tokio::task::spawn_blocking(move || {
            let resolved = if fleet_bin.components().count() == 1 {
                let name = fleet_bin.to_str()?;
                if std::env::split_paths(&enriched_path).any(|dir| !dir.is_absolute()) {
                    return None;
                }
                crate::workers::executable(std::ffi::OsStr::new(&enriched_path), name)?
            } else {
                std::path::absolute(&fleet_bin).unwrap_or(fleet_bin)
            };
            let meta = std::fs::metadata(&resolved).ok()?;
            Some(super::ExecutableStamp {
                path: resolved,
                dev: meta.dev(),
                ino: meta.ino(),
                len: meta.len(),
                mtime: meta.mtime(),
                mtime_nsec: meta.mtime_nsec(),
                ctime: meta.ctime(),
                ctime_nsec: meta.ctime_nsec(),
                enriched_path,
                extra_env,
            })
        })
        .await
        .ok()
        .flatten()
    }

    // Test only the explicit opt-in, before a copy, queue ticket or launch. Never
    // retry a submission with a flag removed, even after a CLI error.
    pub(super) async fn check_measured_support(&self) -> Result<()> {
        let stamp = self.executable_stamp().await;
        if let Some(ref current) = stamp
            && let Some((cached, supported)) =
                self.measured_support.lock().ok().and_then(|g| g.clone())
            && &cached == current
        {
            anyhow::ensure!(supported, MeasuredUnavailable);
            return Ok(());
        }
        let mut cmd = self.fleet_cmd();
        for key in EPHEMERAL_ENV_KEYS {
            cmd.env_remove(key);
        }
        let help = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            cmd.args(["run", "--help"]).kill_on_drop(true).output(),
        )
        .await
        .context("Checking fleet run options timed out")?
        .context("Cannot check fleet run options")?;
        if !help.status.success() {
            return Err(MeasuredUnavailable.into());
        }
        let supported = String::from_utf8_lossy(&help.stdout)
            .lines()
            .any(|line| line.split_whitespace().next() == Some("--prefer-measured"));
        if let Some(current) = stamp
            && let Ok(mut guard) = self.measured_support.lock()
        {
            *guard = Some((current, supported));
        }
        anyhow::ensure!(supported, MeasuredUnavailable);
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
            .map(|(_, text)| crate::settings::drafts::QueueDraft::from_restore(text))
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
            let needs = crate::monitor::Requirements {
                project_dir: project_dir.clone(),
                fast_single: true,
                exclusive: req.exclusive,
                groups: req.groups.clone(),
                locks: req.locks.clone(),
                ..Default::default()
            };
            let direct = self.monitor.direct();
            let catalog = tokio::task::spawn_blocking(move || direct.hosts()).await??;
            let mut eligible = Vec::new();
            let mut static_rejected = Vec::new();
            let mut in_scope_rejected = Vec::new();
            let mut ambiguous = Vec::new();
            for machine in &catalog {
                let name = &machine.config.name;
                let in_scope = needs.allows_project(&machine.config)
                    && needs.allows_group(&machine.config.capabilities);
                match needs.catalog_rejection(&machine.config) {
                    Some(why) => {
                        if in_scope {
                            in_scope_rejected.push(format!("{name}: {why}"));
                        }
                        static_rejected.push((name.clone(), why));
                    }
                    None if catalog
                        .iter()
                        .any(|other| other.config.name != *name && other.matches(name)) =>
                    {
                        ambiguous.push(format!("Ambiguous host: {name}"));
                    }
                    None => eligible.push(&machine.config),
                }
            }
            if eligible.is_empty() {
                if project_dir.is_some()
                    && !catalog.is_empty()
                    && !catalog.iter().any(|m| needs.allows_project(&m.config))
                {
                    bail!("{}", crate::hosts_config::PROJECT_DENIED);
                }
                if !req.groups.is_empty()
                    && !catalog
                        .iter()
                        .filter(|m| needs.allows_project(&m.config))
                        .any(|m| needs.allows_group(&m.config.capabilities))
                {
                    bail!(
                        "fleet pick: no available hosts in groups {}",
                        req.groups.join(", ")
                    );
                }
                let mut reasons = in_scope_rejected;
                reasons.extend(ambiguous);
                if reasons.is_empty() {
                    bail!("fleet pick: no available hosts");
                }
                bail!("fleet pick: {}", reasons.join("; "));
            }
            let candidates = self
                .monitor
                .direct()
                .snapshot_for_launch(
                    crate::monitor::Query {
                        project_dir,
                        groups: req.groups.clone(),
                        skip_docker: true,
                        ..Default::default()
                    },
                    &eligible,
                )
                .await
                .map_err(|err| {
                    let mut reasons = in_scope_rejected.clone();
                    reasons.extend(ambiguous.clone());
                    reasons.push(err.to_string());
                    anyhow::anyhow!("fleet pick: {}", reasons.join("; "))
                })?;
            let host = needs
                .pick(candidates.iter().map(|r| &r.host))
                .map_err(|why| {
                    let mut extra = in_scope_rejected;
                    extra.extend(ambiguous);
                    if !extra.is_empty() && !why.contains("local sandbox blocks ssh") {
                        extra.push(why);
                        anyhow::anyhow!("fleet pick: {}", extra.join("; "))
                    } else {
                        anyhow::anyhow!("fleet pick: {why}")
                    }
                })?;
            if let Some(name) = preview.filter(|name| *name != host.name) {
                if let Some(previous) = candidates
                    .iter()
                    .map(|r| &r.host)
                    .find(|row| row.name == name)
                {
                    change = Some(needs.explain_change(host, Some(previous)));
                } else if let Some((_, why)) = static_rejected.iter().find(|(n, _)| n == name) {
                    change = Some(crate::monitor::PickChange::Rejected(why.clone()));
                } else {
                    change = Some(crate::monitor::PickChange::NotInSelection);
                }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitor::Monitor;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn write_exec(path: &std::path::Path, body: &str) {
        fs::write(path, body).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[tokio::test]
    async fn check_measured_support_caches_by_executable_metadata_and_skips_errors() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("fleet");
        let calls = dir.path().join("calls");
        let catalog = dir.path().join("hosts.json");
        fs::write(&catalog, "[]").unwrap();
        let client = FleetClient::configured(
            Monitor::read_only(catalog, dir.path().join("ssh"), None),
            bin.clone(),
            "/usr/bin:/bin".into(),
            Vec::new(),
        );

        let script = |exit_code: i32, stdout: &str| {
            format!(
                "#!/bin/sh\necho x >> '{}'\nprintf '%s' '{}'\nexit {exit_code}\n",
                calls.display(),
                stdout
            )
        };
        let count = || {
            fs::read_to_string(&calls)
                .map(|s| s.lines().count())
                .unwrap_or(0)
        };

        // Failure (non-zero exit) must never be cached.
        write_exec(&bin, &script(1, "--prefer-measured\n"));
        assert!(client.check_measured_support().await.is_err());
        assert!(client.check_measured_support().await.is_err());
        assert_eq!(count(), 2);

        // Supported result is cached while binary metadata matches.
        write_exec(&bin, &script(0, "  --prefer-measured  use history\n"));
        assert!(client.check_measured_support().await.is_ok());
        assert!(client.check_measured_support().await.is_ok());
        assert_eq!(count(), 3);

        // Atomic replacement (new inode) invalidates the cache.
        let downgraded = dir.path().join("fleet.new");
        write_exec(&downgraded, &script(0, "  --sync  sync files\n"));
        fs::rename(&downgraded, &bin).unwrap();
        assert!(client.check_measured_support().await.is_err());
        assert!(client.check_measured_support().await.is_err());
        assert_eq!(count(), 4);

        // Upgrade back invalidates again.
        let upgraded = dir.path().join("fleet.up");
        write_exec(&upgraded, &script(0, "  --prefer-measured  v2\n"));
        fs::rename(&upgraded, &bin).unwrap();
        assert!(client.check_measured_support().await.is_ok());
        assert_eq!(count(), 5);

        // Ephemeral queue env vars reuse the parent's cache slot without thrashing.
        let shared_calls = count();
        let queued = client.queued_launch("q1", None).unwrap();
        assert!(queued.check_measured_support().await.is_ok());
        assert_eq!(count(), shared_calls);
        assert!(client.check_measured_support().await.is_ok());
        assert_eq!(count(), shared_calls);

        // Symlink target swap invalidates the cache.
        let link = dir.path().join("fleet-link");
        let target_a = dir.path().join("target-a");
        let target_b = dir.path().join("target-b");
        write_exec(&target_a, &script(0, "  --prefer-measured  a\n"));
        write_exec(&target_b, &script(0, "  --sync  b\n"));
        std::os::unix::fs::symlink(&target_a, &link).unwrap();
        let link_client = FleetClient::configured(
            Monitor::read_only(dir.path().join("hosts.json"), dir.path().join("ssh"), None),
            link.clone(),
            "/usr/bin:/bin".into(),
            Vec::new(),
        );
        let before_link = count();
        assert!(link_client.check_measured_support().await.is_ok());
        assert!(link_client.check_measured_support().await.is_ok());
        assert_eq!(count(), before_link + 1);
        fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&target_b, &link).unwrap();
        assert!(link_client.check_measured_support().await.is_err());
        assert_eq!(count(), before_link + 2);

        // Relative path with '/' must resolve against cwd, never enriched_path.
        let path_dir = dir.path().join("bin");
        fs::create_dir(&path_dir).unwrap();
        let path_bin = path_dir.join("fleet");
        write_exec(&path_bin, &script(0, "  --prefer-measured  path\n"));
        let rel_client = FleetClient::configured(
            Monitor::read_only(dir.path().join("hosts.json"), dir.path().join("ssh"), None),
            std::path::PathBuf::from("./fleet"),
            path_dir.to_string_lossy().into_owned(),
            Vec::new(),
        );
        let stamp = rel_client.executable_stamp().await;
        assert!(
            stamp.as_ref().is_none_or(|s| s.path != path_bin),
            "relative ./fleet must not resolve through PATH: {stamp:?}"
        );
    }

    #[tokio::test]
    async fn run_task_observed_skips_docker_and_prefilters_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("proj");
        fs::create_dir(&project).unwrap();
        let other_project = dir.path().join("other");
        fs::create_dir(&other_project).unwrap();
        let probes = dir.path().join("probes.log");
        let ssh = dir.path().join("ssh");
        write_exec(
            &ssh,
            &format!(
                r#"#!/bin/sh
host=""
cmd=""
for arg in "$@"; do
  case "$arg" in
    -o|BatchMode=yes|ConnectTimeout=*|ServerAliveInterval=*) ;;
    *)
      if [ -z "$host" ]; then host="$arg"; else cmd="$arg"; fi ;;
  esac
done
case "$cmd" in
  *SKIP_DOCKER=1*) echo "$host skip_docker=1" >> '{}' ;;
  *) echo "$host skip_docker=0" >> '{}' ;;
esac
printf '===META===\nCORES=4\nMemTotal: 8388608\nMemAvailable: 6291456\nDISK=100000000 0 80000000 20%%\n===JOBS===\nSTARTING_COUNT=0\n===PROCS===\n'
"#,
                probes.display(),
                probes.display()
            ),
        );
        let fleet = dir.path().join("fleet");
        write_exec(
            &fleet,
            r#"#!/bin/sh
case "$1" in
  sync) echo '{"ok":true}' ;;
  run)
    host=""
    while [ "$#" -gt 0 ]; do
      if [ "$1" = "--host" ]; then host="$2"; shift 2; else shift; fi
    done
    printf '{"ok":true,"host":"%s","job_id":"j1","launched_via":"ssh"}\n' "$host"
    ;;
  *) exit 1 ;;
esac
"#,
        );
        let catalog = dir.path().join("hosts.json");
        fs::write(
            &catalog,
            serde_json::to_string(&serde_json::json!([
                {"name":"drained","ssh":"drained","fleet_policy":{"mode":"drain"},"capabilities":["group:fast"]},
                {"name":"wrong-group","ssh":"wrong-group","capabilities":["group:other"]},
                {"name":"wrong-project","ssh":"wrong-project","allowed_projects":[other_project],"capabilities":["group:fast"]},
                {"name":"good","ssh":"good","capabilities":["group:fast"]}
            ]))
            .unwrap(),
        )
        .unwrap();

        let client = FleetClient::configured(
            Monitor::read_only(catalog.clone(), ssh, None),
            fleet,
            "/usr/bin:/bin".into(),
            Vec::new(),
        );
        let req = RunTaskRequest {
            host: "auto".into(),
            groups: vec!["fast".into()],
            label: "check".into(),
            cwd: "remote-dir".into(),
            cmd: "true".into(),
            bg: false,
            exclusive: false,
            locks: Vec::new(),
            sync_local_dir: Some(project.to_string_lossy().into_owned()),
            capture_changes: false,
            queue_priority: None,
            prefer_measured: false,
            forecast_choice: false,
        };
        let res = client
            .run_task_with_preview(&req, Some("drained"))
            .await
            .unwrap();
        assert_eq!(res.host, "good");
        assert_eq!(
            res.pick_change,
            Some(crate::monitor::PickChange::Rejected(
                crate::monitor::PickRejection::Policy("drain".into())
            ))
        );
        let log = fs::read_to_string(&probes).unwrap();
        assert_eq!(log.trim(), "good skip_docker=1");

        // Zero eligible hosts must fail cleanly without probing any worker.
        fs::remove_file(&probes).unwrap();
        fs::write(
            &catalog,
            serde_json::to_string(&serde_json::json!([
                {"name":"drained","ssh":"drained","fleet_policy":{"mode":"drain"},"capabilities":["group:fast"]}
            ]))
            .unwrap(),
        )
        .unwrap();
        let err = client.run_task(&req).await.unwrap_err();
        assert!(err.to_string().contains("drained: policy: drain"), "{err}");
        assert!(!probes.exists());

        // Mixed out-of-scope rejections must not pollute errors.
        fs::write(
            &catalog,
            serde_json::to_string(&serde_json::json!([
                {"name":"other-drained","ssh":"other-drained","fleet_policy":{"mode":"drain"},"capabilities":["group:other"]},
                {"name":"fast-drained","ssh":"fast-drained","fleet_policy":{"mode":"drain"},"capabilities":["group:fast"]},
                {"name":"fast-proj","ssh":"fast-proj","allowed_projects":[other_project],"capabilities":["group:fast"]}
            ]))
            .unwrap(),
        )
        .unwrap();
        let err = client.run_task(&req).await.unwrap_err();
        assert_eq!(err.to_string(), "fleet pick: fast-drained: policy: drain");
        assert!(!probes.exists());

        // Group error must be evaluated against machines that allow the project.
        fs::write(
            &catalog,
            serde_json::to_string(&serde_json::json!([
                {"name":"w1","ssh":"w1","allowed_projects":[other_project],"capabilities":["group:fast"]},
                {"name":"w2","ssh":"w2","capabilities":["group:other"]}
            ]))
            .unwrap(),
        )
        .unwrap();
        let err = client.run_task(&req).await.unwrap_err();
        assert_eq!(
            err.to_string(),
            "fleet pick: no available hosts in groups fast"
        );
        assert!(!probes.exists());

        // All hosts denying project returns PROJECT_DENIED.
        fs::write(
            &catalog,
            serde_json::to_string(&serde_json::json!([
                {"name":"w1","ssh":"w1","allowed_projects":[other_project],"capabilities":["group:fast"]}
            ]))
            .unwrap(),
        )
        .unwrap();
        let err = client.run_task(&req).await.unwrap_err();
        assert_eq!(err.to_string(), crate::hosts_config::PROJECT_DENIED);
        assert!(!probes.exists());
    }
}
