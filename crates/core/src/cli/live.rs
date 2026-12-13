//! The dashboard and fleet command read the same worker catalog and job index.
use super::FleetClient;
use crate::hosts_config::{self, NEW_HOST_PROBE_SCRIPT};
use crate::monitor::Monitor;
use crate::workers::{WorkerPaths, executable, setting};
use crate::{HostConfig, HostProbeInfo};
use anyhow::{Context, Result, ensure};
use std::env;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

fn bundled_worker_cli() -> Result<PathBuf> {
    let exe = env::current_exe()?;
    let dir = exe.parent().context("Missing application directory")?;
    let cli = if dir.ends_with("Contents/MacOS") {
        dir.with_file_name("Resources").join("cli/fleet")
    } else {
        dir.join("fleet")
    };
    ensure!(
        cli.is_file() && !cli.is_symlink(),
        "Missing bundled Rust worker CLI"
    );
    Ok(cli)
}

impl FleetClient {
    pub fn live() -> Result<Self> {
        let home = PathBuf::from(env::var_os("HOME").context("Missing HOME")?);
        ensure!(home.is_absolute(), "Fleet Live requires an absolute HOME");
        let paths = WorkerPaths::from_home(&home);
        Self::for_workers(&home, bundled_worker_cli()?, paths)
    }

    fn for_workers(home: &Path, binary: PathBuf, paths: WorkerPaths) -> Result<Self> {
        let WorkerPaths { catalog, state } = paths;
        let rex_dir = home.join("Library/Application Support/com.superlogical.rex/RexServer/Versions/Current/Rex Server.app/Contents/MacOS");
        let mut paths = vec![
            home.join(".local/bin"),
            "/opt/homebrew/bin".into(),
            "/usr/local/bin".into(),
            rex_dir,
        ];
        paths.extend(
            env::split_paths(&env::var_os("PATH").unwrap_or_default()).filter(|p| p.is_absolute()),
        );
        paths.extend(env::split_paths("/usr/bin:/bin:/usr/sbin:/sbin"));
        let path = env::join_paths(paths)?;
        let ssh = setting("FLEET_SSH").unwrap_or_else(|| "/usr/bin/ssh".into());
        let rex = executable(&path, "rex");
        let utf8 = |p: &Path| p.to_str().context("Expected UTF-8 path").map(str::to_owned);
        let extra_env = vec![
            ("FLEET_CONFIG".into(), utf8(&catalog)?),
            ("FLEET_SSH".into(), ssh.clone()),
            ("FLEET_STATE_DIR".into(), utf8(&state)?),
        ];
        Ok(Self {
            monitor: Monitor::read_only(catalog, ssh.into(), rex).with_daemon(&state),
            fleet_bin: binary,
            enriched_path: path
                .into_string()
                .map_err(|_| anyhow::anyhow!("Invalid PATH"))?,
            extra_env,
        })
    }

    pub fn is_demo(&self) -> bool {
        self.monitor.is_demo()
    }

    pub fn daemon(&self) -> Option<&crate::monitor::daemon::Endpoint> {
        self.monitor.daemon()
    }

    pub fn catalog(&self) -> &Path {
        self.monitor.path()
    }

    pub fn available_aliases(&self, hosts: &[HostConfig]) -> Vec<String> {
        if self.is_demo() {
            hosts_config::list_available_ssh_aliases(hosts)
        } else {
            hosts_config::live_ssh_aliases(hosts)
        }
    }

    pub(super) async fn probe_ssh(&self, ssh: &Path, target: &str) -> Result<HostProbeInfo> {
        let script = format!("sh -c '{}'", NEW_HOST_PROBE_SCRIPT.replace('\'', "'\"'\"'"));
        let data = self
            .read_tool(
                ssh,
                &[
                    "-o",
                    "BatchMode=yes",
                    "-o",
                    "ConnectTimeout=5",
                    "--",
                    target,
                    &script,
                ],
            )
            .await?;
        hosts_config::parse_new_host_probe(&data)
    }

    pub(super) async fn read_tool(&self, program: &Path, args: &[&str]) -> Result<String> {
        let mut cmd = Command::new(program);
        cmd.env("PATH", &self.enriched_path)
            .args(args)
            .stdin(Stdio::null())
            .kill_on_drop(true);
        let out = tokio::time::timeout(Duration::from_secs(10), cmd.output())
            .await
            .context("Inspection timed out")??;
        ensure!(
            out.status.success(),
            "{} ({}): {}",
            program.display(),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn client(home: &Path) -> FleetClient {
        let paths = WorkerPaths {
            catalog: home.join("shared hosts.json"),
            state: home.join("shared state"),
        };
        FleetClient::for_workers(home, "/usr/bin/printenv".into(), paths).unwrap()
    }

    #[tokio::test]
    async fn dashboard_and_bundled_cli_share_both_paths() {
        let home = tempfile::tempdir().unwrap();
        let dashboard = client(home.path());
        let path = home.path().join("shared hosts.json");
        assert_eq!(dashboard.catalog(), path);
        let state = home.path().join("shared state");
        for (key, expected) in [("FLEET_CONFIG", path), ("FLEET_STATE_DIR", state)] {
            let value = dashboard.fleet_cmd().arg(key).output().await.unwrap();
            assert!(value.status.success());
            assert_eq!(
                String::from_utf8(value.stdout).unwrap(),
                format!("{}\n", expected.display())
            );
        }
        assert!(!home.path().join(".config/fleet-next-live").exists());
    }

    #[test]
    fn editor_and_monitor_see_each_others_changes_without_import() {
        let home = tempfile::tempdir().unwrap();
        let dashboard = client(home.path());
        let path = home.path().join("shared hosts.json");
        fs::write(
            &path,
            r#"[{"name":"first","extra":true},{"name":"second"}]"#,
        )
        .unwrap();
        assert_eq!(dashboard.monitor.hosts().unwrap().len(), 2);
        hosts_config::remove_host_config_from(dashboard.catalog(), "second").unwrap();
        let rows: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(rows, serde_json::json!([{"name":"first","extra":true}]));
        fs::write(path, r#"[{"name":"new-worker"}]"#).unwrap();
        assert_eq!(
            dashboard.monitor.hosts().unwrap()[0].config.name,
            "new-worker"
        );
    }
}
