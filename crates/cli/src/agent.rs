//! Explicit worker administration. Never deploy a binary during discovery or monitoring.
use crate::client::{Client, Writer, capture, checked, quote, value};
use anyhow::{Context, Result, ensure};
use clap::{Arg, Command, value_parser};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::PathBuf;

pub fn command() -> Command {
    let host = Arg::new("worker")
        .required(true)
        .help("One worker from the catalog");
    let mut cmd = Command::new("agent")
        .about("Manage the worker's Rust agent over SSH")
        .subcommand_required(true)
        .subcommand(
            Command::new("install")
                .about("Verify and install a worker binary without enabling monitoring")
                .arg(host.clone())
                .arg(
                    Arg::new("binary")
                        .long("binary")
                        .required(true)
                        .value_parser(value_parser!(PathBuf))
                        .help("Local fleet-agent binary built for the worker"),
                ),
        );
    for (name, help) in [
        ("start", "Enable and start the worker monitor"),
        ("status", "Inspect a worker without starting anything"),
        (
            "stop",
            "Disable and stop the worker monitor without stopping jobs",
        ),
        (
            "restart",
            "Start the installed version and reconnect subscribers",
        ),
    ] {
        cmd = cmd.subcommand(Command::new(name).about(help).arg(host.clone()));
    }
    cmd
}

pub async fn dispatch(c: &Client<'_>, out: Writer<'_>) -> Result<u8> {
    let (action, args) = c.a.subcommand().context("Missing agent operation")?;
    let host = c.host(value(args, "worker"))?;
    let raw = if action == "install" {
        let path = args
            .get_one::<PathBuf>("binary")
            .context("Missing binary")?;
        let binary = std::fs::read(path).with_context(|| format!("Read {}", path.display()))?;
        ensure!(!binary.is_empty(), "Empty worker binary");
        let script = include_str!("worker/install-agent.sh")
            .replace("@@sha256@@", &crate::transfer::hex(Sha256::digest(&binary)))
            .replace("@@version@@", env!("CARGO_PKG_VERSION"));
        checked(capture(c.ssh(&host, &script)?, Some(&binary), 90).await?)?
    } else {
        let script = format!(
            r#"bin="$HOME/.local/share/fleet/agent/fleet-agent"
if [ ! -x "$bin" ]; then
    if [ {} = status ]; then
        echo '{{"installed":false,"running":false,"enabled":false}}'
        exit 0
    fi
    echo "Install fleet-agent on this worker first" >&2
    exit 1
fi
exec "$bin" {}"#,
            quote(action),
            quote(action)
        );
        checked(c.remote(&host, &script, 15).await?)?
    };
    let mut info: Value = serde_json::from_str(&raw).context("Invalid agent response")?;
    ensure!(
        info["running"].is_boolean() && info["installed"].is_boolean(),
        "Missing agent state"
    );
    info["host"] = host.name.clone().into();
    info["ok"] = true.into();
    let state = if info["running"] == true {
        "running"
    } else if info["installed"] == false {
        "not installed"
    } else if info["enabled"] == true {
        "waiting for a connection"
    } else {
        "stopped"
    };
    c.emit(
        out,
        &info,
        format!(
            "{}  agent {}  {}  PID {}  subscribers {}",
            host.name,
            info["installed_version"].as_str().unwrap_or("-"),
            state,
            info["pid"]
                .as_u64()
                .map(|n| n.to_string())
                .unwrap_or_else(|| "-".into()),
            info["subscribers"].as_u64().unwrap_or(0)
        ),
    )?;
    Ok(0)
}

/// A stopped monitor still provides local job helpers. There is no job RPC on its socket.
fn helper(name: &str, fallback: &str) -> String {
    format!(
        r#"fl_{name}() {{
  if [ -x "$HOME/.local/share/fleet/agent/fleet-agent" ]; then
    "$HOME/.local/share/fleet/agent/fleet-agent" {name} "$@"
  else
    /bin/bash -c {} fleet-{name} "$@"
  fi
}}
"#,
        quote(fallback)
    )
}

pub fn supervise() -> String {
    helper("supervise", include_str!("worker/supervise.sh"))
}
pub fn artifacts() -> String {
    helper("artifacts", include_str!("worker/artifacts.sh"))
}
