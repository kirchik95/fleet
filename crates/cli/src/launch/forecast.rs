//! Advisory totals use only local phase timings. Never send a workload key
//! to a worker or put the command, source path or history IDs in the report.
use super::{Client, Plan, measured};
use fleet_core::{
    HostState, HostStatus,
    cli::{Forecast, WorkerForecast},
    monitor::{
        Reading, Requirements,
        daemon::statistics::{CacheSignal, CacheState},
        timestamp,
    },
    settings::contains_private_text,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};

#[cfg(test)]
mod tests;

/// Restricted to the cache layouts we can inspect without walking the source
/// tree or running another command on a worker. --ref need not match this tree.
#[derive(Clone, Default)]
pub(super) struct CacheProbe {
    pub(super) cargo_project: Option<String>,
    pub(super) image_sets: Vec<Vec<String>>,
    cargo: bool,
    images: bool,
    revision: Option<CacheRevision>,
}

#[derive(Clone)]
struct CacheRevision {
    head: Option<String>,
    stale: CacheState,
}

/// Keep only the selected worker's bounded history until we know the actual
/// Git revision. As in the preview, a worker-side failure can veto the index.
pub(super) struct Observation {
    state: CacheState,
    revision: Option<CacheRevision>,
    history: Vec<Value>,
}

impl Observation {
    // Keep an unknown row for a stale probe. Otherwise a legacy history match
    // could reintroduce a launch whose cache state we could not verify.
    pub(super) fn cache_for(&self, meta: &Value) -> CacheState {
        if let Some(revision) = &self.revision
            && (revision.head.is_none() || meta["commit"].as_str() != revision.head.as_deref())
        {
            return revision.stale;
        }
        self.state
    }

    pub(super) fn allows_estimate(&self, plan: &Plan, meta: &Value, host: &str) -> bool {
        if self.history.is_empty() {
            return true;
        }
        let Some(key) = plan.meta["isolated_cwd_key"].as_str() else {
            return false;
        };
        let Some(commit) = meta["commit"].as_str() else {
            return false;
        };
        measured::Workload::isolated(plan, key, commit.into())
            .history_ids(host, &self.history, timestamp())
            .is_some()
    }
}

impl CacheProbe {
    pub(super) fn selected(&self, row: Option<&Reading>) -> Observation {
        let history = if let Some(row) = row.filter(|_| self.cargo_project.is_some()) {
            let all = row.raw_history();
            all[all.len().saturating_sub(measured::HISTORY)..].to_vec()
        } else {
            Vec::new()
        };
        Observation {
            state: self.observed(row),
            revision: self.revision.clone(),
            history,
        }
    }

    pub(super) async fn new(plan: &Plan) -> Self {
        // --ref builds from the archive, which may have different inputs.
        let Some(copy) = plan.copy.as_ref().filter(|c| c.reference.is_empty()) else {
            return Self::default();
        };
        let mut probe = Self {
            images: !plan.profile.images.is_empty(),
            ..Default::default()
        };
        if !copy.git {
            probe.image_sets = plan.profile.image_sets(&copy.local, None);
            return probe;
        }
        let cargo = plan.profile.cache && !plan.keep && copy.isolated;
        if !cargo && !probe.images {
            return probe;
        }
        let mut roots: Vec<_> = plan
            .profile
            .images
            .iter()
            .flat_map(|image| {
                std::iter::once(&image.dockerfile)
                    .chain(&image.inputs)
                    .map(String::as_str)
            })
            .collect();
        let image_roots = roots.len();
        if cargo {
            // An absent lockfile can appear in a later commit while waiting.
            probe.cargo = true;
            roots.push("Cargo.lock");
        }
        // Normally one file list covers both groups.
        let (head, files) = tokio::join!(copy.cache_revision(&roots), copy.cache_files(&roots));
        probe.revision = Some(CacheRevision {
            head,
            stale: probe.observed(None),
        });
        // A hidden lockfile or nested image repository can invalidate just
        // one group. Only retry a failed combined read, keeping literal paths.
        let (images, lock) = if files.is_none() && probe.images && cargo {
            let (inputs, lock) = roots.split_at(image_roots);
            tokio::join!(copy.cache_files(inputs), copy.cache_files(lock))
        } else {
            (None, None)
        };
        if let Some(paths) = files.as_deref().or(images.as_deref()) {
            probe.image_sets = plan.profile.image_sets(&copy.local, Some(paths));
        }
        if cargo && let Some(paths) = files.as_deref().or(lock.as_deref()) {
            // An ignored or excluded lockfile never reaches the worker.
            probe.cargo = paths.iter().any(|file| file == "Cargo.lock");
            if probe.cargo
                && copy
                    .local
                    .join("Cargo.lock")
                    .symlink_metadata()
                    .is_ok_and(|meta| meta.is_file())
                && let Some(project) = plan.meta["project"].as_str().filter(|s| {
                    !s.trim().is_empty() && !s.contains(['/', '\\']) && !contains_private_text(s)
                })
            {
                probe.cargo_project = Some(crate::stage::slug(project, 80));
            }
        }
        probe
    }

    pub(super) fn observed(&self, row: Option<&Reading>) -> CacheState {
        let signal = |applies, value| match (applies, value) {
            (false, _) => CacheSignal::NotApplicable,
            (true, Some(true)) => CacheSignal::Present,
            (true, Some(false)) => CacheSignal::Missing,
            (true, None) => CacheSignal::Unknown,
        };
        CacheState {
            cargo: signal(
                self.cargo,
                row.and_then(|r| self.cargo_project.as_ref().and(r.cargo_cache)),
            ),
            images: signal(
                self.images,
                row.filter(|_| !self.image_sets.is_empty())
                    .and_then(|r| r.image_cache),
            ),
        }
    }
}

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
    probe: &CacheProbe,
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
    // The preview may also have waited for a worker. Compare the workload
    // already resolved above rather than reading the repository again.
    if let Some(revision) = &probe.revision
        && digest(plan, revision.head.as_deref()) != Some(workload)
    {
        return None;
    }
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
        let cache = probe.observed(Some(row));
        let (estimate, statistics_unavailable) = match (&ep, ids) {
            (None, _) => (None, true),
            (Some(_), None) => (None, false),
            (Some(ep), Some(history)) => {
                let wait = Duration::from_millis(150).saturating_sub(start.elapsed());
                match ep.forecast_with_cache(
                    &machine.config,
                    &workload,
                    &history,
                    plan.copy.is_some(),
                    cache,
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
                cache_state: (cache != CacheState::default()).then_some(cache),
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
