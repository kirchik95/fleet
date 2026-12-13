use super::FleetClient;
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::path::PathBuf;

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum AgentAction {
    Status,
    Install(AgentInstall),
    Start,
    Stop,
    Restart,
}

/// Built from a fresh status response and the app's own distribution, never a path
/// supplied by the worker. The CLI checks the target again before sending bytes.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct AgentInstall {
    host: String,
    ssh: String,
    platform: &'static str,
    digest: String,
}

impl AgentInstall {
    pub fn from_manifest(status: &AgentStatus, manifest: &str) -> Option<Self> {
        if status.installed || status.running {
            return None;
        }
        let platform = match status.platform.as_deref()? {
            "macos-arm64" => "macos-arm64",
            "linux-x86_64" => "linux-x86_64",
            _ => return None,
        };
        let ssh = status.ssh.as_ref()?;
        crate::hosts_config::validate_ssh_target(ssh).ok()?;
        let suffix = format!("  {platform}/fleet-agent");
        let digest = manifest
            .lines()
            .find_map(|line| line.strip_suffix(&suffix))?;
        if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        Some(Self {
            host: status.host.clone(),
            ssh: ssh.clone(),
            platform,
            digest: digest.to_owned(),
        })
    }

    pub fn target(&self) -> &str {
        &self.ssh
    }

    pub fn platform(&self) -> &str {
        self.platform
    }
}

#[derive(Default, Deserialize, Debug)]
pub struct AgentStatus {
    pub host: String,
    pub installed: bool,
    pub installed_version: Option<String>,
    pub running: bool,
    pub enabled: bool,
    pub version: Option<String>,
    pub subscribers: Option<u64>,
    pub pid: Option<u32>,
    pub ssh: Option<String>,
    pub platform: Option<String>,
    #[serde(skip)]
    pub installer: Option<AgentInstall>,
}

impl FleetClient {
    fn agent_binary(&self, platform: &str) -> Option<PathBuf> {
        let agents = self.fleet_bin.parent()?.join("agents");
        let dir = agents.join(platform);
        let bin = dir.join("fleet-agent");
        (!agents.is_symlink() && !dir.is_symlink() && !bin.is_symlink() && bin.is_file())
            .then_some(bin)
    }

    fn installer(&self, status: &AgentStatus) -> Option<AgentInstall> {
        if status.installed || self.is_demo() {
            return None;
        }
        let sums = self.fleet_bin.parent()?.join("agents/SHA256SUMS");
        let manifest = std::fs::read_to_string(sums).ok()?;
        let plan = AgentInstall::from_manifest(status, &manifest)?;
        self.agent_binary(plan.platform)?;
        Some(plan)
    }

    pub async fn agent(&self, name: &str, action: AgentAction) -> Result<AgentStatus> {
        ensure!(!self.is_demo(), "The simulator cannot manage agents");
        crate::hosts_config::validate_host_name(name)?;
        let verb = match action {
            AgentAction::Status => "status",
            AgentAction::Install(_) => "install",
            AgentAction::Start => "start",
            AgentAction::Stop => "stop",
            AgentAction::Restart => "restart",
        };
        let mut args = vec!["agent".into(), verb.into(), name.into(), "--json".into()];
        if let AgentAction::Install(plan) = action {
            ensure!(plan.host == name, "Worker changed. Check its status again.");
            let binary = self
                .agent_binary(plan.platform)
                .context("Missing bundled agent")?;
            args.extend([
                "--binary".into(),
                binary.to_str().context("Expected UTF-8 path")?.to_owned(),
                "--if-missing-at".into(),
                plan.ssh,
                "--sha256".into(),
                plan.digest,
            ]);
        }
        let mut reply: AgentStatus = self.request_json(&args).await?;
        ensure!(reply.host == name, "Unexpected worker in agent response");
        if verb == "install" {
            ensure!(
                reply.installed
                    && reply.installed_version.as_deref() == Some(env!("CARGO_PKG_VERSION")),
                "Agent installation not confirmed"
            );
        }
        reply.installer = self.installer(&reply);
        Ok(reply)
    }
}
