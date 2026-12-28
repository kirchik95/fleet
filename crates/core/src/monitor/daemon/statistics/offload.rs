//! A comparison needs the same jobs on both sides. A queue of rejected launches
//! and a worker's entire history would give three unrelated phase averages.
use super::*;

impl Endpoint {
    /// Attachments take no additional slot. Keep them out of launch attempts,
    /// phase samples and job totals, including for readers from older clients.
    pub fn record_join(&self, host: &HostConfig, id: &str) -> Result<()> {
        let now = timestamp();
        self.write_statistics(now, |db| {
            db.execute(
                "INSERT INTO joined_requests(worker,at,id) VALUES(?,?,?)",
                params![key(&host.name, &host.ssh), now, id],
            )?;
            Ok(())
        })
    }
}

pub(super) fn joined_requests(
    db: &Connection,
    hash: &[u8],
    from: i64,
    now: i64,
    id: Option<&str>,
) -> Result<u64> {
    let recorded: bool = db
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master
             WHERE type='table' AND name='joined_requests')",
        )?
        .query_row([], |r| r.get(0))?;
    if !recorded {
        return Ok(0);
    }
    Ok(db
        .prepare_cached(
            "SELECT count(*) FROM joined_requests WHERE worker=?1 AND at>?2 AND at<=?3
             AND (?4 IS NULL OR id=?4)",
        )?
        .query_row(params![hash, from, now, id], |r| r.get(0))?)
}

/// Means across the same successful jobs, each with a measured sync.
#[derive(Debug, Serialize)]
pub struct Offload {
    pub jobs: u64,
    pub avg_wait_ms: f64,
    pub avg_sync_ms: f64,
    pub avg_remote_ms: f64,
}

#[derive(Default)]
pub(super) struct Samples {
    jobs: u64,
    wait: f64,
    sync: f64,
    remote: f64,
}

impl Samples {
    pub(super) fn worker(
        &mut self,
        db: &Connection,
        hash: &[u8],
        from: i64,
        now: i64,
    ) -> Result<()> {
        // Match only one accepted launch to one completion per worker and ID.
        // Apply the period to both sides. Do not invent a zero for absent syncs.
        let mut stmt = db.prepare_cached(
            "WITH starts AS (
                SELECT id, wait_ms, sync_ms, submit_ms FROM launches
                WHERE worker=?1 AND at>?2 AND at<=?3 AND outcome='accepted'
                GROUP BY id HAVING count(*)=1
             ), results AS (
                SELECT id, duration, code, kind FROM completed
                LEFT JOIN job_facts USING(worker,finished,id)
                WHERE worker=?1 AND finished>?2 AND finished<=?3
                GROUP BY id HAVING count(*)=1
             )
             SELECT count(*), total(wait_ms), total(sync_ms), total(duration)
             FROM starts JOIN results USING(id)
             WHERE code=0 AND (kind IS NULL OR kind='success')
               AND sync_ms IS NOT NULL AND submit_ms IS NOT NULL",
        )?;
        let (jobs, wait, sync, seconds): (u64, f64, f64, f64) = stmt
            .query_row(params![hash, from, now], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?;
        self.jobs += jobs;
        self.wait += wait;
        self.sync += sync;
        self.remote += seconds * 1000.;
        Ok(())
    }

    pub(super) fn finish(self) -> Option<Offload> {
        if self.jobs == 0 {
            return None;
        }
        Some(Offload {
            jobs: self.jobs,
            avg_wait_ms: self.wait / self.jobs as f64,
            avg_sync_ms: self.sync / self.jobs as f64,
            avg_remote_ms: self.remote / self.jobs as f64,
        })
    }
}

/// A positive difference means Fleet took less time than the local run.
#[derive(Debug, PartialEq, Eq)]
pub struct LocalComparison {
    pub execution_delta_s: i128,
    pub estimated_savings_ms: Option<i64>,
    pub overhead_ms: Option<u64>,
}

impl JobTiming {
    /// Only the timing lookup can establish that a launch and completion match.
    /// Never reconstruct a missing total from a potentially ambiguous set of phases.
    pub fn compare_local(&self, local_seconds: u64) -> Option<LocalComparison> {
        if local_seconds == 0 || !self.successful() {
            return None;
        }
        let remote = self.duration_s?;
        let local = i128::from(local_seconds);
        Some(LocalComparison {
            execution_delta_s: local - i128::from(remote),
            estimated_savings_ms: self
                .observed_total_ms
                .and_then(|ms| i64::try_from(local * 1000 - i128::from(ms)).ok()),
            overhead_ms: self
                .observed_total_ms
                .and_then(|ms| ms.checked_sub(remote.checked_mul(1000)?)),
        })
    }

    /// A stopped command can return zero. Older observations may have only the code.
    pub fn successful(&self) -> bool {
        self.exit_code == Some(0) && self.result.as_deref().is_none_or(|kind| kind == "success")
    }

    /// An estimate from measured phases, not an end-to-end wall clock.
    /// Setup is part of execution. A verified download, if recorded, counts once.
    pub(super) fn phase_sum(&self) -> Option<u64> {
        if !self.successful() {
            return None;
        }
        self.duration_s?
            .checked_mul(1000)?
            .checked_add(self.select_ms?)?
            .checked_add(self.wait_ms?)?
            .checked_add(self.sync_ms?)?
            .checked_add(self.submit_ms?)?
            .checked_add(self.pull_ms.unwrap_or_default())
    }
}
