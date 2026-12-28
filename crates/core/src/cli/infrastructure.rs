use super::FleetClient;
use crate::policy::{Mode, Settings};
use anyhow::{Result, ensure};
use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
pub struct Cache {
    pub name: String,
    pub bytes: u64,
    pub token: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Storage {
    pub host: String,
    pub ssh: String,
    pub idle: bool,
    pub days: u16,
    pub copies: u64,
    pub bytes: u64,
    pub caches: Vec<Cache>,
}

#[derive(Clone, Debug)]
pub enum DiskAction {
    Inspect,
    Sweep(u16),
    Clear(Cache),
}

#[derive(Deserialize)]
struct Report {
    settings: Settings,
}

fn edits(current: &Settings, next: &Settings, minutes: Option<u32>) -> Vec<String> {
    let mut args = vec![
        "policy".into(),
        current.name.clone(),
        "--json".into(),
        "--revision".into(),
        current.revision.clone(),
    ];
    let mut put = |flag: &str, value: String| {
        args.push(flag.into());
        args.push(value);
    };
    let (a, b) = (&current.policy, &next.policy);
    if current.allowed_projects != next.allowed_projects {
        match next.allowed_projects.as_deref() {
            None => put("--projects", "all".into()),
            Some([]) => put("--projects", "none".into()),
            Some(paths) => {
                for dir in paths {
                    put("--allow-project", dir.display().to_string());
                }
            }
        }
    }
    if b.mode != a.mode || b.until != a.until || minutes.is_some() {
        put(
            "--mode",
            match b.mode {
                Mode::Active => "active",
                Mode::Drain => "drain",
                Mode::Maintenance => "maintenance",
                Mode::Off => "off",
            }
            .into(),
        );
        if let Some(duration) = minutes {
            put("--minutes", duration.to_string());
        }
    }
    if a.hours != b.hours {
        put("--hours", b.hours.clone().unwrap_or_else(|| "off".into()));
    }
    if a.cleanup_days != b.cleanup_days || a.cleanup_target != b.cleanup_target {
        put("--cleanup-days", b.cleanup_days.unwrap_or(0).to_string());
    }
    if current.max_jobs != next.max_jobs {
        put("--slots", next.max_jobs.to_string());
    }
    if a.cpu_limit != b.cpu_limit {
        put("--cpu", b.cpu_limit.unwrap_or(0).to_string());
    }
    if current.min_free_disk_gb != next.min_free_disk_gb {
        put("--disk", next.min_free_disk_gb.to_string());
    }
    if current.min_free_ram_gb != next.min_free_ram_gb {
        put("--ram", next.min_free_ram_gb.to_string());
    }
    if a.enforce_limits != b.enforce_limits
        || current.min_free_disk_gb != next.min_free_disk_gb
        || current.min_free_ram_gb != next.min_free_ram_gb
    {
        put(
            "--limits",
            if b.enforce_limits { "strict" } else { "normal" }.into(),
        );
    }
    args
}

impl FleetClient {
    pub async fn worker_settings(
        &self,
        name: &str,
        change: Option<(&Settings, &Settings, Option<u32>)>,
    ) -> Result<Settings> {
        ensure!(!self.is_demo(), "Requires live workers");
        crate::hosts_config::validate_host_name(name)?;
        let args = if let Some((before, after, minutes)) = change {
            ensure!(
                name == before.name && name == after.name && before.ssh == after.ssh,
                "Unexpected target"
            );
            edits(before, after, minutes)
        } else {
            vec!["policy".into(), name.into(), "--json".into()]
        };
        let r: Report = self.request_json(&args).await?;
        ensure!(r.settings.name == name, "Unexpected target");
        Ok(r.settings)
    }

    pub async fn login_item(&self, enable: Option<bool>) -> Result<bool> {
        ensure!(!self.is_demo(), "Requires live workers");
        let action = match enable {
            None => "status",
            Some(true) => "enable",
            Some(false) => "disable",
        };
        let row: serde_json::Value = self
            .request_json(&["autostart".into(), action.into(), "--json".into()])
            .await?;
        ensure!(
            row["ok"] == true && row["supported"] == true,
            "Login monitoring is unavailable"
        );
        Ok(row["enabled"] == true)
    }

    pub async fn storage(&self, name: &str, ssh: &str, action: DiskAction) -> Result<Storage> {
        ensure!(!self.is_demo(), "Requires live workers");
        crate::hosts_config::validate_host_name(name)?;
        let inspect = vec![
            "storage".into(),
            name.into(),
            "--json".into(),
            "--at".into(),
            ssh.into(),
        ];
        let change = match action {
            DiskAction::Inspect => None,
            DiskAction::Sweep(n) => Some(vec!["--sweep".into(), "--days".into(), n.to_string()]),
            DiskAction::Clear(cache) => Some(vec![
                "--clear-cache".into(),
                cache.name,
                "--token".into(),
                cache.token,
            ]),
        };
        if let Some(args) = change {
            let reply: serde_json::Value =
                self.request_json(&[inspect.clone(), args].concat()).await?;
            ensure!(
                reply["ok"] == true && reply["host"] == name && reply["ssh"] == ssh,
                "Could not confirm cleanup"
            );
        }
        let report: Storage = self.request_json(&inspect).await?;
        ensure!(report.host == name && report.ssh == ssh, "Worker changed");
        Ok(report)
    }
}
