//! Explicit lifecycle only. Normal CLI commands and installations never start a daemon.
use anyhow::{Context, Result, bail, ensure};
use clap::{ArgMatches, Command};
use fleet_core::monitor::{
    Monitor,
    daemon::{Endpoint, Status},
};
use serde::Serialize;
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use tokio::time::sleep;

pub fn command() -> Command {
    Command::new("daemon")
        .about("Share live SSH monitoring between Fleet clients")
        .subcommand_required(true)
        .subcommand(Command::new("start").about("Start the local monitor in the background"))
        .subcommand(Command::new("serve").about("Run in the foreground until stopped"))
        .subcommand(Command::new("status").about("Show connection health and snapshot age"))
        .subcommand(Command::new("events").about("Subscribe to worker changes until interrupted"))
        .subcommand(Command::new("stop").about("Stop monitoring without interrupting jobs"))
}

#[derive(Serialize)]
struct Report {
    ok: bool,
    running: bool,
    #[serde(flatten)]
    status: Option<Status>,
}

async fn start(endpoint: &Endpoint, monitor: &Monitor, cmd: &ArgMatches) -> Result<Status> {
    if let Some(status) = endpoint.status().await? {
        return Ok(status);
    }
    monitor.hosts()?;
    let mut launch = std::process::Command::new(std::env::current_exe()?);
    for key in ["config", "state-dir", "ssh"] {
        launch.arg(format!("--{key}")).arg(
            cmd.get_one::<PathBuf>(key)
                .context("Missing daemon setting")?,
        );
    }
    let mut child = launch
        .args(["daemon", "serve"])
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    for _ in 0..60 {
        sleep(Duration::from_millis(50)).await;
        if let Ok(Some(status)) = endpoint.status().await {
            return Ok(status);
        }
        if child.try_wait()?.is_some() {
            bail!("Daemon exited. Run fleet daemon serve to view the error");
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    bail!("Daemon did not start. Run fleet daemon serve to diagnose")
}

pub async fn dispatch(out: &mut impl Write, monitor: &Monitor, cmd: &ArgMatches) -> Result<u8> {
    let endpoint = monitor
        .daemon()
        .context("Monitoring requires the live Fleet CLI")?;
    let json = cmd.get_flag("json");
    let status = match cmd.subcommand_name() {
        Some("serve") => {
            tokio::select! {
                result=endpoint.serve(monitor)=>result?,
                _=crate::statistics::monitor_reports(monitor,endpoint)=>unreachable!(),
                _=crate::storage::scheduled(monitor,cmd)=>unreachable!(),
            }
            return Ok(0);
        }
        Some("start") => Some(start(endpoint, monitor, cmd).await?),
        Some("stop") => {
            if let Some(old) = endpoint.status().await? {
                let request = endpoint.stop(old.pid).await;
                if endpoint.status().await?.is_some() {
                    request?;
                }
                // Without a daemon the result of the request does not matter. Another command or
                // a signal can end the daemon first.
                for _ in 0..40 {
                    sleep(Duration::from_millis(50)).await;
                    if endpoint.status().await?.is_none_or(|s| s.pid != old.pid) {
                        break;
                    }
                }
                ensure!(endpoint.status().await?.is_none(), "Daemon still running");
            }
            None
        }
        Some("events") => {
            let mut events = endpoint
                .subscribe()
                .await
                .context("Start fleet daemon first")?;
            loop {
                let event = events.next().await?;
                if json {
                    writeln!(out, "{}", serde_json::to_string(&event)?)?;
                } else {
                    writeln!(
                        out,
                        "{} {}",
                        event.kind,
                        event.host.as_deref().unwrap_or("")
                    )?;
                }
                out.flush()?;
            }
        }
        _ => endpoint.status().await?,
    };
    if json {
        let report = Report {
            ok: true,
            running: status.is_some(),
            status,
        };
        writeln!(out, "{}", serde_json::to_string(&report)?)?;
    } else if let Some(status) = status {
        let n = status.workers.iter().filter(|w| w.connected).count();
        writeln!(
            out,
            "Fleet {} · PID {} · {n}/{} connected",
            status.version,
            status.pid,
            status.workers.len()
        )?;
        if let Some(error) = status.catalog_error {
            writeln!(out, "Catalog error: {error}")?;
        }
        for worker in status.workers {
            let state = if worker.rpc {
                "streaming + RPC"
            } else if worker.connected {
                "streaming"
            } else if worker.last_try_ms.is_some() {
                "unreachable"
            } else {
                "direct SSH fallback"
            };
            let age = worker
                .age_ms
                .map(|a| format!("{a} ms"))
                .unwrap_or_else(|| "—".into());
            writeln!(
                out,
                "{:<18} {:<20} age {:>9}  retries {}  {}",
                worker.name,
                state,
                age,
                worker.retries,
                worker
                    .agent_version
                    .map(|v| format!("agent {v}"))
                    .or(worker.error)
                    .unwrap_or_default()
            )?;
        }
    } else {
        writeln!(out, "Fleet daemon stopped. Using direct SSH.")?;
    }
    Ok(0)
}
