//! Advisory totals use only local phase timings. Never send a workload key
//! to a worker or put the command, source path or history IDs in the report.
use super::{Client, Plan, measured};
use fleet_core::{
    HostState, HostStatus,
    cli::{Forecast, WorkerForecast},
    monitor::{Reading, Requirements, timestamp},
    settings::contains_private_text,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};

#[cfg(test)]
mod tests;

/// The key is independent of the worker. The statistics database separately
/// scopes every observation to its catalog, worker name and SSH destination.
fn digest(plan: &Plan, commit: Option<&str>) -> Option<[u8; 32]> {
    let m = &plan.meta;
    let project = m["project"].as_str()?;
    if plan.custom_env
        || project.trim().is_empty()
        || plan.command.trim().is_empty()
        || plan.command.chars().nth(299).is_some()
        || [
            project,
            &plan.command,
            &plan.cwd,
            &plan.profile.setup,
            m["branch"].as_str()?,
            m["worktree"].as_str()?,
        ]
        .into_iter()
        .any(contains_private_text)
    {
        return None;
    }
    let mut hash = Sha256::new();
    hash.update(b"fleet-forecast-v1\0");
    let source = if let Some(copy) = &plan.copy {
        let sha = commit?;
        if copy.include_env
            || !copy.excludes.is_empty()
            || !copy.git && copy.reference.is_empty()
            || ![40, 64].contains(&sha.len())
            || !sha.bytes().all(|b| b.is_ascii_hexdigit())
            || plan.cwd.starts_with(['/', '~', '$'])
            || plan.cwd.split('/').any(|p| p == "..")
        {
            return None;
        }
        // Two subdirectories of the same Git commit can resolve to the same
        // remote basename. Include the original path without lossy conversion.
        let local = copy.local.as_os_str().as_encoded_bytes();
        hash.update((local.len() as u64).to_be_bytes());
        hash.update(local);
        json!([copy.remote, copy.isolated, copy.git, sha])
    } else {
        hash.update(0u64.to_be_bytes());
        Value::Null
    };
    let images: Vec<_> = plan
        .profile
        .images
        .iter()
        .map(|image| json!([image.name, image.dockerfile, image.inputs]))
        .collect();
    // Fixed positions keep the encoding stable across JSON object orderings.
    let fields = json!([
        project,
        m["branch"],
        m["worktree"],
        plan.command,
        plan.cwd,
        m["exclusive"],
        m["locks"],
        m["cpus"],
        m["timeout_s"],
        m["capture_changes"],
        source,
        plan.keep,
        plan.profile.cache,
        plan.profile.setup,
        images
    ]);
    hash.update(serde_json::to_vec(&fields).ok()?);
    Some(hash.finalize().into())
}

/// Record only the revision actually transferred. The caller also checks
/// SentCopy::unverified_paths, which is deliberately absent from public JSON.
pub(super) fn launched_key(plan: &Plan, meta: &Value) -> Option<[u8; 32]> {
    let commit = match &plan.copy {
        Some(_) if meta["dirty"] == false => Some(meta["commit"].as_str()?),
        None if meta.get("commit").is_none() && meta.get("dirty").is_none() => None,
        _ => return None,
    };
    digest(plan, commit)
}

pub(super) async fn key(plan: &Plan) -> Option<[u8; 32]> {
    match &plan.copy {
        Some(copy) => digest(plan, Some(&copy.comparison_commit().await?)),
        None => launched_key(plan, &plan.meta),
    }
}

pub(super) async fn compare(
    c: &Client<'_>,
    plan: &Plan,
    req: &Requirements,
    selected: &HostStatus,
    rows: &[Reading],
) -> Option<Forecast> {
    if c.monitor.is_demo() {
        return None;
    }
    let ep = c.endpoint();
    // Only workloads already supported by --prefer-measured have enough
    // worker-side metadata to link old launches. Other keys stay local.
    let work = measured::Workload::new(plan).await;
    let workload = if plan.meta.get("comparison_settings").is_some() {
        digest(plan, work.as_ref()?.commit())?
    } else {
        key(plan).await?
    };
    let now = timestamp();
    let catalog = c.monitor.hosts().ok()?;
    let mut candidates = Vec::new();
    let start = Instant::now();
    for row in rows {
        let host = &row.host;
        if req.evaluate(host).is_err() {
            continue;
        }
        let machine = catalog.iter().find(|m| m.config.name == host.name)?;
        if machine.config.ssh != host.ssh || req.catalog_rejection(&machine.config).is_some() {
            return None;
        }
        let ids = match &work {
            Some(work) => work.history_ids(&host.name, row.raw_history(), now),
            None => Some(Vec::new()),
        };
        // A missing database on first use is ordinary empty history. A read
        // error affects only this estimate, not the selection or other rows.
        let (estimate, statistics_unavailable) = match (&ep, ids) {
            (None, _) => (None, true),
            (Some(_), None) => (None, false),
            (Some(ep), Some(history)) => {
                let wait = Duration::from_millis(150).saturating_sub(start.elapsed());
                match ep.forecast_with_wait(
                    &machine.config,
                    &workload,
                    &history,
                    plan.copy.is_some(),
                    wait,
                ) {
                    Ok(estimate) => (estimate, false),
                    Err(_) => (None, true),
                }
            }
        };
        candidates.push((
            host,
            WorkerForecast {
                host: host.name.clone(),
                estimate,
                statistics_unavailable,
            },
        ));
    }
    rank(req, selected, candidates)
}

fn rank(
    req: &Requirements,
    selected: &HostStatus,
    candidates: Vec<(&HostStatus, WorkerForecast)>,
) -> Option<Forecast> {
    let (_, base) = candidates
        .iter()
        .find(|(host, _)| host.name == selected.name)?;
    let mut result = Forecast::default();
    if selected.occupied_slots() == 0
        && matches!(selected.state, HostState::Idle | HostState::Light)
    {
        for (host, forecast) in &candidates {
            if measured::peer(req, selected, host)
                && let Some(savings) = forecast.savings_over(base)
                && result.savings_ms.is_none_or(|old| savings > old)
            {
                result.recommended = Some(host.name.clone());
                result.savings_ms = Some(savings);
            }
        }
    }
    result.workers = candidates.into_iter().map(|(_, f)| f).collect();
    Some(result)
}
