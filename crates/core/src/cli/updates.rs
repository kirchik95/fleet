use super::FleetClient;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WorkerUpdate {
    pub name: String,
    pub target: String,
    pub installed: Option<String>,
    pub running: bool,
    pub platform: Option<String>,
    pub error: Option<String>,
    pub upgrade: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdatePlan {
    pub current: String,
    pub latest: String,
    pub available: bool,
    pub plan: String,
    pub client_plan: String,
    pub scope: String,
    pub agents: Vec<WorkerUpdate>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateResult {
    pub version: String,
    pub client_changed: bool,
    pub updated: Vec<String>,
    pub failed: Vec<String>,
}

impl UpdatePlan {
    pub fn permits_background(&self, scope: &str, hosts: &[crate::HostStatus]) -> bool {
        !scope.is_empty()
            && self.scope == scope
            && !self.agents.is_empty()
            && (self.available || self.agents.iter().any(|a| a.upgrade))
            && self.agents.len() == hosts.len()
            && self.agents.iter().all(|a| {
                a.error.is_none()
                    && hosts.iter().any(|h| {
                        h.name == a.name
                            && h.ssh == a.target
                            && h.reachable
                            && h.occupied_slots() == 0
                            && h.exclusive_lock.is_none()
                    })
            })
    }
}

pub enum UpdateOutcome {
    Installed(UpdateResult),
    Ready(PreparedUpdate),
}

/// Cancelling a prepared update closes its input pipe without granting permission.
pub struct PreparedUpdate {
    input: std::process::ChildStdin,
}

impl PreparedUpdate {
    pub fn confirm(mut self) -> Result<()> {
        self.input.write_all(b"confirm\n")?;
        Ok(())
    }
}

impl FleetClient {
    pub async fn check_updates(&self, agents: bool) -> Result<UpdatePlan> {
        ensure!(!self.is_demo(), "Preview cannot check releases");
        let mut args = vec!["update".into(), "--json".into()];
        if agents {
            args.push("--agents".into());
        }
        self.request_json(&args).await
    }

    /// Keep a private pipe open until preparation succeeds. Only the desktop
    /// process may agree to a handoff, and it exits only after the ready line.
    pub fn apply_update(
        &self,
        plan: &UpdatePlan,
        agents: bool,
        background: bool,
    ) -> Result<UpdateOutcome> {
        ensure!(!self.is_demo(), "Preview cannot install releases");
        let mut cmd = self.fleet_cmd().into_std();
        let expected = if agents {
            &plan.plan
        } else {
            &plan.client_plan
        };
        cmd.args(["update", "--json", "--apply", "--plan", expected]);
        if agents {
            cmd.arg("--agents");
        }
        if background {
            ensure!(
                agents && !plan.scope.is_empty(),
                "Missing background update approval"
            );
            cmd.arg("--when-idle");
        }
        if !plan.available {
            let out = cmd.output()?;
            let value: serde_json::Value = serde_json::from_slice(&out.stdout)?;
            ensure!(
                out.status.success() || value["failed"].as_array().is_some_and(|v| !v.is_empty()),
                "{}",
                value["error"].as_str().unwrap_or("Update failed")
            );
            return Ok(UpdateOutcome::Installed(serde_json::from_value(value)?));
        }
        let mut child = cmd
            .arg("--handoff")
            .stdin(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .process_group(0)
            .spawn()?;
        let mut line = String::new();
        BufReader::new(child.stdout.take().context("Missing updater output")?)
            .read_line(&mut line)?;
        if line.trim() != "FLEET_READY" {
            let _ = child.wait();
            let reply = serde_json::from_str::<serde_json::Value>(&line).unwrap_or_default();
            bail!(
                "{}",
                reply["error"]
                    .as_str()
                    .unwrap_or("Updater exited before preparation")
            );
        }
        let input = child.stdin.take().context("Missing updater input")?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(UpdateOutcome::Ready(PreparedUpdate { input }))
    }

    pub fn previous_update(&self) -> Option<UpdateResult> {
        if self.is_demo() {
            return None;
        }
        let state = self
            .extra_env
            .iter()
            .find(|(k, _)| k == "FLEET_STATE_DIR")?;
        let path = std::path::Path::new(&state.1).join("last-update.json");
        serde_json::from_slice(&std::fs::read(path).ok()?).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn background_updates_need_consent_and_the_same_idle_machines() {
        let plan = UpdatePlan {
            available: true,
            scope: "approved".into(),
            agents: vec![WorkerUpdate {
                name: "one".into(),
                target: "worker".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut h = crate::HostStatus {
            name: "one".into(),
            ssh: "worker".into(),
            reachable: true,
            ..Default::default()
        };
        let allowed =
            |s: &str, h: &crate::HostStatus| plan.permits_background(s, std::slice::from_ref(h));
        assert!(!allowed("", &h));
        assert!(!allowed("other", &h));
        assert!(!plan.permits_background("approved", &[]));
        assert!(allowed("approved", &h));
        h.exclusive_lock = Some(serde_json::json!({"owner":"other"}));
        assert!(!allowed("approved", &h));
        h.exclusive_lock = None;
        h.starting_jobs = 1;
        assert!(!allowed("approved", &h));
        h.starting_jobs = 0;
        h.reachable = false;
        assert!(!allowed("approved", &h));
        h.reachable = true;
        h.ssh = "other".into();
        assert!(!allowed("approved", &h));
    }
}
