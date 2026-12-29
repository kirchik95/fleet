//! Accuracy of estimates saved before submission, across the selected workers.
//! Neither job identifiers nor workload keys leave the local database.
use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ForecastAccuracy {
    pub samples: u64,
    /// Median of absolute differences from the forecast, without rounding away short errors.
    pub median_abs_error_ms: u64,
    /// Actual totals in the recorded range, allowing one second for worker rounding.
    pub within_range: u64,
    /// Outside that range and off by at least five seconds and 20% of the forecast.
    pub large_errors: u64,
}

pub(super) fn read(
    db: &Connection,
    workers: &[Vec<u8>],
    from: i64,
    now: i64,
) -> Result<Option<ForecastAccuracy>> {
    if workers.is_empty() {
        return Ok(None);
    }
    let (available, details): (bool, bool) = db.query_row(
        "SELECT count(*) FILTER(WHERE name IN ('job_forecasts','job_facts','launches'))=3,
                count(*) FILTER(WHERE name='submit_details')>0
         FROM sqlite_master WHERE type='table'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if !available {
        return Ok(None);
    }
    let single_method = if details {
        "AND NOT EXISTS (SELECT 1 FROM submit_details d
             WHERE d.worker=s.worker AND d.id=s.id AND d.at=s.at AND d.mode='mixed')"
    } else {
        ""
    };
    let oldest = now - RETENTION_SECONDS;
    let mut args = params![from, oldest, now].to_vec();
    let mut slots = Vec::with_capacity(workers.len());
    for worker in workers {
        args.push(worker);
        slots.push(format!("?{}", args.len()));
    }
    let slots = slots.join(",");
    let completed = completed_for_workers(db, "SELECT worker FROM saved")?;
    // Materialize only candidate keys once, not the saved JSON for every join.
    // Check uniqueness over retention before filtering failures or applying
    // the narrower report period to both sides.
    // A worker can report zero whole seconds. As in stats --job, the saved
    // forecast still applies to that result and its measured client phases.
    let mut stmt = db.prepare(&format!(
        "WITH saved AS MATERIALIZED (
            SELECT worker,id FROM job_forecasts
            WHERE worker IN ({slots}) AND at>?1 AND at<=?3
              AND id!='' AND estimate IS NOT NULL
         ), starts AS (
            SELECT worker,id,at,select_ms,wait_ms,sync_ms,submit_ms FROM launches
            WHERE worker IN (SELECT worker FROM saved) AND at>?2 AND at<=?3
              AND (worker,id) IN (SELECT worker,id FROM saved)
            GROUP BY worker,id HAVING count(*)=1 AND outcome='accepted' AND pressure IS NULL
         ), results AS (
            SELECT worker,id,duration,code,kind,setup_s FROM {completed}
            LEFT JOIN job_facts USING(worker,id,finished)
            WHERE (worker,id) IN (SELECT worker,id FROM saved)
            GROUP BY worker,id HAVING count(*)=1 AND local_end>?1 AND duration BETWEEN 0 AND finished
         )
         SELECT estimate,select_ms,wait_ms,sync_ms,submit_ms,duration,code,kind,setup_s
         FROM starts s JOIN job_forecasts USING(worker,id,at) JOIN results USING(worker,id)
         WHERE code=0 AND kind='success' {single_method}"
    ))?;
    let mut rows = stmt.query(args.as_slice())?;
    let mut errors = Vec::new();
    let mut report = ForecastAccuracy::default();
    while let Some(row) = rows.next()? {
        let Some(result) = comparison(row) else {
            continue;
        };
        let f = result.estimate;
        let error = result.delta_ms.unsigned_abs();
        errors.push(error);
        if (f.low_ms.saturating_sub(1_000)..=f.high_ms.saturating_add(1_000))
            .contains(&result.actual_ms)
        {
            report.within_range += 1;
        } else if error >= f.total_ms.div_ceil(5).max(5_000) {
            report.large_errors += 1;
        }
    }
    let n = errors.len();
    if n == 0 {
        return Ok(None);
    }
    report.samples = n as u64;
    let (lower, middle, _) = errors.select_nth_unstable(n / 2);
    report.median_abs_error_ms = if n.is_multiple_of(2) {
        u64::midpoint(*lower.iter().max().expect("nonempty lower half"), *middle)
    } else {
        *middle
    };
    Ok(Some(report))
}

fn comparison(row: &rusqlite::Row<'_>) -> Option<ForecastResult> {
    let estimate: TimeEstimate = serde_json::from_str(&row.get::<_, String>(0).ok()?).ok()?;
    let seconds: u64 = row.get(5).ok()?;
    let setup_s: Option<u64> = row.get(8).ok()?;
    if estimate.worker_ms == 0 || setup_s.is_some_and(|s| s > seconds) {
        return None;
    }
    let job = JobTiming {
        select_ms: row.get(1).ok()?,
        wait_ms: row.get(2).ok()?,
        sync_ms: row.get(3).ok()?,
        submit_ms: row.get(4).ok()?,
        duration_s: Some(seconds),
        exit_code: row.get(6).ok()?,
        result: row.get(7).ok()?,
        ..Default::default()
    };
    ForecastResult::compare(estimate, &job)
}

#[cfg(test)]
mod tests;
