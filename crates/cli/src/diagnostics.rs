//! Explicit, targeted checks. A repair is a separate, target-bound invocation.
use crate::client::{Client, Writer, capture, checked, value};
use anyhow::{Result, bail, ensure};
use clap::{Arg, Command};
use fleet_core::{HostConfig, Language, cli::Diagnostics, ssh_failure::SshFailure};
use std::time::Instant;

pub fn command() -> Command {
    Command::new("diagnose")
        .about("Check one worker and its monitoring connection")
        .arg(Arg::new("worker").required(true))
        .arg(
            Arg::new("start-docker-at")
                .long("start-docker-at")
                .value_name("SSH_TARGET")
                .help("Explicitly request a Docker start at this exact configured SSH target"),
        )
}
const HOST: &str = r#"
export PATH="/opt/homebrew/bin:/usr/local/bin:$HOME/.local/bin:$PATH"
echo "platform=$(uname -sm)"
df -Pk "$HOME" 2>/dev/null | awk 'NR==2{print "free=" $4}'
if command -v rsync >/dev/null 2>&1; then echo rsync=yes; fi
if command -v docker >/dev/null 2>&1; then echo docker=yes; fi
bin="$HOME/.local/share/fleet/agent/fleet-agent"
if [ -x "$bin" ]; then
  printf 'agent='
  "$bin" status 2>/dev/null || echo invalid
else echo agent=missing; fi
"#;
const DOCKER: &str = r#"export PATH="/opt/homebrew/bin:/usr/local/bin:$HOME/.local/bin:$PATH"
docker info >/dev/null 2>&1"#;

fn start_command(h: &HostConfig) -> Option<&'static str> {
    match h.docker.as_str() {
        "colima" => Some("colima start"),
        "docker-desktop" if h.os.eq_ignore_ascii_case("macos") => {
            Some("/usr/bin/open -g -a Docker")
        }
        "native" if h.os.eq_ignore_ascii_case("linux") => {
            Some("systemctl --no-ask-password start docker.service")
        }
        _ => None,
    }
}

fn parse(d: &mut Diagnostics, raw: &str) {
    let field = |key: &str| raw.lines().find_map(|s| s.strip_prefix(key));
    d.platform = field("platform=").map(str::to_owned);
    d.remote_rsync = field("rsync=") == Some("yes");
    d.free_gb = field("free=")
        .and_then(|v| v.parse::<u64>().ok())
        .map(|kb| kb as f64 / 1048576.);
    let agent = field("agent=").unwrap_or("");
    if agent != "missing" {
        match serde_json::from_str::<serde_json::Value>(agent) {
            Ok(v) if v["installed"] == true => {
                d.agent = v["installed_version"].as_str().map(str::to_owned);
                d.running_version = v["version"].as_str().map(str::to_owned);
                d.agent_running = v["running"] == true;
                d.compatible = Some(
                    d.agent.as_deref() == Some(&d.expected)
                        && (!d.agent_running || d.running_version.as_deref() == Some(&d.expected))
                        && d.daemon.as_ref().is_none_or(|v| v == &d.expected),
                );
            }
            _ => d.agent_error = Some("Invalid agent status".into()),
        }
    }
}

async fn inspect(c: &Client<'_>, h: &HostConfig) -> Diagnostics {
    let mut d = Diagnostics {
        host: h.name.clone(),
        ssh: h.ssh.clone(),
        threshold_gb: h.min_free_disk_gb.max(1.),
        expected: env!("CARGO_PKG_VERSION").into(),
        ..Default::default()
    };
    if let Some(e) = c.endpoint() {
        match e.status().await {
            Ok(Some(s)) => {
                d.daemon = Some(s.version);
                if let Some(w) = s.workers.into_iter().find(|w| w.name == h.name) {
                    d.connected = w.connected;
                    d.channel_error = w.error;
                }
            }
            Err(err) => d.channel_error = Some(err.to_string()),
            _ => {}
        }
    }
    if let Some(rsync) = c.path("rsync-bin") {
        let mut cmd = tokio::process::Command::new(rsync);
        cmd.arg("--version");
        d.local_rsync = capture(cmd, None, 4)
            .await
            .is_ok_and(|o| o.status.success());
    }
    let started = Instant::now();
    match c.remote(h, HOST, 12).await.and_then(checked) {
        Err(err) => d.ssh_error = Some(err.to_string().chars().take(360).collect()),
        Ok(raw) => {
            d.ssh_ms = Some(started.elapsed().as_millis() as u64);
            parse(&mut d, &raw);
            if raw.lines().any(|l| l == "docker=yes") {
                let status = match c.remote(h, DOCKER, 8).await {
                    Ok(o) if o.status.success() => "running",
                    Ok(_) => "unavailable",
                    Err(_) => "unknown",
                };
                d.docker = Some(status.into());
                d.can_start_docker = status == "unavailable" && start_command(h).is_some();
            } else if !h.docker.is_empty() && h.docker != "none" {
                d.docker = Some("missing".into());
            }
        }
    }
    d
}

pub async fn show(c: &Client<'_>, out: Writer<'_>) -> Result<u8> {
    let name = value(c.a, "worker");
    let h = c.host(name)?;
    let mut d = inspect(c, &h).await;
    if let Some(target) = c.a.get_one::<String>("start-docker-at") {
        ensure!(
            name == h.name && *target == h.ssh,
            "Worker changed. Check its address again."
        );
        if d.can_start_docker
            && let Some(start) = start_command(&h)
        {
            let current = c.host(name)?;
            ensure!(
                current.name == h.name
                    && current.ssh == h.ssh
                    && start_command(&current) == Some(start),
                "Worker changed. Check its address again."
            );
            let cmd = format!(
                "export PATH=\"/opt/homebrew/bin:/usr/local/bin:$HOME/.local/bin:$PATH\"\n{start}"
            );
            checked(c.remote(&h, &cmd, 90).await?)?;
            d = inspect(c, &h).await;
        } else if d.docker.as_deref() != Some("running") {
            bail!("No confirmed Docker start action for this worker");
        }
    }
    let mut data = serde_json::to_value(&d)?;
    data["ok"] = true.into();
    let mut text = format!("{} · {}\n", h.name, h.ssh);
    if let Some(e) = &d.ssh_error {
        text.push_str(&format!("SSH failed: {e}"));
        if let Some(failure) = SshFailure::find(e) {
            text.push_str(&format!("\n{}", failure.advice(&h.ssh, Language::En)));
        }
    } else {
        let space = d
            .free_gb
            .map_or_else(|| "?".to_string(), |gb| format!("{gb:.1}"));
        text.push_str(&format!(
            "SSH {} ms · {}\nAgent {} · running {} · daemon {} · connected {}\n\
             Disk {space} GiB free · rsync local {} remote {} · Docker {}",
            d.ssh_ms.unwrap_or_default(),
            d.platform.as_deref().unwrap_or("?"),
            d.agent
                .as_deref()
                .or(d.agent_error.as_deref())
                .unwrap_or("missing"),
            d.agent_running,
            d.daemon.as_deref().unwrap_or("off"),
            d.connected,
            d.local_rsync,
            d.remote_rsync,
            d.docker.as_deref().unwrap_or("not configured"),
        ));
    }
    if let Some(e) = &d.channel_error {
        text.push_str(&format!("\nChannel error: {e}"));
    }
    c.emit(out, &data, text)?;
    Ok(0)
}
