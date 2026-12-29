//! Add a worker to the catalog after one read-only SSH check, as the app does.
use crate::client::{Client, Writer, text, value};
use anyhow::{Context, Result, bail, ensure};
use clap::{Arg, Command, value_parser};
use fleet_core::{
    HostConfig,
    hosts_config::{NEW_HOST_PROBE_SCRIPT, parse_new_host_probe, validate_host_name},
    monitor::{Monitor, Reading},
    ssh_failure::NotConnected,
};
use serde_json::json;

const EXAMPLE: &str = include_str!("../../../hosts.example.json");

pub fn command() -> Command {
    Command::new("add")
        .about("Check a worker over SSH and add it to the catalog")
        .arg(
            Arg::new("target")
                .required(true)
                .value_name("SSH_ADDRESS")
                .help("SSH alias or user@host"),
        )
        .arg(
            Arg::new("name")
                .long("name")
                .value_name("NAME")
                .help("Name for Fleet commands (default: the SSH address without user and domain)"),
        )
        .arg(
            Arg::new("max-jobs")
                .long("max-jobs")
                .value_name("N")
                .value_parser(value_parser!(u32).range(1..=64))
                .help("Jobs that may run at the same time (default: from the CPU count)"),
        )
}

/// `dev@build-1.example.com` becomes `build-1`. An IP address stays whole.
fn short_name(ssh: &str) -> &str {
    let host = ssh.rsplit('@').next().unwrap_or(ssh);
    let numeric = host.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    match host.split_once('.') {
        Some((first, _)) if !numeric => first,
        _ => host,
    }
}

pub async fn add(c: &Client<'_>, out: Writer<'_>) -> Result<u8> {
    ensure!(!c.monitor.is_demo(), "Unavailable in simulation");
    let ssh = value(c.a, "target");
    let name = match value(c.a, "name") {
        "" => short_name(ssh),
        name => name,
    };
    validate_host_name(name).context("Choose another name with --name")?;
    // The catalog allows two names for one address. Here it is a repeated command.
    if let Ok(machines) = c.monitor.hosts()
        && let Some(known) = machines.iter().find(|m| m.config.ssh == ssh)
    {
        bail!("{ssh} is already in the list as {}", known.config.name);
    }
    let mut host: HostConfig = serde_json::from_value(json!({"name": name, "ssh": ssh}))?;
    let reply = c.remote(&host, NEW_HOST_PROBE_SCRIPT, 15).await?;
    if !reply.status.success() {
        let stderr = text(&reply.stderr);
        match NotConnected::new(ssh, &stderr) {
            Some(failure) => return Err(failure.into()),
            None => bail!("The SSH check of {ssh} failed ({}): {stderr}", reply.status),
        }
    }
    let info = parse_new_host_probe(&text(&reply.stdout))?;
    ensure!(
        matches!(info.os.as_str(), "linux" | "macos"),
        "{ssh} runs {}. A worker needs Linux or macOS",
        info.os
    );
    host.os = info.os;
    host.arch = info.arch;
    host.cpu_model = info.cpu_model;
    host.docker = info.docker;
    host.capabilities = info.capabilities;
    host.max_jobs =
        c.a.get_one("max-jobs")
            .copied()
            .unwrap_or(info.suggested_max_jobs);
    let hosts = fleet_core::add_host_config_to(c.monitor.path(), host)?;
    let host = hosts.last().context("Missing worker")?;
    let mut human = format!(
        "Added {} · {} {} · {} cores · {:.0} GiB RAM · {} slots\nCatalog: {}",
        host.name,
        host.os,
        host.arch,
        info.cores,
        info.ram_total_gb,
        host.max_jobs,
        c.monitor.path().display()
    );
    if !info.has_rsync {
        human.push_str(&format!(
            "\nInstall rsync on {} to copy projects with --sync",
            host.name
        ));
    }
    human.push_str(&format!(
        "\nTry it: fleet run --host {} -- uname -sm",
        host.name
    ));
    c.emit(
        out,
        &json!({"ok":true,"config":c.monitor.path(),"host":host,"rsync":info.has_rsync}),
        human,
    )?;
    Ok(0)
}

/// `fleet init` writes made-up workers. Without this hint a first launch blames the network.
/// Someone can use these names for real machines, so one that answers rules the hint out.
pub fn example_hint(monitor: &Monitor, rows: &[Reading]) -> Option<String> {
    if rows.iter().any(|row| row.host.reachable) {
        return None;
    }
    let example: Vec<serde_json::Value> = serde_json::from_str(EXAMPLE).ok()?;
    let machines = monitor.hosts().ok()?;
    let untouched = machines.len() == example.len()
        && machines.iter().zip(&example).all(|(m, e)| m.original == *e);
    untouched.then(|| {
        format!(
            "{} still lists only the example workers. Add your own: fleet hosts add SSH_ADDRESS",
            monitor.path().display()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_comes_from_the_address_without_user_and_domain() {
        for (ssh, name) in [
            ("linux-box", "linux-box"),
            ("dev@linux-box", "linux-box"),
            ("dev@build-1.example.com", "build-1"),
            ("mac-mini.local", "mac-mini"),
            ("192.168.1.50", "192.168.1.50"),
            ("dev@192.168.1.50", "192.168.1.50"),
        ] {
            assert_eq!(short_name(ssh), name);
            validate_host_name(name).unwrap();
        }
    }
}
