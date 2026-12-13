use super::release::{payload, version};
use crate::client::{Client, capture, checked};
use anyhow::{Context, Result, ensure};
use fleet_core::{HostConfig, cli::WorkerUpdate};
use sha2::{Digest, Sha256};
use std::path::Path;

const INSPECT: &str = r#"bin="$HOME/.local/share/fleet/agent/fleet-agent"
if [ ! -x "$bin" ]; then echo missing; exit 0; fi
case "$(uname -sm)" in
  'Linux x86_64') echo linux-x86_64;;
  'Darwin arm64') echo macos-arm64;;
  *) echo unsupported;;
esac
exec "$bin" status"#;

/// Limit SSH fan-out and preserve catalog order for a stable update plan.
pub async fn inspect_all(c: &Client<'_>, latest: &str) -> Result<Vec<WorkerUpdate>> {
    let hosts = c.hosts(&[])?;
    let mut replies = Vec::with_capacity(hosts.len());
    for batch in hosts.chunks(8) {
        let mut pending = Vec::with_capacity(batch.len());
        for host in batch {
            // Do not probe a disabled machine during a scheduled update check.
            let disabled = host.fleet_policy.current_mode() == fleet_core::policy::Mode::Off;
            let cmd = c.ssh(host, INSPECT)?;
            pending.push(tokio::spawn(async move {
                ensure!(!disabled, "Worker disabled in settings");
                capture(cmd, None, 10).await.and_then(checked)
            }));
        }
        for (host, reply) in batch.iter().zip(pending) {
            replies.push(parse(host, latest, reply.await?));
        }
    }
    Ok(replies)
}

fn parse(host: &HostConfig, latest: &str, response: Result<String>) -> WorkerUpdate {
    let mut row = WorkerUpdate {
        name: host.name.clone(),
        target: host.ssh.clone(),
        ..Default::default()
    };
    let result: Result<()> = response.and_then(|data| {
        if data == "missing" {
            return Ok(());
        }
        let (platform, info) = data
            .split_once('\n')
            .context("Expected agent platform and status")?;
        ensure!(
            matches!(platform, "linux-x86_64" | "macos-arm64"),
            "Unsupported platform"
        );
        let s: serde_json::Value = serde_json::from_str(info)?;
        let current = s["installed_version"].as_str().context("Missing version")?;
        row.platform = Some(platform.into());
        row.running = s["running"].as_bool().context("Missing status")?;
        row.installed = Some(current.into());
        row.upgrade = version(current)? < version(latest)?;
        Ok(())
    });
    if let Err(e) = result {
        row.error = Some(e.to_string().chars().take(240).collect());
    }
    row
}

fn worker_script(digest: &str, old: &str, next: &str) -> String {
    include_str!("../worker/update-agent.sh")
        .replace("@@digest@@", digest)
        .replace("@@old@@", old)
        .replace("@@next@@", next)
}

pub async fn apply(c: &Client<'_>, agent: &WorkerUpdate, dir: &Path, next: &str) -> Result<()> {
    let old = agent.installed.as_deref().context("No agent installed")?;
    ensure!(version(old)? < version(next)?, "No upgrade available");
    let host = c.host(&agent.name)?;
    ensure!(
        agent.name == host.name && agent.target == host.ssh,
        "Worker changed, check again"
    );
    let platform = agent
        .platform
        .as_deref()
        .context("Missing worker platform")?;
    ensure!(
        matches!(platform, "linux-x86_64" | "macos-arm64"),
        "Unsupported platform"
    );
    let bin = payload(&dir.join("dist/agents"), &format!("{platform}/fleet-agent"))?;
    let digest = crate::transfer::hex(Sha256::digest(&bin));
    let script = worker_script(&digest, old, next);
    let response = checked(capture(c.ssh(&host, &script)?, Some(&bin), 120).await?)?;
    let s: serde_json::Value = serde_json::from_str(&response)?;
    ensure!(
        s["installed_version"] == next && (s["running"] != true || s["version"] == next),
        "Could not confirm installed version"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        io::Write,
        os::unix::fs::PermissionsExt,
        process::{Command, Stdio},
    };

    #[test]
    fn missing_unreachable_and_newer_workers_are_never_upgraded() {
        let h = HostConfig {
            name: "one".into(),
            ssh: "worker".into(),
            ..Default::default()
        };
        let missing = parse(&h, "0.7.0", Ok("missing".into()));
        assert!(!missing.upgrade && missing.installed.is_none() && missing.error.is_none());
        let lost = parse(&h, "0.7.0", Err(anyhow::anyhow!("offline")));
        assert!(!lost.upgrade && lost.error.is_some());
        for (v, upgrade) in [("0.6.1", true), ("0.7.0", false), ("0.10.0", false)] {
            let info = serde_json::json!({"installed_version":v,"running":false});
            let status = parse(&h, "0.7.0", Ok(format!("linux-x86_64\n{info}")));
            assert_eq!(status.upgrade, upgrade);
            assert!(!status.running);
        }
    }

    #[test]
    fn verify_before_switch_and_restore_on_restart_failure() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(".local/share/fleet/agent");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("managed-v1"), "").unwrap();
        let bin = dir.join("fleet-agent");
        let old = r#"#!/bin/sh
case "$1" in
  --version) echo 'fleet-agent 0.6.0';;
  status) if [ -f "$HOME/stopped" ]; then echo '{"running":false}'; else echo '{"running":true}'; fi;;
  restart) touch "$HOME/restored";;
esac
"#;
        fs::write(&bin, old).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
        let next = r#"#!/bin/sh
case "$1" in
  protocol) echo 1;;
  --version) echo 'fleet-agent 0.7.0';;
  restart) exit 3;;
  status) echo '{"running":false,"installed_version":"0.7.0"}';;
esac
"#;
        let digest = crate::transfer::hex(Sha256::digest(next.as_bytes()));
        let install = |content: &str| {
            let mut child = Command::new("/bin/sh")
                .arg("-c")
                .arg(worker_script(&digest, "0.6.0", "0.7.0"))
                .env_clear()
                .env("HOME", home.path())
                .env("PATH", "/usr/bin:/bin")
                .stdin(Stdio::piped())
                .stderr(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(content.as_bytes())
                .unwrap();
            child.wait_with_output().unwrap()
        };
        let invalid = install("invalid");
        assert!(!invalid.status.success());
        assert!(String::from_utf8_lossy(&invalid.stderr).contains("checksum mismatch"));
        assert_eq!(fs::read_to_string(&bin).unwrap(), old);
        assert!(!install(next).status.success());
        assert_eq!(fs::read_to_string(&bin).unwrap(), old);
        assert!(home.path().join("restored").exists());
        fs::write(home.path().join("stopped"), "").unwrap();
        let result = install(next);
        assert!(result.status.success(), "{result:?}");
        assert_eq!(fs::read_to_string(bin).unwrap(), next);
    }
}
