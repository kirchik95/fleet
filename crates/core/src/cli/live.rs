//! The real dashboard owns its catalog. All reads and actions use the same path.
use super::FleetClient;
use crate::hosts_config::{self, NEW_HOST_PROBE_SCRIPT};
use crate::monitor::Monitor;
use crate::workers::{executable, setting, user_path};
use crate::{HostConfig, HostProbeInfo};
use anyhow::{Context, Result, ensure};
use std::env;
use std::fs;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

fn import_once(source: &Path, directory: &Path) -> Result<PathBuf> {
    let destination = directory.join("hosts.json");
    ensure!(
        !directory.is_symlink() && !destination.is_symlink(),
        "Refusing a linked live catalog"
    );
    if destination.exists() {
        ensure!(destination.is_file(), "Invalid live catalog path");
        return Ok(destination);
    }
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(directory)?;
    if !source.exists() {
        // The user can add the first worker through Manage Machines.
        return Ok(destination);
    }
    let bytes = fs::read(source).with_context(|| format!("Cannot import {}", source.display()))?;
    serde_json::from_slice::<Vec<HostConfig>>(&bytes).context("Invalid source catalog")?;
    let mut tmp = tempfile::NamedTempFile::new_in(directory)?;
    tmp.write_all(&bytes)?;
    if let Err(e) = tmp.persist_noclobber(&destination)
        && (e.error.kind() != ErrorKind::AlreadyExists
            || destination.is_symlink()
            || !destination.is_file())
    {
        return Err(e.error).context("Cannot import worker catalog");
    }
    Ok(destination)
}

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
        let binary = bundled_worker_cli()?;
        let source = user_path(&home, "FLEET_CONFIG", ".config/fleet/hosts.json");
        let dir = home.join(".config/fleet-next-live");
        let catalog = import_once(&source, &dir)?;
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
            ("FLEET_STATE_DIR".into(), utf8(&dir.join("state"))?),
        ];
        Ok(Self {
            monitor: Monitor::read_only(catalog, ssh.into(), rex),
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
    #[test]
    fn live_catalog_rejects_links_back_to_the_original() {
        let tmp = tempfile::tempdir().unwrap();
        let original = tmp.path().join("hosts.json");
        fs::write(&original, b"[]").unwrap();
        let dest = tmp.path().join("live");
        std::os::unix::fs::symlink(tmp.path(), &dest).unwrap();
        assert!(import_once(&original, &dest).is_err());
        let other = tmp.path().join("other");
        fs::create_dir(&other).unwrap();
        std::os::unix::fs::symlink(&original, other.join("hosts.json")).unwrap();
        assert!(import_once(&original, &other).is_err());
    }

    #[test]
    fn catalog_is_copied_once_and_edits_do_not_reach_fleet() {
        let tmp = tempfile::tempdir().unwrap();
        let original = tmp.path().join("original.json");
        let dest = tmp.path().join("live");
        let data = r#"[{"name":"first","extra":true},{"name":"second"}]"#;
        fs::write(&original, data).unwrap();
        let path = import_once(&original, &dest).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), data);
        hosts_config::remove_host_config_from(&path, "second").unwrap();
        assert_eq!(fs::read_to_string(&original).unwrap(), data);
        import_once(&original, &dest).unwrap();
        assert_eq!(
            hosts_config::load_host_configs_from(&path).unwrap().len(),
            1
        );
    }
}
