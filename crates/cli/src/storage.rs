//! Disk management is an explicit SSH operation, never a request on the monitor socket.
use crate::client::{Client, Writer, checked, quote, value};
use anyhow::{Result, ensure};
use clap::{Arg, ArgMatches, Command, value_parser};
use fleet_core::{
    HostConfig,
    monitor::Monitor,
    policy::{Mode, cleanup_below_gb},
};
use serde_json::{Value, json};
use std::time::Duration;

pub fn command() -> Command {
    Command::new("storage")
        .about("Inspect failed disposable workspaces and project Cargo caches")
        .arg(Arg::new("worker").required(true))
        .arg(
            Arg::new("days")
                .long("days")
                .value_parser(value_parser!(u16).range(1..=3650)),
        )
        .arg(
            Arg::new("sweep")
                .long("sweep")
                .action(clap::ArgAction::SetTrue)
                .requires("at")
                .conflicts_with("clear-cache")
                .help("Remove only eligible failed workspaces on an idle worker"),
        )
        .arg(
            Arg::new("clear-cache")
                .long("clear-cache")
                .requires("token")
                .requires("at")
                .value_name("PROJECT")
                .help("Remove this project's reviewed Cargo cache"),
        )
        .arg(
            Arg::new("token")
                .long("token")
                .requires("clear-cache")
                .help("Cache token from the preview"),
        )
        .arg(
            Arg::new("at")
                .long("at")
                .value_name("SSH")
                .help("Require the reviewed destination"),
        )
}

async fn remote(c: &Client<'_>, host: &HostConfig, action: &str) -> Result<Value> {
    let cmd = format!(
        r#"bin="$HOME/.local/share/fleet/agent/fleet-agent"
[ -x "$bin" ] || {{ echo 'Install the worker agent to manage storage' >&2; exit 1; }}
"$bin" storage {action}"#
    );
    // One copy takes up to three seconds, and a worker can have more than a hundred of them.
    let response = checked(c.remote(host, &cmd, 600).await?)?;
    Ok(serde_json::from_str(&response)?)
}

pub async fn run(c: &Client<'_>, out: Writer<'_>) -> Result<u8> {
    let a = c.a;
    let host = c.host(value(a, "worker"))?;
    if let Some(target) = a.get_one::<String>("at") {
        ensure!(*target == host.ssh, "Worker changed. Inspect again");
    }
    let days = a
        .get_one::<u16>("days")
        .copied()
        .or(host.fleet_policy.cleanup_days)
        .unwrap_or(14);
    let cmd = if let Some(name) = a.get_one::<String>("clear-cache") {
        format!("clear {} {}", quote(name), quote(value(a, "token")))
    } else if a.get_flag("sweep") {
        format!("sweep {days}")
    } else {
        format!("inspect {days}")
    };
    let mut report = remote(c, &host, &cmd).await?;
    ensure!(report.is_object(), "Missing storage report");
    report["ok"] = true.into();
    report["host"] = json!(host.name);
    report["ssh"] = json!(host.ssh);
    let mut text = format!("{} · {} bytes", host.name, report["bytes"]);
    if let Some(caches) = report["caches"].as_array() {
        text.push_str(&format!(
            " in {} disposable copies after {days} days",
            report["copies"]
        ));
        for cache in caches {
            text.push_str(&format!(
                "\nCargo · {} · {} bytes",
                cache["name"], cache["bytes"]
            ));
        }
    }
    c.emit(out, &report, text)?;
    Ok(0)
}

/// A disabled policy causes no additional SSH traffic. The worker measures its disk, takes
/// the launch lock and checks live jobs again. Caches always stay.
pub async fn scheduled(monitor: &Monitor, a: &ArgMatches) {
    let c = Client {
        a,
        monitor,
        mode: crate::Mode::Fleet,
        json: true,
        stage: "storage",
        code: 1,
        extra: Value::Null,
    };
    let mut tick = tokio::time::interval(Duration::from_secs(600));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        let Ok(hosts) = c.hosts(&[]) else { continue };
        for host in hosts {
            let p = &host.fleet_policy;
            let low = cleanup_below_gb(host.min_free_disk_gb);
            if let Some(days) = p.cleanup_days
                && p.current_mode() == Mode::Active
                && p.blocked().is_none()
                && p.cleanup_target.as_ref() == Some(&host.ssh)
                && c.host(&host.name).is_ok_and(|fresh| fresh == host)
                // An older agent knows only the period.
                && let Err(e) = remote(
                    &c,
                    &host,
                    &format!(r#"sweep {days} {low} || "$bin" storage sweep {days}"#),
                )
                .await
            {
                eprintln!("{}: cleanup deferred: {e}", host.name);
            }
        }
    }
}
