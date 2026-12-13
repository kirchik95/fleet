//! The installed CLI owns the update. The Mac app never replaces its running bundle.
mod install;
mod release;
mod workers;

use crate::client::{Client, Writer};
use anyhow::{Context, Result, ensure};
use clap::{Arg, ArgAction, Command};
use fleet_core::cli::{UpdatePlan, UpdateResult};
use release::{Release, version};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;
use std::time::Duration;

pub fn command() -> Command {
    Command::new("update")
        .about("Check the latest stable Fleet release without changing the installation")
        .arg(
            Arg::new("agents")
                .long("agents")
                .action(ArgAction::SetTrue)
                .help("Include existing agents in the check or upgrade"),
        )
        .arg(
            Arg::new("apply")
                .long("apply")
                .action(ArgAction::SetTrue)
                .help("Download, verify and install the new release"),
        )
        .arg(
            Arg::new("plan")
                .long("plan")
                .value_name("ID")
                .requires("apply")
                .help("Require the exact release and workers previously reviewed"),
        )
        .arg(
            Arg::new("idle")
                .long("when-idle")
                .requires("plan")
                .requires("agents")
                .action(ArgAction::SetTrue)
                .help("Check all workers directly and defer if any worker is busy or unreachable"),
        )
        .arg(
            Arg::new("handoff")
                .long("handoff")
                .action(ArgAction::SetTrue)
                .requires("plan")
                .hide(true),
        )
}

fn fingerprint(plan: &UpdatePlan, digest: &str) -> Result<String> {
    let targets = plan
        .agents
        .iter()
        .map(|w| {
            (
                &w.name,
                &w.target,
                &w.platform,
                &w.installed,
                w.error.is_some(),
            )
        })
        .collect::<Vec<_>>();
    let data = serde_json::to_vec(&(&plan.current, &plan.latest, digest, targets))?;
    Ok(crate::transfer::hex(Sha256::digest(data)))
}

// A standing approval is tied to installed components, independent of their version.
fn scope(plan: &UpdatePlan) -> Result<String> {
    if plan.agents.is_empty() || plan.agents.iter().any(|a| a.error.is_some()) {
        return Ok(String::new());
    }
    let components = plan
        .agents
        .iter()
        .map(|a| (&a.name, &a.target, &a.platform, a.installed.is_some()))
        .collect::<Vec<_>>();
    Ok(crate::transfer::hex(Sha256::digest(serde_json::to_vec(
        &components,
    )?)))
}

async fn require_idle(c: &Client<'_>, plan: &UpdatePlan) -> Result<()> {
    // The update command uses a direct monitor, even when the daemon is running.
    let readings = c.monitor.snapshot(Default::default()).await?;
    ensure!(
        !plan.scope.is_empty()
            && readings.len() == plan.agents.len()
            && plan.agents.iter().all(|a| {
                readings.iter().any(|row| {
                    row.host.name == a.name
                        && row.host.ssh == a.target
                        && row.host.reachable
                        && row.host.transport == "ssh"
                        && row.host.occupied_slots() == 0
                        && row.host.exclusive_lock.is_none()
                })
            }),
        "Update deferred. Verify that every worker is reachable and idle."
    );
    Ok(())
}

fn emit(
    c: &Client<'_>,
    out: Writer<'_>,
    value: &impl serde::Serialize,
    message: String,
) -> Result<u8> {
    let mut data = serde_json::to_value(value)?;
    data["ok"] = true.into();
    c.emit(out, &data, message)?;
    Ok(0)
}

fn save(state: &Path, result: &UpdateResult) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(state)?;
    serde_json::to_writer(file.as_file_mut(), result)?;
    file.persist(state.join("last-update.json"))?;
    Ok(())
}

async fn handoff(out: Writer<'_>) -> Result<()> {
    // SAFETY: getppid only reads the parent PID.
    let parent = unsafe { libc::getppid() };
    ensure!(parent > 1, "Application has exited");
    writeln!(out, "FLEET_READY")?;
    out.flush()?;
    let mut input = String::new();
    std::io::stdin().read_line(&mut input)?;
    ensure!(input.trim() == "confirm", "Update cancelled");
    tokio::time::timeout(Duration::from_secs(30), async {
        // SAFETY: as above. Never send a signal to the parent.
        while unsafe { libc::getppid() } == parent {
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    })
    .await
    .context("Fleet is still open")?;
    Ok(())
}

pub async fn run(c: &Client<'_>, out: Writer<'_>) -> Result<u8> {
    let latest = Release::latest()?;
    let current = env!("CARGO_PKG_VERSION");
    let mut plan = UpdatePlan {
        current: current.into(),
        latest: latest.tag.clone(),
        available: version(current)? < version(&latest.tag)?,
        ..Default::default()
    };
    plan.client_plan = fingerprint(&plan, &latest.digest)?;
    if c.a.get_flag("agents") {
        plan.agents = workers::inspect_all(c, &latest.tag).await?;
    }
    plan.scope = scope(&plan)?;
    plan.plan = fingerprint(&plan, &latest.digest)?;
    let handoff_requested = c.a.get_flag("handoff");
    let idle = c.a.get_flag("idle");
    let changes = plan.agents.iter().filter(|a| a.upgrade).count();
    if let Some(expected) = c.a.get_one::<String>("plan") {
        ensure!(
            expected == &plan.plan,
            "Release or worker targets changed. Check again."
        );
    }
    if !c.a.get_flag("apply") {
        ensure!(!handoff_requested, "No client upgrade pending");
        let mut text = format!(
            "Installed {current} · latest {} · {changes} agent upgrades\nPlan {}",
            plan.latest, plan.plan
        );
        for agent in &plan.agents {
            text.push_str(&format!(
                "\n{}  {}  {}",
                agent.name,
                agent.target,
                agent
                    .error
                    .as_deref()
                    .or(agent.installed.as_deref())
                    .unwrap_or("not installed")
            ));
        }
        return emit(c, out, &plan, text);
    }
    let mut result = initial_result(&plan);
    if !plan.available && changes == 0 {
        ensure!(!handoff_requested, "No client upgrade pending");
        return report(c, out, &result);
    }
    if idle {
        require_idle(c, &plan).await?;
    }
    let home = std::path::PathBuf::from(std::env::var_os("HOME").context("Missing HOME")?);
    let state = c.path("state-dir").context("Missing state path")?;
    fs::create_dir_all(state)?;
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(home.join(".local/share/fleet/update.lock"))?;
    lock.try_lock()
        .context("Another Fleet update is in progress")?;
    let staging = tempfile::Builder::new()
        .prefix("update-")
        .tempdir_in(home.join(".local/share/fleet"))?;
    let root = staging.path().canonicalize()?;
    let package = latest.download(&root)?;
    let update = if plan.available {
        Some(install::Install::prepare(
            home.clone(),
            &root,
            &package,
            &latest.tag,
            handoff_requested,
        )?)
    } else {
        None
    };
    ensure!(!handoff_requested || update.is_some(), "No client upgrade");
    if idle {
        require_idle(c, &plan).await?;
    }
    if handoff_requested {
        handoff(out).await?;
    }
    if let Some(update) = update {
        let change: Result<()> = async {
            let running = c
                .endpoint()
                .context("Missing monitor")?
                .status()
                .await?
                .is_some();
            update.switch(&package, running)
        }
        .await;
        match change {
            Ok(()) => {
                result.client_changed = true;
                result.version = latest.tag.clone();
            }
            Err(err) => {
                result.failed.push(format!("Fleet: {err:#}"));
                let _ = save(state, &result);
                if handoff_requested {
                    reopen(&home, idle)?;
                    return Ok(1);
                }
                return Err(err);
            }
        }
    }
    for agent in plan.agents.iter().filter(|a| a.upgrade) {
        match workers::apply(c, agent, &package, &latest.tag).await {
            Ok(()) => result.updated.push(agent.name.clone()),
            Err(e) => result.failed.push(format!("{}: {e}", agent.name)),
        }
    }
    let saved = save(state, &result);
    if handoff_requested {
        reopen(&home, idle)?;
        saved?;
        return Ok(u8::from(!result.failed.is_empty()));
    }
    saved?;
    report(c, out, &result)
}

fn initial_result(plan: &UpdatePlan) -> UpdateResult {
    let failed = plan
        .agents
        .iter()
        .filter_map(|a| {
            a.error
                .as_ref()
                .map(|message| format!("{}: {message}", a.name))
        })
        .collect();
    UpdateResult {
        version: plan.current.clone(),
        failed,
        ..Default::default()
    }
}

fn report(c: &Client<'_>, out: Writer<'_>, result: &UpdateResult) -> Result<u8> {
    let summary = format!(
        "Fleet {} · updated agents: {} · failures: {}",
        result.version,
        result.updated.len(),
        result.failed.len()
    );
    let mut data = serde_json::to_value(result)?;
    data["ok"] = result.failed.is_empty().into();
    data["error"] = result.failed.join("\n").into();
    c.emit(
        out,
        &data,
        format!("{}\n{}", summary, result.failed.join("\n")),
    )?;
    Ok(if result.failed.is_empty() { 0 } else { 1 })
}

fn reopen(home: &Path, background: bool) -> Result<()> {
    let mut cmd = std::process::Command::new("/usr/bin/open");
    cmd.arg(install::app(home));
    if background {
        cmd.args(["--args", "--background"]);
    }
    release::checked(&mut cmd)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn background_approval_does_not_follow_new_machines_or_new_installations() {
        let mut plan = UpdatePlan::default();
        assert!(scope(&plan).unwrap().is_empty());
        plan.agents.push(fleet_core::cli::WorkerUpdate {
            name: "one".into(),
            target: "one".into(),
            installed: Some("0.6.0".into()),
            ..Default::default()
        });
        let saved = scope(&plan).unwrap();
        plan.agents[0].installed = Some("0.7.0".into());
        assert_eq!(saved, scope(&plan).unwrap());
        plan.agents[0].target = "two".into();
        assert_ne!(saved, scope(&plan).unwrap());
        plan.agents[0].target = "one".into();
        plan.agents[0].installed = None;
        assert_ne!(saved, scope(&plan).unwrap());
        plan.agents[0].error = Some("offline".into());
        assert_eq!(initial_result(&plan).failed, ["one: offline"]);
        assert!(scope(&plan).unwrap().is_empty());
    }
    #[test]
    fn approval_binds_payload_version_and_ssh_target() {
        let mut plan = UpdatePlan {
            latest: "0.8.0".into(),
            ..Default::default()
        };
        plan.agents.push(fleet_core::cli::WorkerUpdate {
            name: "one".into(),
            target: "one".into(),
            upgrade: true,
            ..Default::default()
        });
        let signed = fingerprint(&plan, "first").unwrap();
        assert_ne!(signed, fingerprint(&plan, "other").unwrap());
        plan.agents[0].target = "two".into();
        assert_ne!(signed, fingerprint(&plan, "first").unwrap());
        plan.agents[0].target = "one".into();
        plan.latest = "0.9.0".into();
        assert_ne!(signed, fingerprint(&plan, "first").unwrap());
    }
}
