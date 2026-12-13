use super::FleetClient;
use anyhow::{Result, ensure};
use serde::Deserialize;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AgentAction {
    Status,
    Start,
    Stop,
    Restart,
}

#[derive(Deserialize, Debug)]
pub struct AgentStatus {
    pub host: String,
    pub installed: bool,
    pub installed_version: Option<String>,
    pub running: bool,
    pub enabled: bool,
    pub version: Option<String>,
    pub subscribers: Option<u64>,
    pub pid: Option<u32>,
}

impl FleetClient {
    /// Only explicit actions on existing installations. Monitoring never installs an agent.
    pub async fn agent(&self, name: &str, action: AgentAction) -> Result<AgentStatus> {
        ensure!(!self.is_demo(), "The simulator cannot manage agents");
        crate::hosts_config::validate_host_name(name)?;
        let verb = match action {
            AgentAction::Status => "status",
            AgentAction::Start => "start",
            AgentAction::Stop => "stop",
            AgentAction::Restart => "restart",
        };
        let reply: AgentStatus = self
            .request_json(&["agent".into(), verb.into(), name.into(), "--json".into()])
            .await?;
        ensure!(reply.host == name, "Unexpected worker in agent response");
        Ok(reply)
    }
}
