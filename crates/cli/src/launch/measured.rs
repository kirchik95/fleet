//! Optional comparison after the ordinary picker succeeds. Only the worker's
//! existing job durations are available here. Never infer queue or sync times.
use super::{CopyPlan, Plan, Profile};
use fleet_core::{
    HostState, HostStatus,
    monitor::{Reading, Requirements, daemon::statistics::latest_worker_finish, timestamp},
};
use serde_json::{Value, json};

#[cfg(test)]
mod tests;

pub(super) const HISTORY: usize = 50;
const MAX_AGE: i64 = 7 * 24 * 3600;

/// Only simple profiles can attest to the same inputs without disclosing
/// private settings. Never assume a legacy row means the cache was disabled.
pub(super) fn settings(profile: &Profile, copy: Option<&CopyPlan>, keep: bool) -> Option<Value> {
    if !profile.env.is_empty()
        || !profile.resource_env.is_empty()
        || !profile.setup.is_empty()
        || !profile.images.is_empty()
    {
        return None;
    }
    let source = match copy {
        None => "worker",
        // Different source folders may share the same remote copy. Only
        // isolated copies carry a key for both source and working directory.
        Some(c) if !c.isolated || c.include_env || !c.excludes.is_empty() => return None,
        Some(c) if !c.reference.is_empty() => "ref",
        Some(c) if c.git => "git",
        Some(_) => return None,
    };
    Some(json!({"cache":profile.cache, "source":source, "keep":keep}))
}

pub(super) struct Workload<'a> {
    meta: &'a Value,
    directory: Directory<'a>,
    commit: Option<String>,
}

enum Directory<'a> {
    Exact(&'a str),
    Isolated(&'a str),
}

impl Directory<'_> {
    fn matches(&self, job: &Value) -> bool {
        let Some(cwd) = job["cwd"].as_str() else {
            // Older clients omitted cwd. Only an explicit empty string means home.
            return false;
        };
        let key = job.get("isolated_cwd_key");
        match self {
            Self::Isolated(expected) => {
                !cwd.is_empty() && key.and_then(Value::as_str) == Some(*expected)
            }
            Self::Exact(expected) => key.is_none() && cwd == *expected,
        }
    }
}

impl<'a> Workload<'a> {
    pub(super) async fn new(plan: &'a Plan) -> Option<Self> {
        plan.meta.get("comparison_settings")?;
        if let Some(copy) = &plan.copy {
            let directory = plan.meta["isolated_cwd_key"].as_str()?;
            return Some(Self::isolated(
                plan,
                directory,
                copy.comparison_commit().await?,
            ));
        }
        Some(Self {
            meta: &plan.meta,
            directory: Directory::Exact(plan.cwd.as_str()),
            commit: None,
        })
    }

    pub(super) fn isolated(plan: &'a Plan, key: &'a str, commit: String) -> Self {
        Self {
            meta: &plan.meta,
            directory: Directory::Isolated(key),
            commit: Some(commit),
        }
    }

    fn matches(&self, job: &Value) -> bool {
        [
            "project",
            "branch",
            "worktree",
            "cmd",
            "exclusive",
            "locks",
            "cpus",
            "timeout_s",
            "capture_changes",
            "comparison_settings",
        ]
        .iter()
        .all(|key| job.get(*key) == self.meta.get(*key))
            && self.directory.matches(job)
            && match &self.commit {
                Some(sha) => job["commit"] == *sha && job["dirty"] == false,
                None => job.get("commit").is_none() && job.get("dirty").is_none(),
            }
    }

    pub(super) fn commit(&self) -> Option<&str> {
        self.commit.as_deref()
    }

    fn attempts<'b>(&self, history: &'b [Value]) -> Option<Vec<&'b Value>> {
        // Take attempts before checking their outcomes. Never replace a failure
        // or a missing exit code with an older success.
        let mut attempts: Vec<_> = history.iter().filter(|j| self.matches(j)).collect();
        attempts.sort_by_key(|j| std::cmp::Reverse(j["finished_at"].as_i64().unwrap_or(i64::MAX)));
        // The worker clock has one-second resolution. Don't let a tie at the
        // boundary hide a failure just outside the three selected rows.
        if attempts.len() > 3 && attempts[2]["finished_at"] == attempts[3]["finished_at"] {
            return None;
        }
        Some(attempts)
    }

    fn reliable(job: &Value, name: &str, history: &[Value]) -> Option<u64> {
        let start = job["started_at"].as_i64()?;
        let end = job["finished_at"].as_i64()?;
        let duration = job["duration_s"].as_u64()?;
        if job["host"] != name
            || start <= 0
            || start >= end
            || duration != (end - start) as u64
            || job["exit_code"] != 0
            || job["timed_out"] == true
            || job["stopped"] == true
            || job["artifact_error"] == true
            || job.get("failed_stage").is_some()
            || job.get("setup_s").is_some()
            // Include unrelated jobs and failed runs in this check. Times
            // are whole seconds, so adjacent runs can share an endpoint.
            || history.iter().any(|other| {
                !std::ptr::eq(other, job)
                    && other["started_at"].as_i64().is_none_or(|s| s < end)
                    && other["finished_at"].as_i64().is_none_or(|e| e > start)
            })
        {
            return None;
        }
        Some(duration)
    }

    /// Old clients did not index comparable workloads locally. Join their job
    /// IDs to local timing records, never substituting worker-only durations.
    /// An empty list permits an indexed estimate. None vetoes it for this worker.
    pub(super) fn history_ids(
        &self,
        name: &str,
        history: &[Value],
        now: i64,
    ) -> Option<Vec<String>> {
        let history = &history[history.len().saturating_sub(HISTORY)..];
        let mut ids = Vec::new();
        for job in self.attempts(history)? {
            let end = job["finished_at"].as_i64()?;
            if end < now - 30 * 24 * 3600 {
                break;
            }
            let id = job["id"].as_str()?;
            if end > latest_worker_finish(now)
                || super::validate_id(id).is_err()
                || ids.iter().any(|old| old == id)
                || Self::reliable(job, name, history).is_none()
            {
                // A failed or overlapping recent run must not be hidden behind
                // three older successes in the local database.
                return (ids.len() >= 3).then_some(ids);
            }
            ids.push(id.to_owned());
        }
        Some(ids)
    }

    fn sample(&self, name: &str, history: &[Value], now: i64) -> Option<Sample> {
        let attempts = self.attempts(history)?;
        let mut ids = std::collections::HashSet::new();
        let mut times = [0; 3];
        for (index, time) in times.iter_mut().enumerate() {
            let job = *attempts.get(index)?;
            let id = job["id"].as_str()?;
            let end = job["finished_at"].as_i64()?;
            if id.is_empty()
                || !ids.insert(id)
                || !(now - MAX_AGE..=latest_worker_finish(now)).contains(&end)
            {
                return None;
            }
            *time = Self::reliable(job, name, history)?;
        }
        Sample::stable(times)
    }

    pub(super) fn prefer<'b>(
        &self,
        req: &Requirements,
        standard: &HostStatus,
        candidates: impl Iterator<Item = &'b Reading> + Clone,
    ) -> Option<(&'b HostStatus, u64, u64)> {
        if standard.occupied_slots() != 0
            || !matches!(standard.state, HostState::Idle | HostState::Light)
        {
            return None;
        }
        let now = timestamp();
        let first = candidates.clone().find(|r| r.host.name == standard.name)?;
        let base = self.sample(&standard.name, first.raw_history(), now)?;
        let (worker, sample) = candidates
            .filter(|r| peer(req, standard, &r.host))
            .filter_map(|r| Some((&r.host, self.sample(&r.host.name, r.raw_history(), now)?)))
            .filter(|(_, s)| s.beats(&base))
            .min_by_key(|(_, s)| s.median)?;
        Some((worker, sample.median, base.median))
    }
}

pub(super) fn peer(req: &Requirements, base: &HostStatus, other: &HostStatus) -> bool {
    let fast = |host: &HostStatus| {
        host.capabilities
            .iter()
            .any(|c| c.eq_ignore_ascii_case("fast-single-core"))
    };
    other.ssh != base.ssh
        && other.state == base.state
        && other.occupied_slots() == 0
        && similar_load(base, other)
        && other.os == base.os
        && other.arch == base.arch
        && other.affinity == base.affinity
        && other.images_ready == base.images_ready
        && (!req.fast_single || fast(other) == fast(base))
        && req.group_priority(&other.capabilities) == req.group_priority(&base.capabilities)
        && req.pick([other]).is_ok()
}

/// A state such as Light can cover very different background workloads. Allow
/// ten percentage points of headroom on each metric after normalizing by cores.
fn similar_load(base: &HostStatus, other: &HostStatus) -> bool {
    let (Some(cpu), Some(other_cpu)) = (base.cpu_pct, other.cpu_pct) else {
        return false;
    };
    let cores = f64::from(base.cores);
    let other_cores = f64::from(other.cores);
    cores > 0.0
        && other_cores > 0.0
        && other.load1() / other_cores <= base.load1() / cores + 0.1
        && other_cpu <= cpu + 10.0
        && other.sum_proc_cpu() / other_cores <= base.sum_proc_cpu() / cores + 10.0
}

#[derive(Debug)]
struct Sample {
    min: u64,
    median: u64,
    max: u64,
}

impl Sample {
    fn stable(mut times: [u64; 3]) -> Option<Self> {
        times.sort_unstable();
        let [min, median, max] = times;
        let tolerance = median / 5;
        (min > 0 && median - min <= tolerance && max - median <= tolerance).then_some(Self {
            min,
            median,
            max,
        })
    }

    fn beats(&self, base: &Self) -> bool {
        self.max < base.min && base.median - self.median >= base.median.div_ceil(5).max(5)
    }
}
