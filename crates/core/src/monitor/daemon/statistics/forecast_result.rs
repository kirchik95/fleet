//! Compare the estimate saved before this launch with the same measured phases.
//! Never recompute that estimate from history containing the outcome itself.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ForecastPhase {
    Select,
    Wait,
    Sync,
    Submit,
    Worker,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct PhaseComparison {
    pub phase: ForecastPhase,
    pub estimated_ms: u64,
    pub actual_ms: u64,
    pub delta_ms: i64,
}

#[derive(Debug, Serialize)]
pub struct ForecastResult {
    pub estimate: TimeEstimate,
    pub actual_ms: u64,
    pub delta_ms: i64,
    pub delta_pct: f64,
    pub phases: Vec<PhaseComparison>,
    pub largest_overrun: Option<PhaseComparison>,
}

fn delta(actual: u64, estimated: u64) -> Option<i64> {
    i64::try_from(i128::from(actual) - i128::from(estimated)).ok()
}

impl ForecastResult {
    /// Worker duration is recorded in whole seconds. A one-second difference
    /// can come from rounding alone, including in the sum of all phases.
    pub fn within_worker_resolution(delta_ms: i64) -> bool {
        delta_ms.unsigned_abs() <= 1_000
    }

    /// The caller has already checked the report period and raw launch pressure.
    /// Check uniqueness over the entire retention period, before filtering by
    /// outcome. Old installations or unreadable forecasts still return timings.
    pub(super) fn read(
        db: &Connection,
        worker: &[u8],
        at: i64,
        now: i64,
        job: &JobTiming,
        completed: &str,
    ) -> Option<Self> {
        let json: String = db
            .query_row(
                &format!(
                    "SELECT estimate FROM job_forecasts
                 WHERE worker=?1 AND id=?4 AND at=?5 AND estimate IS NOT NULL
                   AND (SELECT count(*) FROM launches WHERE worker=?1 AND id=?4
                        AND at>?2 AND at<=?3)=1
                   AND (SELECT count(*) FROM {completed} WHERE id=?4)=1"
                ),
                params![worker, now - RETENTION_SECONDS, now, job.job_id, at],
                |row| row.get(0),
            )
            .ok()?;
        Self::compare(serde_json::from_str(&json).ok()?, job)
    }

    /// Compare matched phases. The worker duration already includes setup, and
    /// a subsequent download is outside the forecast even when it was measured.
    pub fn compare(estimate: TimeEstimate, job: &JobTiming) -> Option<Self> {
        if !estimate.is_valid()
            || estimate.total_ms == 0
            || !job.successful()
            || job.result.as_deref() != Some("success")
            || job.sync_ms.is_some() != estimate.sync_ms.is_some()
            || job
                .submit_details
                .as_ref()
                .is_some_and(|d| d.mode == "mixed")
        {
            return None;
        }
        let mut phases = Vec::with_capacity(5);
        let mut add = |phase, estimated_ms, actual_ms| {
            phases.push(PhaseComparison {
                phase,
                estimated_ms,
                actual_ms,
                delta_ms: delta(actual_ms, estimated_ms)?,
            });
            Some(())
        };
        add(ForecastPhase::Select, estimate.select_ms, job.select_ms?)?;
        add(ForecastPhase::Wait, estimate.wait_ms, job.wait_ms?)?;
        if let Some(sync) = estimate.sync_ms {
            add(ForecastPhase::Sync, sync, job.sync_ms?)?;
        }
        add(ForecastPhase::Submit, estimate.submit_ms, job.submit_ms?)?;
        add(
            ForecastPhase::Worker,
            estimate.worker_ms,
            job.duration_s?.checked_mul(1000)?,
        )?;
        let actual_ms = phases
            .iter()
            .try_fold(0_u64, |sum, p| sum.checked_add(p.actual_ms))?;
        // The median of past totals can differ from the sum of phase medians.
        let delta_ms = delta(actual_ms, estimate.total_ms)?;
        let delta_pct = 100. * delta_ms as f64 / estimate.total_ms as f64;
        let largest_overrun = phases
            .iter()
            .filter(|p| {
                p.delta_ms > 0
                    && (p.phase != ForecastPhase::Worker
                        || !Self::within_worker_resolution(p.delta_ms))
            })
            .max_by_key(|p| p.delta_ms)
            .copied();
        Some(Self {
            estimate,
            actual_ms,
            delta_ms,
            delta_pct,
            phases,
            largest_overrun,
        })
    }
}

#[cfg(test)]
mod tests;
