//! Only a worker hash, an opaque workload digest, launch IDs and measurements
//! enter the local index. The caller checks any IDs from the worker's history.
use super::*;
use serde::Deserialize;

mod speed;

const MIN_SAMPLES: usize = 3;
const MAX_SAMPLES: usize = 30;

/// A description of the sample behind a forecast. Worker selection does not use it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ForecastConfidence {
    Low,
    Medium,
    High,
}

/// A pre-launch observation. Presence does not imply the build will reuse it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum CacheSignal {
    #[default]
    NotApplicable = 0,
    Missing = 2,
    Present = 3,
    #[serde(other)]
    Unknown = 1,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheState {
    pub cargo: CacheSignal,
    pub images: CacheSignal,
}

impl CacheState {
    // Two bits per signal. Zero means no applicable cache, including old rows.
    fn code(self) -> u8 {
        self.cargo as u8 | ((self.images as u8) << 2)
    }

    pub fn known(self) -> bool {
        self.cargo != CacheSignal::Unknown && self.images != CacheSignal::Unknown
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeEstimate {
    pub samples: u32,
    /// Median of phase sums, adjusted for sustained changes in sync speed.
    /// Individual phase medians need not add up.
    pub total_ms: u64,
    pub select_ms: u64,
    pub wait_ms: u64,
    pub sync_ms: Option<u64>,
    pub submit_ms: u64,
    /// Includes setup. No download or unmeasured gap is added.
    pub worker_ms: u64,
    pub setup_ms: Option<u64>,
    /// Minimum and maximum observed totals, including unusually slow runs.
    pub low_ms: u64,
    pub high_ms: u64,
}

impl TimeEstimate {
    /// Use the larger deviation from the median so that a single slow run
    /// matters even when all other runs agree. Worker durations have one-second
    /// resolution, so a narrow observed range cannot imply greater precision.
    pub fn confidence(&self) -> ForecastConfidence {
        if !self.is_valid() {
            return ForecastConfidence::Low;
        }
        let deviation = (self.total_ms - self.low_ms)
            .max(self.high_ms - self.total_ms)
            .max(1_000);
        if self.samples >= 8 && deviation <= self.total_ms / 10 {
            ForecastConfidence::High
        } else if self.samples >= 5 && deviation <= self.total_ms / 5 {
            ForecastConfidence::Medium
        } else {
            ForecastConfidence::Low
        }
    }

    /// Invariants shared by statistics readers and consumers of CLI JSON.
    pub fn is_valid(&self) -> bool {
        (MIN_SAMPLES..=MAX_SAMPLES).contains(&(self.samples as usize))
            && self.low_ms <= self.total_ms
            && self.total_ms <= self.high_ms
            && self.select_ms <= self.total_ms
            && self.wait_ms <= self.total_ms
            && self.sync_ms.is_none_or(|ms| ms <= self.total_ms)
            && self.submit_ms <= self.total_ms
            && self.worker_ms <= self.total_ms
            && self.setup_ms.is_none_or(|ms| ms <= self.worker_ms)
    }
}

pub(super) fn prune(db: &Connection, oldest: i64) -> Result<()> {
    db.execute("DELETE FROM job_forecasts WHERE at<?", [oldest])?;
    db.execute("DELETE FROM sync_payloads WHERE at<?", [oldest])?;
    db.execute("DELETE FROM forecast_cache WHERE at<?", [oldest])?;
    Ok(())
}

/// Persist the original estimate in the transaction recording the launch.
/// Even without an estimate, the digest lets future runs find this sample.
pub(super) fn record(
    db: &Connection,
    worker: &[u8],
    id: &str,
    at: i64,
    workload: &[u8; 32],
    estimate: Option<&TimeEstimate>,
    cache: CacheState,
) -> Result<()> {
    // An older writer can own the hourly retention pass.
    prune(db, at - RETENTION_SECONDS)?;
    let snapshot = estimate
        .filter(|_| cache.known())
        .map(serde_json::to_string)
        .transpose()?;
    let inserted = db.execute(
        "INSERT OR IGNORE INTO job_forecasts(worker,id,at,workload,estimate)
         VALUES(?,?,?,?,?)",
        params![worker, id, at, workload.as_slice(), snapshot],
    )?;
    if inserted != 0 && cache.code() != 0 {
        db.execute(
            "INSERT INTO forecast_cache(worker,id,at,state) VALUES(?,?,?,?)",
            params![worker, id, at, cache.code()],
        )?;
    }
    Ok(())
}

impl Endpoint {
    /// One local, read-only snapshot. An indexed workload takes precedence over
    /// history supplied by the caller, even when the indexed key differs.
    pub fn forecast(
        &self,
        host: &HostConfig,
        workload: &[u8; 32],
        history: &[String],
        sync: bool,
    ) -> Result<Option<TimeEstimate>> {
        // Freezing an optional estimate must not delay a real submission.
        self.forecast_with_wait(host, workload, history, sync, Duration::from_millis(15))
    }

    /// Previews share a short lock-wait budget across all eligible workers.
    pub fn forecast_with_wait(
        &self,
        host: &HostConfig,
        workload: &[u8; 32],
        history: &[String],
        sync: bool,
        wait: Duration,
    ) -> Result<Option<TimeEstimate>> {
        self.forecast_with_cache(host, workload, history, sync, CacheState::default(), wait)
    }

    /// Keep the workload key stable across cache states. A later unsuccessful
    /// attempt still invalidates earlier successes, even in a different state.
    pub fn forecast_with_cache(
        &self,
        host: &HostConfig,
        workload: &[u8; 32],
        history: &[String],
        sync: bool,
        cache: CacheState,
        wait: Duration,
    ) -> Result<Option<TimeEstimate>> {
        if !cache.known() {
            return Ok(None);
        }
        let Some(mut conn) = self.stats_db(false)? else {
            return Ok(None);
        };
        conn.busy_timeout(wait)?;
        let db = conn.transaction()?;
        let (timings, indexed, details, payloads, cache_table): (bool, bool, bool, bool, bool) = db
            .query_row(
                "SELECT count(*) FILTER(WHERE name IN ('launches','completed','job_facts'))=3,
                    count(*) FILTER(WHERE name='job_forecasts')>0,
                    count(*) FILTER(WHERE name='submit_details')>0,
                    count(*) FILTER(WHERE name='sync_payloads')>0,
                    count(*) FILTER(WHERE name='forecast_cache')>0
             FROM sqlite_master WHERE type='table'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )?;
        if !timings || (!indexed && history.is_empty()) {
            return Ok(None);
        }
        let same_cache = if cache_table {
            "COALESCE((SELECT state FROM forecast_cache c
              WHERE c.worker=?1 AND c.id=s.id AND c.at=indexed_at),0)=?8"
        } else {
            "?8=0"
        };
        let completed = completed_in_period(&db)?;
        let candidates = if indexed {
            "SELECT id,at FROM job_forecasts
             WHERE worker=?1 AND workload=?4 AND at>?2 AND at<=?3
             UNION SELECT value,NULL FROM json_each(?5)
             WHERE value!='' AND NOT EXISTS (
                 SELECT 1 FROM job_forecasts WHERE worker=?1 AND id=value
             )"
        } else {
            "SELECT DISTINCT value,NULL FROM json_each(?5) WHERE value!=''"
        };
        let single_method = if details {
            "NOT EXISTS (SELECT 1 FROM submit_details d
             WHERE d.worker=?1 AND d.id=s.id AND d.at=s.at AND d.mode='mixed')"
        } else {
            "1"
        };
        let payload = if sync && payloads && indexed {
            "(SELECT bytes FROM sync_payloads p
              WHERE p.worker=?1 AND p.id=r.id AND p.at=r.at)"
        } else {
            "NULL"
        };
        // Group before filtering outcomes. Repeated IDs cannot match a launch
        // to a result, even if only one of the results succeeded. Check
        // overlap on the worker clock against every known completion. Another
        // job can overlap a sample even if its own finish is outside the local
        // report period. Concurrent and retried failures remain visible.
        let mut stmt = db.prepare(&format!(
            "WITH candidates(id,indexed_at) AS ({candidates}),
             starts AS (
                SELECT id, at, select_ms, wait_ms, sync_ms, submit_ms, pressure
                FROM launches WHERE worker=?1 AND at>?2 AND at<=?3
                  AND id IN (SELECT id FROM candidates)
                GROUP BY id HAVING count(*)=1 AND outcome='accepted'
             ), results AS (
                SELECT id, finished, duration, code, kind, setup_s
                FROM {completed} LEFT JOIN job_facts USING(worker,finished,id)
                WHERE id IN (SELECT id FROM candidates)
                GROUP BY id HAVING count(*)=1
             ), recent AS (
                SELECT s.id, s.at, finished, select_ms, wait_ms, sync_ms, submit_ms,
                       duration, setup_s, pressure IS NULL AND {single_method} AS clean,
                       code=0 AND kind='success' AND duration>0 AS measured_success
                FROM starts s JOIN results USING(id) JOIN candidates USING(id)
                WHERE (indexed_at IS NULL OR indexed_at=s.at)
                  AND (sync_ms IS NOT NULL)=?6
                  AND (({same_cache}) OR code<>0 OR kind<>'success' OR duration<=0)
                ORDER BY finished DESC, measured_success ASC, s.at DESC, s.id DESC LIMIT ?7
             )
             SELECT select_ms, wait_ms, sync_ms, submit_ms, duration, setup_s,
                    clean AND NOT EXISTS (
                       SELECT 1 FROM completed o
                       WHERE o.worker=?1 AND o.id<>r.id
                         AND r.duration>0 AND o.duration BETWEEN 1 AND o.finished
                         AND o.finished>r.finished-r.duration
                         AND o.finished-o.duration<r.finished
                    ), measured_success, {payload} AS payload_bytes
             FROM recent r ORDER BY finished DESC, measured_success ASC, at DESC, id DESC"
        ))?;
        let now = timestamp();
        let worker = key(&host.name, &host.ssh);
        let mut read = |ids: &[String]| -> Result<Option<TimeEstimate>> {
            let mut rows = stmt.query(params![
                worker,
                now - RETENTION_SECONDS,
                now,
                workload.as_slice(),
                serde_json::to_string(ids)?,
                sync,
                MAX_SAMPLES,
                cache.code(),
            ])?;
            let mut runs = Vec::new();
            while let Some(row) = rows.next()? {
                // A zero-second run is below the worker clock's resolution.
                // Like a failure, it rules out earlier samples even when
                // supplementing the index with IDs from older clients.
                match row.get::<_, Option<bool>>(7)? {
                    Some(false) => break,
                    None => continue,
                    Some(true) => {}
                }
                if row.get::<_, bool>(6)?
                    && let Some(run) = Run::read(row)
                {
                    runs.push(run);
                }
            }
            Ok(estimate(&runs))
        };
        // A preview should match the estimate saved at launch. Only fall
        // back to verified legacy IDs if the index cannot provide one.
        if indexed
            && !history.is_empty()
            && let Some(local) = read(&[])?
        {
            return Ok(Some(local));
        }
        read(history)
    }
}

struct Run {
    total: u64,
    select: u64,
    wait: u64,
    sync: Option<u64>,
    sync_bytes: Option<u64>,
    submit: u64,
    worker: u64,
    setup: Option<u64>,
}

impl Run {
    fn read(row: &rusqlite::Row<'_>) -> Option<Self> {
        // Invalid, negative, missing or overflowing measurements cannot be
        // used as zero-length phases.
        let select: u64 = row.get(0).ok()?;
        let wait: u64 = row.get(1).ok()?;
        let sync: Option<u64> = row.get(2).ok()?;
        let submit: u64 = row.get(3).ok()?;
        let worker = row.get::<_, u64>(4).ok()?.checked_mul(1000)?;
        let setup = match row.get::<_, Option<u64>>(5).ok()? {
            Some(s) => Some(s.checked_mul(1000)?),
            None => None,
        };
        if setup.is_some_and(|ms| ms > worker) {
            return None;
        }
        let total = select
            .checked_add(wait)?
            .checked_add(submit)?
            .checked_add(worker)?;
        let total = match sync {
            Some(ms) => total.checked_add(ms)?,
            None => total,
        };
        Some(Self {
            total,
            select,
            wait,
            sync,
            sync_bytes: row.get("payload_bytes").ok(),
            submit,
            worker,
            setup,
        })
    }
}

fn median(mut times: Vec<u64>) -> u64 {
    times.sort_unstable();
    u64::midpoint(times[(times.len() - 1) / 2], times[times.len() / 2])
}

fn estimate(runs: &[Run]) -> Option<TimeEstimate> {
    let n = runs.len();
    if n < MIN_SAMPLES {
        return None;
    }
    let phase = |value: fn(&Run) -> u64| median(runs.iter().map(value).collect());
    let optional = |value: fn(&Run) -> Option<u64>| {
        runs.iter()
            .map(value)
            .collect::<Option<Vec<_>>>()
            .map(median)
    };
    let mut estimate = TimeEstimate {
        samples: n as u32,
        total_ms: phase(|r| r.total),
        select_ms: phase(|r| r.select),
        wait_ms: phase(|r| r.wait),
        sync_ms: optional(|r| r.sync),
        submit_ms: phase(|r| r.submit),
        worker_ms: phase(|r| r.worker),
        setup_ms: optional(|r| r.setup),
        low_ms: runs.iter().map(|r| r.total).min()?,
        high_ms: runs.iter().map(|r| r.total).max()?,
    };
    speed::adjust(&mut estimate, runs);
    Some(estimate)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: [u8; 32] = [7; 32];

    fn fixture() -> (tempfile::TempDir, Endpoint, HostConfig) {
        let dir = tempfile::tempdir().unwrap();
        let db = Endpoint::new(dir.path(), "hosts".as_ref(), "ssh".as_ref());
        let host = HostConfig {
            name: "one".into(),
            ssh: "private@target".into(),
            ..Default::default()
        };
        (dir, db, host)
    }

    fn launch() -> Launch {
        Launch {
            select: Duration::from_millis(100),
            wait: Duration::from_millis(200),
            submit: Some(Duration::from_millis(300)),
            ..Default::default()
        }
    }

    fn job(id: &str, finished_at: i64, duration_s: u64) -> HistoryJob {
        HistoryJob {
            id: id.into(),
            finished_at,
            duration_s,
            cmd: "private-command".into(),
            ..Default::default()
        }
    }

    fn save(ep: &Endpoint, host: &HostConfig, launch: &Launch, job: &HistoryJob) {
        ep.record_launch(Some(host), Some(&job.id), "user", Outcome::Accepted, launch)
            .unwrap();
        ep.record_result(host, job, None).unwrap();
    }

    #[test]
    fn forecasts_match_both_cache_signals_and_keep_failures_across_states() {
        use CacheSignal::{Missing, Present, Unknown};
        for zero in [false, true] {
            let (_dir, ep, h) = fixture();
            let now = timestamp() - 1500;
            let cold = CacheState {
                cargo: Missing,
                images: Present,
            };
            let warm = CacheState {
                cargo: Present,
                images: Present,
            };
            let no_images = CacheState {
                cargo: Present,
                images: Missing,
            };
            let unknown = CacheState {
                cargo: Unknown,
                images: Present,
            };
            let mut launch = launch();
            launch.sync = Some(Duration::from_secs(1));
            launch.submission.set_forecast(KEY, None);
            let read = |state| {
                ep.forecast_with_cache(&h, &KEY, &[], true, state, Duration::ZERO)
                    .unwrap()
            };
            for (i, state, seconds) in [
                (0, cold, 40),
                (1, warm, 8),
                (2, warm, 9),
                (3, no_images, 30),
                (4, cold, 41),
                (5, no_images, 32),
                (6, unknown, 10),
                (7, cold, 42),
                (8, unknown, 11),
                (9, warm, 10),
                (10, unknown, 12),
            ] {
                launch.submission.set_forecast_cache(state);
                save(
                    &ep,
                    &h,
                    &launch,
                    &job(&format!("run-{i}"), now + 60 * i, seconds),
                );
            }
            assert_eq!(read(cold).unwrap().worker_ms, 41_000);
            let fast = read(warm).unwrap();
            assert_eq!((fast.samples, fast.worker_ms), (3, 9000));
            assert!(read(no_images).is_none());
            assert!(read(unknown).is_none());
            assert!(read(CacheState::default()).is_none());
            // A bad observation in a different state still ends every streak.
            let mut failure = job("bad", now + 800, if zero { 0 } else { 6 });
            if !zero {
                failure.exit_code = 1;
            }
            save(&ep, &h, &launch, &failure);
            assert!(read(cold).is_none() && read(warm).is_none());
        }
    }

    #[test]
    fn old_cacheless_index_is_only_usable_for_unaffected_forecasts() {
        let (_dir, ep, h) = fixture();
        let now = timestamp() - 300;
        let mut launch = launch();
        launch.submission.set_forecast(KEY, None);
        for i in 0..3 {
            save(
                &ep,
                &h,
                &launch,
                &job(&format!("legacy-{i}"), now + 60 * i, 20),
            );
        }
        let db = ep.stats_db(true).unwrap().unwrap();
        db.execute_batch("DROP TABLE forecast_cache").unwrap();
        let state = CacheState {
            images: CacheSignal::Missing,
            ..Default::default()
        };
        assert!(
            ep.forecast_with_cache(&h, &KEY, &[], false, state, Duration::ZERO)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            ep.forecast(&h, &KEY, &[], false).unwrap().unwrap().samples,
            3
        );
        assert!(db.prepare("SELECT * FROM forecast_cache").is_err());
    }

    #[test]
    fn preview_distinguishes_an_exclusive_lock_from_empty_history() {
        let (_dir, ep, h) = fixture();
        let read = || ep.forecast_with_wait(&h, &KEY, &[], false, Duration::ZERO);
        assert!(read().unwrap().is_none());
        let db = ep.stats_db(true).unwrap().unwrap();
        db.execute_batch(include_str!("schema.sql")).unwrap();
        db.execute_batch("BEGIN EXCLUSIVE").unwrap();
        assert!(read().is_err());
        db.execute_batch("ROLLBACK").unwrap();
        assert!(read().unwrap().is_none());
    }

    #[test]
    fn forecast_combines_matching_ids_without_leaking_other_keys_or_commands() {
        let (_dir, ep, h) = fixture();
        let mut launch = launch();
        let now = timestamp() - 10;
        save(&ep, &h, &launch, &job("legacy", now - 60, 10));
        launch.submission.set_forecast(KEY, None);
        save(&ep, &h, &launch, &job("indexed", now - 40, 9));
        save(&ep, &h, &launch, &job("both", now - 20, 11));
        launch.submission.set_forecast([8; 32], None);
        save(&ep, &h, &launch, &job("different", now, 8));

        let history = ["legacy", "legacy", "both", "different"].map(String::from);
        assert!(ep.forecast(&h, &KEY, &[], false).unwrap().is_none());
        assert!(ep.forecast(&h, &KEY, &history, true).unwrap().is_none());
        let replacement = HostConfig {
            ssh: "new".into(),
            ..h.clone()
        };
        assert!(
            ep.forecast(&replacement, &KEY, &history, false)
                .unwrap()
                .is_none()
        );
        let estimate = ep.forecast(&h, &KEY, &history, false).unwrap().unwrap();
        assert_eq!(
            estimate,
            TimeEstimate {
                samples: 3,
                total_ms: 10_600,
                select_ms: 100,
                wait_ms: 200,
                submit_ms: 300,
                sync_ms: None,
                worker_ms: 10_000,
                setup_ms: None,
                low_ms: 9_600,
                high_ms: 11_600,
            }
        );
        launch.submission.set_forecast(KEY, Some(estimate.clone()));
        ep.record_launch(Some(&h), Some("next"), "user", Outcome::Accepted, &launch)
            .unwrap();
        launch.submission.set_forecast([8; 32], None);
        ep.record_launch(Some(&h), Some("next"), "user", Outcome::Accepted, &launch)
            .unwrap();
        let db = ep.stats_db(false).unwrap().unwrap();
        let stored: String = db
            .query_row(
                "SELECT estimate FROM job_forecasts JOIN launches USING(worker,id,at)
             WHERE id='next' AND workload=?1 LIMIT 1",
                [KEY.as_slice()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            serde_json::from_str::<TimeEstimate>(&stored).unwrap(),
            estimate
        );
        let raw = fs::read(ep.socket.with_extension("sqlite3")).unwrap();
        let text = String::from_utf8_lossy(&raw);
        assert!(!text.contains("private-command") && !text.contains("private@target"));
    }

    #[test]
    fn forecast_preview_uses_legacy_ids_only_until_the_index_is_ready() {
        let (_dir, ep, h) = fixture();
        let mut launch = Launch {
            submit: Some(Duration::ZERO),
            ..Default::default()
        };
        let now = timestamp() - 1000;
        let mut history = Vec::new();
        for i in 1..=10 {
            let id = format!("legacy-{i}");
            save(&ep, &h, &launch, &job(&id, now + i * 60, 60));
            history.push(id);
        }
        launch.submission.set_forecast(KEY, None);
        let read = |ids: &[String]| ep.forecast(&h, &KEY, ids, false).unwrap();
        save(&ep, &h, &launch, &job("one", now + 640, 40));
        save(&ep, &h, &launch, &job("two", now + 680, 40));
        assert!(read(&[]).is_none());
        let preview = read(&history).unwrap();
        assert_eq!((preview.samples, preview.total_ms), (12, 60_000));

        save(&ep, &h, &launch, &job("three", now + 720, 40));
        let at_launch = read(&[]).unwrap();
        assert_eq!((at_launch.samples, at_launch.total_ms), (3, 40_000));
        assert_eq!(read(&history).unwrap(), at_launch);

        // Falling back after a failure must not resurrect old successes.
        let mut failed = job("failed", now + 760, 40);
        failed.exit_code = 1;
        save(&ep, &h, &launch, &failed);
        assert!(read(&[]).is_none());
        assert!(read(&history).is_none());
    }

    #[test]
    fn zero_seconds_ends_the_forecast_series_but_preserves_the_saved_comparison() {
        let (_dir, ep, h) = fixture();
        let now = timestamp() - 200;
        let mut launch = launch();
        let legacy = ["old-a", "old-b", "old-c"].map(String::from);
        let read = |ids: &[String]| ep.forecast(&h, &KEY, ids, false).unwrap();
        for (i, id) in legacy.iter().enumerate() {
            save(&ep, &h, &launch, &job(id, now + i as i64 * 10, 5));
        }
        launch.submission.set_forecast(KEY, None);
        for (id, offset) in [("a", 30), ("b", 40), ("c", 50)] {
            save(&ep, &h, &launch, &job(id, now + offset, 5));
        }
        let original = read(&[]).unwrap();
        launch.submission.set_forecast(KEY, Some(original.clone()));
        save(&ep, &h, &launch, &job("instant", now + 60, 0));
        let current = ep.job_timing(&h, "instant", 1).unwrap().unwrap();
        assert_eq!(current.duration_s, Some(0));
        assert_eq!(current.forecast_result.unwrap().estimate, original);

        // Neither the preview nor the next submission can use older runs,
        // even though the client measured nonzero launch overhead.
        for (id, offset) in [("new-a", 70), ("new-b", 80), ("new-c", 90)] {
            let at_launch = read(&[]);
            assert!(at_launch.is_none());
            assert!(read(&legacy).is_none());
            launch.submission.set_forecast(KEY, at_launch);
            save(&ep, &h, &launch, &job(id, now + offset, 2));
            assert!(
                ep.job_timing(&h, id, 1)
                    .unwrap()
                    .unwrap()
                    .forecast_result
                    .is_none()
            );
        }
        let after = read(&[]).unwrap();
        assert_eq!((after.samples, after.total_ms), (3, 2600));
        assert_eq!(read(&legacy).unwrap(), after);
    }

    #[test]
    fn zero_seconds_cannot_supply_a_missing_legacy_or_indexed_sample() {
        let (_dir, ep, h) = fixture();
        let now = timestamp() - 100;
        let mut launch = launch();
        let history = ["a", "b", "c"].map(String::from);
        for (i, id) in history.iter().enumerate() {
            save(&ep, &h, &launch, &job(id, now + i as i64, 0));
        }
        assert!(ep.forecast(&h, &KEY, &history, false).unwrap().is_none());
        launch.submission.set_forecast(KEY, None);
        for (id, offset) in [("d", 10), ("e", 20), ("f", 30)] {
            save(&ep, &h, &launch, &job(id, now + offset, 0));
        }
        assert!(ep.forecast(&h, &KEY, &[], false).unwrap().is_none());
    }

    #[test]
    fn forecast_indexes_only_confirmed_launches_with_a_host_and_an_id() {
        let (_dir, ep, h) = fixture();
        let mut launch = launch();
        launch.submission.set_forecast(KEY, None);
        for (host, id, outcome) in [
            (Some(&h), Some("refused"), Outcome::Rejected),
            (Some(&h), Some("unknown"), Outcome::Unconfirmed),
            (None, Some("no-host"), Outcome::Accepted),
            (Some(&h), None, Outcome::Accepted),
            (Some(&h), Some(""), Outcome::Accepted),
        ] {
            ep.record_launch(host, id, "user", outcome, &launch)
                .unwrap();
        }
        let db = ep.stats_db(false).unwrap().unwrap();
        let count: usize = db
            .query_row("SELECT count(*) FROM job_forecasts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn sync_speed_uses_the_same_history_for_preview_and_saved_estimate() {
        let (_dir, ep, h) = fixture();
        let mut launch = launch();
        launch.submission.set_forecast(KEY, None);
        launch.submission.set_sync_bytes(4 * 1024 * 1024);
        let now = timestamp() - 150;
        for i in 0..7 {
            launch.sync = Some(Duration::from_secs(if i < 4 { 4 } else { 1 }));
            save(
                &ep,
                &h,
                &launch,
                &job(&format!("sync-{i}"), now + i * 10, 2),
            );
        }
        let preview = ep
            .forecast_with_wait(&h, &KEY, &[], true, Duration::ZERO)
            .unwrap()
            .unwrap();
        assert_eq!((preview.sync_ms, preview.total_ms), (Some(1000), 3600));
        assert_eq!(
            (preview.samples, preview.low_ms, preview.high_ms),
            (7, 3600, 6600)
        );
        assert!(preview.is_valid());
        assert_eq!(ep.forecast(&h, &KEY, &[], true).unwrap().unwrap(), preview);

        // Measurements from another occurrence of a reused job ID cannot
        // account for this launch's sync. A mismatched timestamp fails closed.
        let db = ep.stats_db(true).unwrap().unwrap();
        db.execute("UPDATE sync_payloads SET at=at-1 WHERE id='sync-6'", [])
            .unwrap();
        let unadjusted = ep.forecast(&h, &KEY, &[], true).unwrap().unwrap();
        assert_eq!(
            (unadjusted.sync_ms, unadjusted.total_ms),
            (Some(4000), 6600)
        );
        db.execute("UPDATE sync_payloads SET at=at+1 WHERE id='sync-6'", [])
            .unwrap();

        // The next launch moves zero bytes. This changes future evidence,
        // never the prediction attached to the launch itself.
        launch.sync = Some(Duration::from_millis(100));
        launch.submission.set_forecast(KEY, Some(preview.clone()));
        launch.submission.set_sync_bytes(0);
        save(&ep, &h, &launch, &job("cached", now + 80, 2));
        let timing = ep.job_timing(&h, "cached", 1).unwrap().unwrap();
        assert_eq!(timing.forecast_result.unwrap().estimate, preview);
        let next = ep.forecast(&h, &KEY, &[], true).unwrap().unwrap();
        assert_eq!((next.sync_ms, next.total_ms), (Some(2500), 5100));
    }

    #[test]
    fn sync_payload_history_handles_legacy_databases_zero_unknown_and_pruning() {
        let (_dir, ep, h) = fixture();
        let now = timestamp() - 100;
        let mut launch = launch();
        launch.sync = Some(Duration::from_secs(2));
        launch.submission.set_forecast(KEY, None);
        save(&ep, &h, &launch, &job("missing", now, 2));
        launch.submission.set_sync_bytes(u64::MAX);
        save(&ep, &h, &launch, &job("overflow", now + 10, 2));
        launch.submission.set_sync_bytes(0);
        save(&ep, &h, &launch, &job("empty", now + 20, 2));
        let db = ep.stats_db(true).unwrap().unwrap();
        let count = || {
            db.query_row("SELECT COUNT(*) FROM sync_payloads", [], |r| {
                r.get::<_, u64>(0)
            })
            .unwrap()
        };
        assert_eq!(count(), 1);
        let bytes: u64 = db
            .query_row(
                "SELECT bytes FROM sync_payloads WHERE id='empty'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(bytes, 0);
        let read = || ep.forecast(&h, &KEY, &[], true).unwrap().unwrap();
        let baseline = read();
        assert_eq!((baseline.samples, baseline.sync_ms), (3, Some(2000)));
        db.execute_batch("DROP TABLE sync_payloads").unwrap();
        assert_eq!(read(), baseline);
        assert!(db.prepare("SELECT * FROM sync_payloads").is_err());
        launch.submission.set_sync_bytes(2_000_000);
        save(&ep, &h, &launch, &job("first", now + 30, 2));
        assert_eq!(count(), 1);
        db.execute("UPDATE sync_payloads SET at=?1", [now - RETENTION_SECONDS])
            .unwrap();
        save(&ep, &h, &launch, &job("second", now + 40, 2));
        assert_eq!(count(), 1);
        ep.record_at(vec![], timestamp() + 31 * DAY).unwrap();
        assert_eq!(count(), 0);
    }

    #[test]
    fn forecast_uses_median_of_totals_and_does_not_count_setup_twice() {
        let (_dir, ep, h) = fixture();
        let mut launch = launch();
        launch.submission.set_forecast(KEY, None);
        let now = timestamp() - 5;
        for (id, end, seconds, sync, wait) in [
            ("a", now - 60, 9, 1, 3),
            ("b", now - 40, 9, 3, 1),
            ("c", now - 20, 10, 1, 1),
        ] {
            launch.sync = Some(Duration::from_secs(sync));
            launch.wait = Duration::from_secs(wait);
            let mut j = job(id, end, seconds);
            j.setup_s = Some(2);
            save(&ep, &h, &launch, &j);
        }
        let estimate = ep.forecast(&h, &KEY, &[], true).unwrap().unwrap();
        assert!(estimate.is_valid());
        assert_eq!(estimate.samples, 3);
        assert_eq!(estimate.total_ms, 13_400);
        assert_eq!((estimate.low_ms, estimate.high_ms), (12_400, 13_400));
        assert_eq!((estimate.wait_ms, estimate.sync_ms), (1000, Some(1000)));
        assert_eq!((estimate.worker_ms, estimate.setup_ms), (9000, Some(2000)));
        assert!(ep.forecast(&h, &KEY, &[], false).unwrap().is_none());
        save(&ep, &h, &launch, &job("legacy-setup", now, 10));
        assert_eq!(
            ep.forecast(&h, &KEY, &[], true).unwrap().unwrap().setup_ms,
            None
        );
    }

    #[test]
    fn forecast_keeps_the_full_range_when_the_latest_runs_slow_down() {
        let (_dir, ep, h) = fixture();
        let mut launch = launch();
        launch.submission.set_forecast(KEY, None);
        let now = timestamp() - 3000;
        let read = || ep.forecast(&h, &KEY, &[], false).unwrap().unwrap();
        save(&ep, &h, &launch, &job("one", now, 60));
        save(&ep, &h, &launch, &job("two", now + 60, 60));
        save(&ep, &h, &launch, &job("slow", now + 660, 600));
        let short = read();
        assert_eq!(
            (short.samples, short.total_ms, short.high_ms),
            (3, 60_600, 600_600)
        );
        for i in 1..=5 {
            save(
                &ep,
                &h,
                &launch,
                &job(&format!("old-{i}"), now - i * 60, 60),
            );
        }
        save(&ep, &h, &launch, &job("slower", now + 1260, 600));
        save(&ep, &h, &launch, &job("latest", now + 1860, 600));
        let full = read();
        assert_eq!((full.samples, full.total_ms), (10, 60_600));
        assert_eq!((full.low_ms, full.high_ms), (60_600, 600_600));
    }

    #[test]
    fn forecast_excludes_concurrent_jobs_after_checking_unique_ids() {
        let (_dir, ep, h) = fixture();
        let mut launch = launch();
        launch.submission.set_forecast(KEY, None);
        let now = timestamp() - 200;
        let read = || ep.forecast(&h, &KEY, &[], false).unwrap();
        for (id, offset) in [("a", 10), ("b", 20), ("c", 30)] {
            save(&ep, &h, &launch, &job(id, now + offset, 10));
        }
        save(&ep, &h, &launch, &job("contended", now + 120, 90));
        let other = HostConfig {
            ssh: "other".into(),
            ..h.clone()
        };
        ep.record_result(&other, &job("parallel", now + 100, 100), None)
            .unwrap();
        ep.record_result(&h, &job("instant", now + 15, 0), None)
            .unwrap();
        ep.record_result(&h, &job("adjacent", now + 125, 5), None)
            .unwrap();
        assert_eq!(read().unwrap().samples, 4);

        // A different workload with no local launch still competes for the worker.
        ep.record_result(&h, &job("parallel", now + 70, 10), None)
            .unwrap();
        let alone = read().unwrap();
        assert_eq!((alone.samples, alone.high_ms), (3, 10_600));

        // One of the two results for 'a' overlaps. Both must be ineligible.
        ep.record_result(&h, &job("a", now + 65, 5), None).unwrap();
        assert!(read().is_none());
    }

    #[test]
    fn forecast_rejects_overlap_with_a_result_ahead_of_the_client_clock() {
        let (_dir, ep, h) = fixture();
        let mut launch = launch();
        launch.submission.set_forecast(KEY, None);
        let now = timestamp();
        for (id, ago) in [("a", 300), ("b", 200), ("c", 0)] {
            save(&ep, &h, &launch, &job(id, now - ago, 100));
        }
        let read = || ep.forecast(&h, &KEY, &[], false).unwrap();
        assert_eq!(read().unwrap().samples, 3);

        // The worker has already reported this job, but the client cannot
        // include it in the period yet. Its first 20 s overlap job c.
        ep.record_result(&h, &job("parallel", now + 60, 80), None)
            .unwrap();
        assert!(read().is_none());
        let report = ep.report_at(&[h], 30, now).unwrap().analytics;
        assert_eq!((report.completed, report.compute_seconds), (3, 300));
    }

    #[test]
    fn forecast_checks_overlap_before_the_start_of_the_retention_window() {
        let (_dir, ep, h) = fixture();
        let mut launch = launch();
        launch.submission.set_forecast(KEY, None);
        let now = timestamp();
        let start = now - RETENTION_SECONDS;
        save(&ep, &h, &launch, &job("a", start + 600, 700));
        save(&ep, &h, &launch, &job("b", now - 60, 20));
        save(&ep, &h, &launch, &job("c", now - 30, 20));
        let read = || ep.forecast(&h, &KEY, &[], false).unwrap();
        assert_eq!(read().unwrap().samples, 3);

        // An older writer may leave this row until the next hourly cleanup.
        let db = ep.stats_db(true).unwrap().unwrap();
        db.execute(
            "INSERT INTO completed VALUES(?, 'parallel', ?, 'other', 20, 0)",
            params![key(&h.name, &h.ssh), start - 1],
        )
        .unwrap();
        assert!(read().is_none());
        assert_eq!(ep.report_at(&[h], 30, now).unwrap().analytics.completed, 3);
    }

    #[test]
    fn forecast_keeps_retry_failures_but_never_uses_retry_timings() {
        for pressure in [Some(Pressure::Slots), None] {
            let (_dir, ep, h) = fixture();
            let mut launch = launch();
            launch.submission.set_forecast(KEY, None);
            let now = timestamp() - 200;
            for (id, offset) in [("a", 10), ("b", 20), ("c", 30)] {
                save(&ep, &h, &launch, &job(id, now + offset, 10));
            }
            let read = || ep.forecast(&h, &KEY, &[], false).unwrap();
            let original = read().unwrap();
            launch.submission.set_forecast(KEY, Some(original.clone()));
            launch.pressure = pressure;
            if pressure.is_none() {
                for mode in [SubmitMode::Agent, SubmitMode::Script] {
                    launch
                        .submission
                        .record(mode, 20, Duration::from_millis(10));
                }
            }
            save(&ep, &h, &launch, &job("retry", now + 80, 50));
            assert_eq!(read().unwrap(), original);
            let mut failed = job("failed", now + 100, 20);
            failed.exit_code = 1;
            save(&ep, &h, &launch, &failed);
            assert!(read().is_none());
            let db = ep.stats_db(false).unwrap().unwrap();
            let count: usize = db
                .query_row(
                    "SELECT count(*) FROM job_forecasts WHERE id IN ('retry','failed')
                 AND estimate IS NULL AND workload=?",
                    [KEY.as_slice()],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(count, 2);
        }
    }

    #[test]
    fn forecast_needs_three_new_complete_successes_after_a_failure() {
        let (_dir, ep, h) = fixture();
        let mut launch = launch();
        launch.submission.set_forecast(KEY, None);
        let now = timestamp() - 300;
        for i in 0..3 {
            save(
                &ep,
                &h,
                &launch,
                &job(&format!("old-{i}"), now - 60 + i * 20, 20),
            );
        }
        let mut failed = job("stopped", now, 2);
        failed.stopped = Some(true);
        save(&ep, &h, &launch, &failed);
        // A concurrent run's failure still rules out earlier successes.
        ep.record_result(&h, &job("overlap", now, 1), None).unwrap();
        for (id, offset) in [
            ("first", 20),
            ("second", 40),
            ("duplicate-start", 60),
            ("duplicate-result", 80),
            ("incomplete", 100),
        ] {
            save(&ep, &h, &launch, &job(id, now + offset, 20));
        }
        ep.record_launch(
            Some(&h),
            Some("duplicate-start"),
            "user",
            Outcome::Accepted,
            &launch,
        )
        .unwrap();
        ep.record_result(&h, &job("duplicate-result", now + 120, 20), None)
            .unwrap();
        let db = ep.stats_db(true).unwrap().unwrap();
        db.execute(
            "UPDATE launches SET submit_ms=NULL WHERE id='incomplete'",
            [],
        )
        .unwrap();
        launch.pressure = Some(Pressure::Slots);
        save(&ep, &h, &launch, &job("retry", now + 140, 20));
        launch.pressure = None;
        save(&ep, &h, &launch, &job("overflow", now + 160, u64::MAX));
        let read = || ep.forecast(&h, &KEY, &[], false).unwrap();
        assert!(read().is_none());
        save(&ep, &h, &launch, &job("third", now + 180, 20));
        assert_eq!(read().unwrap().samples, 3);
    }

    #[test]
    fn forecast_rejects_ids_reused_across_workloads_within_thirty_days() {
        let (_dir, ep, h) = fixture();
        let now = timestamp() - 10;
        let mut launch = launch();
        let history = ["a", "b", "reused"].map(String::from);
        save(&ep, &h, &launch, &job("a", now - 40, 10));
        save(&ep, &h, &launch, &job("b", now - 20, 10));
        let other = [8; 32];
        let read = |key| ep.forecast(&h, key, &history, false).unwrap();
        launch.submission.set_forecast(KEY, None);
        save(&ep, &h, &launch, &job("reused", now - 29 * DAY, 10));
        let db = ep.stats_db(true).unwrap().unwrap();
        let earlier = now - 29 * DAY - 10;
        db.execute("UPDATE launches SET at=? WHERE id='reused'", [earlier])
            .unwrap();
        db.execute("UPDATE job_forecasts SET at=? WHERE id='reused'", [earlier])
            .unwrap();
        assert_eq!(read(&KEY).unwrap().samples, 3);
        assert!(read(&other).is_none());

        // The second launch is still in progress. Do not attribute the old
        // result to the new workload or count the ID for the first one.
        launch.submission.set_forecast(other, None);
        ep.record_launch(Some(&h), Some("reused"), "user", Outcome::Accepted, &launch)
            .unwrap();
        assert!(read(&KEY).is_none() && read(&other).is_none());
        ep.record_result(&h, &job("reused", now, 12), None).unwrap();
        assert!(read(&KEY).is_none() && read(&other).is_none());
    }

    #[test]
    fn forecast_read_never_creates_or_upgrades_a_database() {
        let (_dir, ep, h) = fixture();
        let history = ["a", "b", "c"].map(String::from);
        let read = || ep.forecast(&h, &KEY, &history, false).unwrap();
        assert!(read().is_none());
        assert!(!ep.socket.with_extension("sqlite3").exists());
        let db = ep.stats_db(true).unwrap().unwrap();
        db.execute_batch(
            include_str!("schema.sql")
                .split("-- Side tables")
                .next()
                .unwrap(),
        )
        .unwrap();
        assert!(read().is_none());
        assert!(db.prepare("SELECT * FROM launches").is_err());
        let now = timestamp() - 10;
        for (id, end) in history.iter().zip([now - 24, now - 12, now]) {
            save(&ep, &h, &launch(), &job(id, end, 12));
        }
        db.execute_batch("DROP TABLE job_forecasts; DROP TABLE submit_details")
            .unwrap();
        assert_eq!(read().unwrap().samples, 3);
        assert!(ep.forecast(&h, &KEY, &[], false).unwrap().is_none());
        assert!(db.prepare("SELECT * FROM job_forecasts").is_err());
        assert!(db.prepare("SELECT * FROM submit_details").is_err());
    }

    #[test]
    fn forecast_caps_recent_runs_and_prunes_even_after_a_legacy_cleanup() {
        let (_dir, ep, h) = fixture();
        let mut launch = launch();
        launch.submission.set_forecast(KEY, None);
        let now = timestamp() - 5000;
        for i in 0..32 {
            save(
                &ep,
                &h,
                &launch,
                &job(&format!("job-{i}"), now + i * 150, 100 + i as u64),
            );
        }
        let read = || ep.forecast(&h, &KEY, &[], false).unwrap();
        let estimate = read().unwrap();
        assert_eq!((estimate.samples, estimate.total_ms), (30, 117_100));
        assert_eq!((estimate.low_ms, estimate.high_ms), (102_600, 131_600));
        save(&ep, &h, &launch, &job("instant", now + 4800, 0));
        assert!(read().is_none());
        let db = ep.stats_db(true).unwrap().unwrap();
        db.execute(
            "UPDATE job_forecasts SET at=?1 WHERE id='instant'",
            [now - RETENTION_SECONDS],
        )
        .unwrap();
        assert_eq!(read().unwrap(), estimate);
        db.execute("UPDATE job_forecasts SET at=?1", [now - RETENTION_SECONDS])
            .unwrap();
        assert!(read().is_none());
        ep.record_launch(Some(&h), Some("fresh"), "user", Outcome::Accepted, &launch)
            .unwrap();
        let count = || {
            db.query_row("SELECT count(*) FROM job_forecasts", [], |r| {
                r.get::<_, usize>(0)
            })
            .unwrap()
        };
        assert_eq!(count(), 1);
        ep.record_at(vec![], timestamp() + 31 * DAY).unwrap();
        assert_eq!(count(), 0);
    }
}

#[cfg(test)]
mod confidence_tests {
    use super::{ForecastConfidence::*, TimeEstimate};

    fn estimate(samples: u32, total_ms: u64) -> TimeEstimate {
        TimeEstimate {
            samples,
            total_ms,
            low_ms: total_ms,
            high_ms: total_ms,
            select_ms: 0,
            wait_ms: 0,
            sync_ms: None,
            submit_ms: 0,
            worker_ms: total_ms,
            setup_ms: None,
        }
    }

    #[test]
    fn both_sample_size_and_worker_clock_resolution_limit_confidence() {
        for (samples, total, expected) in [
            (3, 60_000, Low),
            (4, 60_000, Low),
            (5, 60_000, Medium),
            (7, 60_000, Medium),
            (8, 60_000, High),
            (30, 0, Low),
            (30, 4_999, Low),
            (30, 5_000, Medium),
            (30, 9_999, Medium),
            (30, 10_000, High),
            (30, u64::MAX, High),
            (31, 60_000, Low),
        ] {
            assert_eq!(
                estimate(samples, total).confidence(),
                expected,
                "{samples} runs at {total} ms"
            );
        }
    }

    #[test]
    fn either_end_of_the_range_can_lower_confidence_without_rounding_up() {
        for (deviation, expected) in [
            (6_000, High),
            (6_001, Medium),
            (12_000, Medium),
            (12_001, Low),
        ] {
            let mut fast = estimate(8, 60_001);
            let mut slow = fast.clone();
            fast.low_ms -= deviation;
            slow.high_ms += deviation;
            assert_eq!(fast.confidence(), expected);
            assert_eq!(slow.confidence(), expected);
        }
        let mut malformed = estimate(30, 60_000);
        malformed.low_ms = u64::MAX;
        assert_eq!(malformed.confidence(), Low);
        malformed.low_ms = 60_000;
        malformed.high_ms = 0;
        assert_eq!(malformed.confidence(), Low);
    }

    #[test]
    fn very_large_medians_and_outliers_do_not_overflow() {
        let mut t = estimate(8, u64::MAX);
        t.low_ms = u64::MAX - u64::MAX / 10;
        assert_eq!(t.confidence(), High);
        t.low_ms -= 1;
        assert_eq!(t.confidence(), Medium);
        t.low_ms = u64::MAX - u64::MAX / 5;
        assert_eq!(t.confidence(), Medium);
        t.low_ms -= 1;
        assert_eq!(t.confidence(), Low);
        t.low_ms = 0;
        assert_eq!(t.confidence(), Low);
        let mut outlier = estimate(30, 10_000);
        outlier.high_ms = u64::MAX;
        assert_eq!(outlier.confidence(), Low);
    }
}
