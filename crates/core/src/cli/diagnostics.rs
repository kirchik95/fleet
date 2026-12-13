use super::FleetClient;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Diagnostics {
    pub host: String,
    pub ssh: String,
    pub ssh_ms: Option<u64>,
    pub ssh_error: Option<String>,
    pub agent: Option<String>,
    pub agent_running: bool,
    pub agent_error: Option<String>,
    pub running_version: Option<String>,
    pub daemon: Option<String>,
    pub connected: bool,
    pub channel_error: Option<String>,
    pub free_gb: Option<f64>,
    pub threshold_gb: f64,
    pub local_rsync: bool,
    pub remote_rsync: bool,
    pub docker: Option<String>,
    pub can_start_docker: bool,
    pub compatible: Option<bool>,
    pub platform: Option<String>,
    pub expected: String,
}

impl FleetClient {
    pub async fn diagnose(&self, name: &str, start_at: Option<&str>) -> Result<Diagnostics> {
        ensure!(!self.is_demo(), "Diagnostics require live workers");
        crate::hosts_config::validate_host_name(name)?;
        let mut args = vec!["diagnose".to_owned(), name.to_owned(), "--json".to_owned()];
        if let Some(target) = start_at {
            args.extend(["--start-docker-at".into(), target.into()]);
        }
        let info: Diagnostics = self.request_json(&args).await?;
        ensure!(info.host == name, "Unexpected worker");
        Ok(info)
    }
}
