use crate::client::{Client, Writer, value};
use anyhow::{Context, Result, ensure};
use clap::{Arg, Command, value_parser};
use fleet_core::{
    HostConfig, HostState,
    monitor::{PickRejection, Query, Requirements, timestamp},
    policy::{Mode, Settings, cleanup_below_gb},
    ssh_failure::NotConnected,
};
use serde_json::json;
use sha2::{Digest, Sha256};

pub fn command() -> Command {
    let opt = |k: &'static str| Arg::new(k).long(k);
    Command::new("policy")
        .about("Show or change local worker admission rules. No jobs are stopped")
        .arg(Arg::new("worker").required(true))
        .arg(
            opt("allow-project")
                .action(clap::ArgAction::Append)
                .value_name("DIR")
                .help(
                    "Replace the list of allowed local sync directories. Repeat for each directory",
                ),
        )
        .arg(
            opt("projects")
                .value_parser(["all", "none"])
                .conflicts_with("allow-project")
                .help("Allow or block all project syncs to this worker"),
        )
        .arg(opt("mode").value_parser(["active", "drain", "maintenance", "off"]))
        .arg(
            opt("minutes")
                .requires("mode")
                .value_parser(value_parser!(u32).range(1..=525600))
                .help("Resume automatically after this interval"),
        )
        .arg(opt("hours").help("Daily local HH:MM-HH:MM or 'off' to remove a schedule"))
        .arg(opt("slots").value_parser(value_parser!(u32).range(1..=256)))
        .arg(
            opt("cpu")
                .value_parser(value_parser!(u8).range(0..=100))
                .help("Block launches at this CPU percent. 0 removes the cap"),
        )
        .arg(opt("ram").help("Minimum free RAM, in GiB"))
        .arg(opt("disk").help("Minimum free disk, in GiB"))
        .arg(
            opt("limits")
                .value_parser(["strict", "normal"])
                .help("Enforce RAM and disk thresholds for pinned launches too"),
        )
        .arg(
            opt("cleanup-days")
                .value_parser(value_parser!(u16).range(0..=3650))
                .help("Remove copies of failed jobs after N days or on a low disk, 0 to disable"),
        )
        .arg(opt("revision").help("Reject a stale edit from another client"))
}

fn settings(h: &HostConfig) -> Result<Settings> {
    // Hash only settings and destination, not arbitrary fields in the catalog.
    let mut s = Settings {
        name: h.name.clone(),
        ssh: h.ssh.clone(),
        revision: String::new(),
        allowed_projects: h.allowed_projects.clone(),
        policy: h.fleet_policy.clone(),
        max_jobs: h.max_jobs,
        min_free_ram_gb: h.min_free_ram_gb,
        min_free_disk_gb: h.min_free_disk_gb,
    };
    s.revision = crate::transfer::hex(Sha256::digest(serde_json::to_vec(&s)?));
    Ok(s)
}

pub fn show(c: &Client<'_>, out: Writer<'_>) -> Result<u8> {
    let a = c.a;
    let prev = c.host(value(a, "worker"))?;
    if let Some(rev) = a.get_one::<String>("revision") {
        ensure!(
            settings(&prev)?.revision == *rev,
            "Settings changed. Reload this worker"
        )
    }
    let mut next = prev.clone();
    if let Some(paths) = a.get_many::<String>("allow-project") {
        let mut allowed = Vec::new();
        for path in paths {
            // Keep existing physical names fixed even if the directory has since
            // gone offline or been replaced by a symlink.
            let existing = std::path::PathBuf::from(path);
            let dir = if prev
                .allowed_projects
                .as_ref()
                .is_some_and(|dirs| dirs.contains(&existing))
            {
                existing
            } else {
                crate::project::source(path)?
            };
            if !allowed.contains(&dir) {
                allowed.push(dir);
            }
        }
        next.allowed_projects = Some(allowed);
    } else if let Some(mode) = a.get_one::<String>("projects") {
        next.allowed_projects = (mode == "none").then(Vec::new);
    }
    let p = &mut next.fleet_policy;
    if let Some(mode) = a.get_one::<String>("mode") {
        p.mode = serde_json::from_value(json!(mode))?;
        p.until = a
            .get_one::<u32>("minutes")
            .map(|m| timestamp() + i64::from(*m) * 60);
        ensure!(
            p.mode != Mode::Active || p.until.is_none(),
            "Active mode cannot expire"
        );
    }
    if let Some(hours) = a.get_one::<String>("hours") {
        p.hours = (hours != "off").then(|| hours.clone());
    }
    if let Some(slots) = a.get_one::<u32>("slots") {
        next.max_jobs = *slots;
    }
    if let Some(cpu) = a.get_one::<u8>("cpu") {
        p.cpu_limit = (*cpu > 0).then_some(*cpu);
    }
    for (name, field) in [
        ("ram", &mut next.min_free_ram_gb),
        ("disk", &mut next.min_free_disk_gb),
    ] {
        if let Some(v) = a.get_one::<String>(name) {
            let limit = v.parse::<f64>()?;
            ensure!((0.0..=1_000_000.).contains(&limit), "Invalid {name} limit");
            *field = limit;
            p.enforce_limits = true;
        }
    }
    if let Some(limits) = a.get_one::<String>("limits") {
        p.enforce_limits = limits == "strict";
    }
    if let Some(days) = a.get_one::<u16>("cleanup-days") {
        p.cleanup_days = (*days > 0).then_some(*days);
        p.cleanup_target = p.cleanup_days.map(|_| next.ssh.clone());
    }
    if next != prev {
        fleet_core::hosts_config::update_policy(c.monitor.path(), &prev, &next)?;
    }
    let s = settings(&next)?;
    let mode = s.policy.current_mode();
    let mut human = format!(
        "{} · {mode:?} · {} slots · RAM ≥ {} GiB · disk ≥ {} GiB · CPU {} · hours {} · automatic cleanup {}",
        s.name,
        s.max_jobs,
        s.min_free_ram_gb,
        s.min_free_disk_gb,
        s.policy.cpu_limit.map_or("off".into(), |n| format!("{n}%")),
        s.policy.hours.as_deref().unwrap_or("all day"),
        s.policy.cleanup_days.map_or("off".into(), |n| format!(
            "{n}d or below {} GiB free",
            cleanup_below_gb(s.min_free_disk_gb)
        ))
    );
    if let Some(paths) = &s.allowed_projects {
        if paths.is_empty() {
            human.push_str(" · project sync disabled");
        } else {
            human.push_str(" · allowed project directories");
            for path in paths {
                human.push_str(&format!("\n  {}", path.display()));
            }
        }
    }
    c.emit(
        out,
        &json!({"ok":true,"settings":s,"mode":mode,"blocked":s.policy.blocked()}),
        human,
    )?;
    Ok(0)
}

/// A pinned name may bypass scoring, never a maintenance window.
pub async fn check(c: &Client<'_>, h: &HostConfig) -> Result<()> {
    check_admission(c, h, None, None, Query::default())
        .await
        .map(|_| ())
}

/// Checks worker policy and, when requested before syncing, current slot/lock availability
/// in a single fresh snapshot.
pub async fn check_admission(
    c: &Client<'_>,
    h: &HostConfig,
    pre_sync: Option<&Requirements>,
    mut queue: Option<&mut crate::queue::Contention>,
    cache_probe: Query,
) -> Result<Option<fleet_core::monitor::Reading>> {
    let p = &h.fleet_policy;
    if let Some(reason) = p.blocked() {
        if let Some(turn) = queue {
            turn.targets = Some(Vec::new());
        }
        anyhow::bail!("{}: policy: {reason}", h.name)
    }
    let check_limits = p.enforce_limits || p.cpu_limit.is_some();
    if check_limits || pre_sync.is_some() {
        let forecast = pre_sync.filter(|_| c.a.get_flag("forecast-choice"));
        let mut rows = c
            .monitor
            .snapshot(Query {
                names: vec![h.name.clone()],
                project_dir: forecast.and_then(|req| req.project_dir.clone()),
                groups: forecast.map(|req| req.groups.clone()).unwrap_or_default(),
                skip_docker: true,
                image_sets: cache_probe.image_sets,
                cargo_project: cache_probe.cargo_project,
                history: cache_probe.history,
                ..Default::default()
            })
            .await?;
        let reading = rows.pop().context("Worker missing")?;
        let row = &reading.host;
        if let Some(turn) = queue.as_mut() {
            // Keep the previous targets on catalog or probe errors. A fresh refusal
            // unrelated to contention leaves this worker open to other requests.
            turn.targets = Some(Vec::new());
        }
        if !row.reachable {
            let error = row.error.as_deref().unwrap_or_default();
            match NotConnected::new(&h.ssh, error) {
                Some(failure) => anyhow::bail!("{}: offline. {failure}", h.name),
                None => anyhow::bail!("{}: offline", h.name),
            }
        }
        ensure!(
            row.name == h.name && row.ssh == h.ssh,
            "Worker changed during selection"
        );
        if check_limits && let Some(reason) = h.admission(row) {
            anyhow::bail!("{}: policy: {reason}", h.name)
        }
        if let Some(req) = forecast {
            // Recheck the merged profile on every queue turn. As in auto mode,
            // a RAM or disk refusal leaves the worker open to other requests.
            if let Err(reason) = req.evaluate(row) {
                if let Some(turn) = queue {
                    turn.observe(req, Vec::new(), std::iter::once(row));
                }
                anyhow::bail!("{}: {reason}", h.name);
            }
            let active = row.occupied_slots();
            if active > 0 {
                if let Some(turn) = queue {
                    turn.hold_named(&h.name, None);
                }
                anyhow::bail!(
                    "{}: {active} active job(s), cannot use forecast choice",
                    h.name
                );
            }
            ensure!(
                matches!(row.state, HostState::Idle | HostState::Light),
                "{}: worker too busy for forecast choice",
                h.name
            );
            return Ok(Some(reading));
        }
        if let Some(req) = pre_sync {
            // Only an explicit queue requirement overrides the pinned worker's
            // normal limits. Profile hints belong to automatic selection.
            if queue.is_some()
                && let Some(&min) = c.a.get_one::<f64>("min-ram-gb")
                && min > 0.0
                && row.ram_avail_gb < min
            {
                let reason = PickRejection::Ram {
                    free: row.ram_avail_gb,
                    min,
                };
                anyhow::bail!("{}: {reason}", h.name);
            }
            let max = row.effective_max_jobs() as usize;
            let active = row.occupied_slots();
            let reason = if row.reserved() {
                PickRejection::Reserved
            } else if req.exclusive && active > 0 {
                PickRejection::Exclusive(active)
            } else if let Some(name) = req.conflicting_lock(row) {
                PickRejection::Resource(name.into())
            } else if active >= max {
                PickRejection::Slots { used: active, max }
            } else {
                return Ok(Some(reading));
            };
            if let Some(turn) = queue {
                let lock = match &reason {
                    PickRejection::Resource(name) if active < max => Some(name.as_str()),
                    _ => None,
                };
                turn.hold_named(&h.name, lock);
            }
            anyhow::bail!("{}: {reason}", h.name);
        }
        return Ok(Some(reading));
    }
    Ok(None)
}
