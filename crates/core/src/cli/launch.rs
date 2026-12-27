use super::{FleetClient, RunTaskRequest, RunTaskResponse, SyncResponse};
use anyhow::{Context, Result, bail};
use serde::de::DeserializeOwned;

const CHOSEN_HOST: &str = "<selected-host>";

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
    fn build(req: &RunTaskRequest, resolved: Option<&str>) -> Self {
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
        let reservation = |args: &mut Vec<String>| {
            if req.exclusive {
                args.push("--exclusive".into());
            }
            for name in &req.locks {
                args.extend(["--lock".into(), name.clone()]);
            }
        };
        let pick = needs_pick.then(|| {
            let mut args = vec!["pick".into(), "--json".into()];
            if req.fast_single {
                args.push("--fast-single".into());
            }
            reservation(&mut args);
            args
        });
        let sync = target.map(|dir| {
            vec![
                "sync".into(),
                dir.into(),
                format!("{host}:{cwd}"),
                "--json".into(),
            ]
        });
        let mut run = vec!["run".into(), "--host".into(), host.to_owned()];
        if let Some(dir) = local.filter(|_| cwd.is_empty()) {
            run.extend(["--sync".into(), dir.into()]);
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
        if host == "auto" && req.fast_single {
            run.push("--fast-single".into());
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

fn display_arg(value: &str) -> String {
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
    pub fn cli_preview(&self) -> String {
        self.preview_with("fleet-next")
    }

    fn preview_with(&self, program: &str) -> String {
        let mut plan = LaunchPlan::build(self, None);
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
        if self.is_demo() {
            return request.cli_preview();
        }
        let config = display_arg(&self.catalog().to_string_lossy());
        let cli = display_arg(&self.fleet_bin.to_string_lossy());
        request.preview_with(&format!("FLEET_CONFIG={config} {cli}"))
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
            bail!("fleet {action} failed ({}): {}", out.status, reason(&out));
        }
        serde_json::from_slice(&out.stdout)
            .with_context(|| format!("Invalid response from fleet {action}"))
    }

    pub async fn run_task(&self, req: &RunTaskRequest) -> Result<RunTaskResponse> {
        if req.cmd.trim().is_empty() {
            bail!("command is empty");
        }
        anyhow::ensure!(
            crate::monitor::valid_locks(&req.locks) && (!req.exclusive || req.locks.is_empty()),
            "Invalid resource locks or incompatible reservation"
        );
        // A demo launch uses the very same scoring as the preview. The simulator still
        // checks its lock and capacity again when admitting the job.
        let mut plan = LaunchPlan::build(req, None);
        if plan.pick.is_some() || (self.monitor.is_demo() && req.host.trim() == "auto") {
            let candidates = self.monitor.direct().snapshot(Default::default()).await?;
            let needs = crate::monitor::Requirements {
                fast_single: req.fast_single,
                exclusive: req.exclusive,
                locks: req.locks.clone(),
                ..Default::default()
            };
            let host = needs
                .pick(candidates.iter().map(|r| &r.host))
                .map_err(|why| anyhow::anyhow!("fleet pick: {why}"))?;
            plan = LaunchPlan::build(req, Some(&host.name));
        }
        if let Some(args) = &plan.sync {
            let sync: SyncResponse = self.request_json(args).await?;
            if !sync.ok {
                bail!("fleet sync: {}", sync.error.as_deref().unwrap_or("failed"));
            }
        }
        let result: RunTaskResponse = self.request_json(&plan.run).await?;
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
        #[derive(serde::Deserialize)]
        struct Count {
            ok: bool,
            count: usize,
        }
        let result: Count = self.request_json(&args).await?;
        if !result.ok || result.count != ids.len() {
            bail!("Incomplete container operation");
        }
        Ok(result.count)
    }

    pub async fn stop_containers(&self, ssh: &str, ids: &[String]) -> Result<usize> {
        self.container_action("stop", ssh, ids).await
    }

    pub async fn remove_containers(&self, ssh: &str, ids: &[String]) -> Result<usize> {
        self.container_action("remove", ssh, ids).await
    }
}
