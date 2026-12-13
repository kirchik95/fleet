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
                    Arg::new("sha256")
                        .long("sha256")
                        .value_name("DIGEST")
                        .help("Check the local agent against this SHA-256 digest before transfer"),
                )
                .arg(
                    Arg::new("if-missing-at")
                        .long("if-missing-at")
                        .value_name("SSH_TARGET")
                        .help("Install only if the worker still has this SSH target and no agent"),
                )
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
        let target = args.get_one::<String>("if-missing-at");
        if let Some(expected) = target {
            ensure!(
                expected == &host.ssh && value(args, "worker") == host.name,
                "Worker changed. Check its SSH target again."
            );
        }
        let path = args
            .get_one::<PathBuf>("binary")
            .context("Missing binary")?;
        let binary = std::fs::read(path).with_context(|| format!("Read {}", path.display()))?;
        ensure!(!binary.is_empty(), "Empty worker binary");
        let digest = crate::transfer::hex(Sha256::digest(&binary));
        if let Some(expected) = args.get_one::<String>("sha256") {
            ensure!(
                digest.eq_ignore_ascii_case(expected),
                "Local agent checksum mismatch"
            );
        }
        let script = include_str!("worker/install-agent.sh")
            .replace("@@new_only@@", if target.is_some() { "1" } else { "0" })
            .replace("@@sha256@@", &digest)
            .replace("@@version@@", env!("CARGO_PKG_VERSION"));
        checked(capture(c.ssh(&host, &script)?, Some(&binary), 90).await?)?
    } else {
        let script = format!(
            r#"bin="$HOME/.local/share/fleet/agent/fleet-agent"
if [ ! -x "$bin" ]; then
    if [ {} = status ]; then
        case "$(uname -sm)" in
            'Linux x86_64') platform=linux-x86_64 ;;
            'Darwin arm64') platform=macos-arm64 ;;
            *) platform=unsupported ;;
        esac
        printf '{{"installed":false,"running":false,"enabled":false,"platform":"%s"}}\n' "$platform"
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
    if info["installed"] == false {
        info["ssh"] = host.ssh.clone().into();
    }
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
