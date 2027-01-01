//! Statistics cover observed work only. Missing observations never become zero timings.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Default, Serialize)]
pub struct Agent {
    pub name: String,
    pub jobs: u64,
    pub failed: u64,
    pub seconds: u64,
    pub attempts: u64,
    pub accepted: u64,
}

/// One observation per finished job, including jobs holding multiple locks.
#[derive(Debug, Default, Serialize)]
pub struct Reservation {
    pub caller: String,
    pub kind: String,
    pub jobs: u64,
    pub seconds: u64,
}

#[derive(Debug, Default, Serialize)]
pub struct Phase {
    pub count: usize,
    pub avg_ms: Option<f64>,
    pub p95_ms: Option<u64>,
}

#[derive(Default)]
struct Times(Vec<u64>);

impl Times {
    fn push(&mut self, time: Option<u64>) {
        if let Some(t) = time {
            self.0.push(t)
        }
    }

    fn finish(mut self) -> Phase {
        let n = self.0.len();
        if n == 0 {
            return Phase::default();
        }
        let total: f64 = self.0.iter().map(|&m| m as f64).sum();
        // Nearest rank, including samples equal to zero.
        let rank = (95 * n).div_ceil(100);
        let (_, p95, _) = self.0.select_nth_unstable(rank - 1);
        Phase {
            count: n,
            avg_ms: Some(total / n as f64),
            p95_ms: Some(*p95),
        }
    }
}

/// Accepted launches on one worker, split by who picked the worker.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct HostChoice {
    pub name: String,
    pub auto: u64,
    pub named: u64,
}

/// Submissions per worker. Only accepted launches contribute timings.
#[derive(Debug, Default)]
pub struct WorkerSubmissions {
    pub name: String,
    pub accepted: usize,
    /// The client could not confirm acceptance. These are separate from accepted launches.
    pub unconfirmed: usize,
    pub excluded: usize,
    pub missing: usize,
    pub agent: SubmissionSamples,
    pub script: SubmissionSamples,
    pub unknown: SubmissionSamples,
}

#[derive(Debug, Default)]
pub struct SubmissionSamples {
    pub count: usize,
    pub median_ms: Option<f64>,
    pub p95_ms: Option<u64>,
}

impl SubmissionSamples {
    pub const MIN_MEDIAN_COUNT: usize = 5;
    // Below 20 observations the nearest-rank P95 is just the sample maximum.
    pub const MIN_P95_COUNT: usize = 20;

    fn new(mut times: Vec<u64>) -> Self {
        let count = times.len();
        let mut result = Self {
            count,
            ..Default::default()
        };
        if count < Self::MIN_MEDIAN_COUNT {
            return result;
        }
        let (left, mid, _) = times.select_nth_unstable(count / 2);
        let median = if count.is_multiple_of(2) {
            let lower = *left.iter().max().expect("nonempty lower half");
            (lower as f64 + *mid as f64) / 2.
        } else {
            *mid as f64
        };
        result.median_ms = Some(median);
        if count >= Self::MIN_P95_COUNT {
            let rank = (95 * count).div_ceil(100);
            result.p95_ms = Some(*times.select_nth_unstable(rank - 1).1);
        }
        result
    }
}

#[derive(Debug, Default, Serialize)]
pub struct Analytics {
    /// The app reads this report directly. Keep the existing CLI JSON contract.
    #[serde(skip)]
    pub worker_submissions: Vec<WorkerSubmissions>,
    pub agents: Vec<Agent>,
    pub completed: u64,
    pub failed: u64,
    pub setup_failures: u64,
    pub timeouts: u64,
    pub compute_seconds: u64,
    pub busy_seconds: u64,
    pub peak_parallel: u64,
    pub attempts: u64,
    pub accepted: u64,
    pub waited: u64,
    /// Observed --join attachments. These are separate from launch attempts.
    pub joined_requests: u64,
    pub offload: Option<Offload>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forecast_accuracy: Option<ForecastAccuracy>,
    pub pick_comparison: Option<PickComparison>,
    pub outcomes: BTreeMap<String, u64>,
    /// Only launches from clients that record the choice. Compare with `accepted`.
    pub host_choices: Vec<HostChoice>,
    pub pressures: BTreeMap<String, u64>,
    /// A launch can retry. Attribute its entire wait to its last recorded obstacle.
    pub pressure_wait_ms: BTreeMap<String, u64>,
    /// Completed jobs with known reservation status, including unreserved jobs.
    pub reservation_samples: u64,
    pub reservations: Vec<Reservation>,
    pub capacity_minutes: usize,
    pub idle_and_full_minutes: usize,
    pub select: Phase,
    pub wait: Phase,
    pub sync: Phase,
    pub submit: Phase,
    pub setup: Phase,
    pub remote: Phase,
    pub pull: Phase,
    pub downloaded_bytes: u64,
}

#[derive(Default)]
pub(super) struct Accumulator {
    schema: Schema,
    choices: bool,
    submit_details: bool,
    report: Analytics,
    agents: BTreeMap<String, Agent>,
    reservations: BTreeMap<(String, String), Reservation>,
    // [start, finish) events. Equal timestamps don't inflate parallelism.
    edges: BTreeMap<i64, i64>,
    capacity: BTreeMap<i64, (bool, bool)>,
    overlap: BTreeSet<i64>,
    select: Times,
    wait: Times,
    sync: Times,
    submit: Times,
    setup: Times,
    remote: Times,
    pull: Times,
    offload: offload::Samples,
}

#[derive(Clone, Copy, Default)]
enum Schema {
    #[default]
    Base,
    Facts,
    Reservations,
}

impl Schema {
    fn read(db: &Connection) -> Result<Self> {
        Ok(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='job_facts'),
                    EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='job_reservations')",
            [],
            |r| Ok(match (r.get(0)?, r.get(1)?) {
                (true, true) => Self::Reservations,
                (true, false) => Self::Facts,
                _ => Self::Base,
            }),
        )?)
    }

    // Older databases must remain readable without a write or migration.
    fn history(self, completed: &str) -> String {
        match self {
            Self::Base => format!(
                "SELECT local_end,duration,code,NULL,NULL,NULL,project,NULL FROM {completed}"
            ),
            Self::Facts => format!(
                "SELECT local_end,duration,code,caller,kind,setup_s,project,NULL
                 FROM {completed} LEFT JOIN job_facts USING(worker,finished,id)"
            ),
            Self::Reservations => format!(
                "SELECT local_end,duration,code,caller,kind,setup_s,project,reservation
                 FROM {completed} LEFT JOIN job_facts USING(worker,finished,id)
                 LEFT JOIN job_reservations USING(worker,finished,id)"
            ),
        }
    }
}

fn pressure(reason: Option<String>, wait: u64) -> Option<String> {
    reason.or_else(|| (wait > 0).then(|| "other".into()))
}

impl Accumulator {
    pub(super) fn new(db: &Connection) -> Result<Self> {
        // A database written only by older clients can lack either table.
        let (choices, submit_details) = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='launch_choices'),
                    EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='submit_details')",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(Self {
            schema: Schema::read(db)?,
            choices,
            submit_details,
            ..Self::default()
        })
    }

    fn agent(&mut self, name: String) -> &mut Agent {
        self.agents.entry(name.clone()).or_insert_with(|| Agent {
            name,
            ..Default::default()
        })
    }

    fn host_choice(
        &mut self,
        db: &Connection,
        hash: &[u8],
        from: i64,
        now: i64,
        name: &str,
    ) -> Result<()> {
        if !self.choices {
            return Ok(());
        }
        let (auto, named): (u64, u64) = db
            .prepare_cached(
                "SELECT count(*) FILTER (WHERE choice='auto'),
                        count(*) FILTER (WHERE choice='named')
                 FROM launch_choices WHERE worker=? AND at>? AND at<=? AND accepted",
            )?
            .query_row(params![hash, from, now], |r| Ok((r.get(0)?, r.get(1)?)))?;
        if auto + named > 0 {
            self.report.host_choices.push(HostChoice {
                name: name.into(),
                auto,
                named,
            });
        }
        Ok(())
    }

    fn launches(
        &mut self,
        db: &Connection,
        hash: &[u8],
        from: i64,
        now: i64,
        worker: Option<&str>,
    ) -> Result<()> {
        let mut summary = WorkerSubmissions::default();
        let (mut agent_times, mut script_times, mut unknown_times) =
            (Vec::new(), Vec::new(), Vec::new());
        // The details table has one row per (worker, id, at). An ID reused by
        // this worker in the period cannot reliably identify a single launch.
        let source = if self.submit_details {
            "d.mode FROM launches l LEFT JOIN submit_details d USING(worker, id, at)"
        } else {
            "NULL FROM launches l"
        };
        let mut stmt = db.prepare_cached(&format!(
            "SELECT caller,outcome,pressure,select_ms,wait_ms,sync_ms,submit_ms,
                    l.id IS NOT NULL AND l.id != '' AND
                    count(*) FILTER (WHERE outcome='accepted') OVER (PARTITION BY l.id) > 1,
                    {source} WHERE l.worker=? AND l.at>? AND l.at<=?"
        ))?;
        let mut rows = stmt.query(params![hash, from, now])?;
        while let Some(row) = rows.next()? {
            let outcome: String = row.get(1)?;
            let accepted = u64::from(outcome == "accepted");
            if outcome == "unconfirmed" {
                summary.unconfirmed += 1;
            }
            let agent = self.agent(row.get(0)?);
            agent.attempts += 1;
            agent.accepted += accepted;
            self.report.attempts += 1;
            self.report.accepted += accepted;
            *self.report.outcomes.entry(outcome).or_default() += 1;
            // A corrupt interval must not hide valid jobs or turn into a zero-time sample.
            let timing = |column: usize| row.get::<_, Option<u64>>(column).ok().flatten();
            let wait = timing(4);
            let obstacle: Option<String> = row.get(2)?;
            let blocked = obstacle.is_some();
            if let Some(reason) = pressure(obstacle, wait.unwrap_or_default()) {
                let total = self
                    .report
                    .pressure_wait_ms
                    .entry(reason.clone())
                    .or_default();
                *total = total.saturating_add(wait.unwrap_or_default());
                *self.report.pressures.entry(reason).or_default() += 1;
            }
            self.report.waited += u64::from(wait.is_some_and(|ms| ms > 0));
            self.select.push(timing(3));
            self.wait.push(wait);
            self.sync.push(timing(5));
            let submit_ms = timing(6);
            self.submit.push(submit_ms);
            if accepted != 0 && worker.is_some() {
                summary.accepted += 1;
                let duplicate: bool = row.get(7)?;
                let mode: Option<String> = row.get(8)?;
                // Pressure can reflect a selection constraint or a refusal on
                // another worker. submit_ms can include both SSH attempts.
                if blocked || duplicate || mode.as_deref() == Some("mixed") {
                    summary.excluded += 1;
                } else if let Some(ms) = submit_ms {
                    match mode.as_deref() {
                        Some("agent") => agent_times.push(ms),
                        Some("script") => script_times.push(ms),
                        _ => unknown_times.push(ms),
                    }
                } else {
                    summary.missing += 1;
                }
            }
        }
        if let Some(worker) = worker {
            summary.name = worker.into();
            summary.agent = SubmissionSamples::new(agent_times);
            summary.script = SubmissionSamples::new(script_times);
            summary.unknown = SubmissionSamples::new(unknown_times);
            self.report.worker_submissions.push(summary);
        }
        Ok(())
    }

    pub(super) fn worker(
        &mut self,
        db: &Connection,
        hash: &[u8],
        from: i64,
        now: i64,
        w: &mut Worker,
        projects: &mut BTreeMap<String, Project>,
    ) -> Result<()> {
        let completed = completed_in_period(db)?;
        let query = self.schema.history(&completed);
        let mut stmt = db.prepare_cached(&query)?;
        let mut rows = stmt.query(params![hash, from, now])?;
        let mut errors = BTreeMap::<i32, u64>::new();
        let mut duration = 0.;
        while let Some(row) = rows.next()? {
            let end: i64 = row.get(0)?;
            let seconds = row.get::<_, i64>(1)?.max(0);
            let start = end.saturating_sub(seconds).max(from);
            let code: i32 = row.get(2)?;
            let failed = u64::from(code != 0);
            let name: String = row.get(6)?;
            let project = projects.entry(name.clone()).or_insert_with(|| Project {
                name,
                ..Default::default()
            });
            project.jobs += 1;
            project.failed += failed;
            project.avg_seconds += seconds as f64;
            w.jobs += 1;
            w.failed += failed;
            duration += seconds as f64;
            if code != 0 {
                *errors.entry(code).or_default() += 1;
            }
            let caller = row
                .get::<_, Option<String>>(3)?
                .unwrap_or_else(|| "unknown".into());
            if let Some(kind) = row.get::<_, Option<String>>(7)? {
                self.report.reservation_samples += 1;
                if kind != "none" {
                    let group = self
                        .reservations
                        .entry((caller.clone(), kind.clone()))
                        .or_insert_with(|| Reservation {
                            caller: caller.clone(),
                            kind,
                            ..Default::default()
                        });
                    group.jobs += 1;
                    group.seconds = group.seconds.saturating_add(seconds as u64);
                }
            }
            let agent = self.agent(caller);
            agent.jobs += 1;
            agent.failed += failed;
            agent.seconds = agent.seconds.saturating_add(seconds as u64);
            self.report.completed += 1;
            self.report.failed += failed;
            self.report.compute_seconds =
                self.report.compute_seconds.saturating_add(seconds as u64);
            match row.get::<_, Option<String>>(4)?.as_deref() {
                Some("setup") => self.report.setup_failures += 1,
                Some("timeout") => self.report.timeouts += 1,
                _ => {}
            }
            self.remote
                .push(Some((seconds as u64).saturating_mul(1000)));
            self.setup.push(
                row.get::<_, Option<u64>>(5)
                    .ok()
                    .flatten()
                    .filter(|&s| s <= seconds as u64)
                    .map(|s| s.saturating_mul(1000)),
            );
            if start < end {
                *self.edges.entry(start).or_default() += 1;
                *self.edges.entry(end).or_default() -= 1;
            }
        }
        if w.jobs > 0 {
            w.avg_seconds = Some(duration / w.jobs as f64);
        }
        w.failures = errors.into_iter().collect();
        if matches!(self.schema, Schema::Base) {
            return Ok(());
        }
        self.launches(db, hash, from, now, Some(&w.name))?;
        self.host_choice(db, hash, from, now, &w.name)?;
        self.report.joined_requests += offload::joined_requests(db, hash, from, now, None)?;
        self.offload.worker(db, hash, from, now, &completed)?;
        let mut stmt = db.prepare_cached(
            "SELECT elapsed_ms,bytes FROM downloads WHERE worker=? AND at>? AND at<=?",
        )?;
        let mut rows = stmt.query(params![hash, from, now])?;
        while let Some(row) = rows.next()? {
            self.pull.push(row.get(0)?);
            self.report.downloaded_bytes = self.report.downloaded_bytes.saturating_add(row.get(1)?);
        }
        let mut stmt = db.prepare_cached(
            "SELECT minute,idle,full,peak FROM capacity WHERE worker=? AND minute>? AND minute<=?",
        )?;
        let mut rows = stmt.query(params![hash, from, now])?;
        while let Some(row) = rows.next()? {
            let minute: i64 = row.get(0)?;
            let idle: bool = row.get(1)?;
            let full: bool = row.get(2)?;
            w.capacity_minutes += 1;
            w.full_minutes += u64::from(full);
            w.peak_jobs = w.peak_jobs.max(row.get(3)?);
            let (free, busy) = self.capacity.entry(minute).or_default();
            // Exactly one row per worker and minute. Only compare with prior workers.
            if (idle && *busy) || (full && *free) {
                self.overlap.insert(minute);
            }
            *free |= idle;
            *busy |= full;
        }
        Ok(())
    }

    pub(super) fn finish(
        mut self,
        db: &Connection,
        from: i64,
        now: i64,
        all: bool,
    ) -> Result<Analytics> {
        if all && !matches!(self.schema, Schema::Base) {
            self.launches(db, &[], from, now, None)?;
        }
        let r = &mut self.report;
        let mut last = from;
        let mut active = 0i64;
        for (at, delta) in self.edges {
            if active > 0 {
                r.busy_seconds += (at - last) as u64;
            }
            active += delta;
            r.peak_parallel = r.peak_parallel.max(active.max(0) as u64);
            last = at;
        }
        r.agents = self.agents.into_values().collect();
        r.agents.sort_by_key(|a| std::cmp::Reverse(a.jobs));
        r.reservations = self.reservations.into_values().collect();
        r.reservations
            .sort_by_key(|group| std::cmp::Reverse(group.seconds));
        r.capacity_minutes = self.capacity.len();
        r.idle_and_full_minutes = self.overlap.len();
        r.select = self.select.finish();
        r.wait = self.wait.finish();
        r.sync = self.sync.finish();
        r.submit = self.submit.finish();
        r.setup = self.setup.finish();
        r.remote = self.remote.finish();
        r.pull = self.pull.finish();
        r.offload = self.offload.finish();
        Ok(self.report)
    }
}

#[derive(Debug, Serialize)]
pub struct SubmitDetails {
    pub mode: String,
    pub prepare_ms: u64,
    pub ssh_ms: u64,
    pub request_bytes: u64,
    /// Outside submit_ms. Only a fresh copy has a measured post-sync interval.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after_sync_ms: Option<u64>,
}

impl SubmitDetails {
    fn read(
        db: &Connection,
        hash: &[u8],
        id: &str,
        at: i64,
        submit_ms: u64,
    ) -> Result<Option<Self>> {
        if !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='submit_details')",
            [], |r| r.get::<_, bool>(0),
        )? {
            return Ok(None);
        }
        // Derive preparation from the original total so rounding cannot change its sum.
        let mut stmt = db.prepare(
            "SELECT mode, ?1-ssh_ms, ssh_ms, request_bytes, after_sync_ms FROM submit_details
             WHERE worker=?2 AND id=?3 AND at=?4 AND ssh_ms BETWEEN 0 AND ?1
               AND mode IN ('agent','script','mixed')",
        )?;
        let mut rows = stmt.query(params![submit_ms, hash, id, at])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        Ok(Some(Self {
            mode: row.get(0)?,
            prepare_ms: row.get(1)?,
            ssh_ms: row.get(2)?,
            request_bytes: row.get(3)?,
            after_sync_ms: row.get(4)?,
        }))
    }
}

#[derive(Default, Debug, Serialize)]
pub struct JobTiming {
    pub host: String,
    pub job_id: String,
    /// Optional local comparison for the app. No history is sent to CLI clients.
    #[serde(skip)]
    pub launch_delay: Option<LaunchDelay>,
    /// Every eligible measured phase has enough recent examples.
    #[serde(skip)]
    pub launch_history_complete: bool,
    pub caller: Option<String>,
    pub pressure: Option<String>,
    pub reservation: Option<String>,
    pub select_ms: Option<u64>,
    pub wait_ms: Option<u64>,
    pub sync_ms: Option<u64>,
    pub submit_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub submit_details: Option<SubmitDetails>,
    pub setup_s: Option<u64>,
    pub duration_s: Option<u64>,
    pub exit_code: Option<i32>,
    pub result: Option<String>,
    pub pull_ms: Option<u64>,
    pub bytes: Option<u64>,
    pub joined_requests: u64,
    pub observed_total_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forecast_result: Option<ForecastResult>,
}

impl Endpoint {
    pub fn job_timing(&self, host: &HostConfig, id: &str, days: u32) -> Result<Option<JobTiming>> {
        self.job_timing_with_history(host, id, days, &RecentLaunches::default())
    }

    pub fn job_timing_with_history(
        &self,
        host: &HostConfig,
        id: &str,
        days: u32,
        recent: &RecentLaunches,
    ) -> Result<Option<JobTiming>> {
        let Some(mut conn) = self.stats_db(false)? else {
            return Ok(None);
        };
        let db = conn.transaction()?;
        if has_no_records(&db)? {
            return Ok(None);
        }
        let now = timestamp();
        let from = now - days as i64 * DAY;
        let hash = key(&host.name, &host.ssh);
        let mut job = JobTiming {
            host: host.name.clone(),
            job_id: id.into(),
            ..Default::default()
        };
        let schema = Schema::read(&db)?;
        let mut unique_launch = None;
        if !matches!(schema, Schema::Base) {
            job.joined_requests = offload::joined_requests(&db, &hash, from, now, Some(id))?;
            let mut stmt = db.prepare(
                "SELECT caller,select_ms,wait_ms,sync_ms,submit_ms,pressure,outcome,at FROM launches
              WHERE worker=? AND id=? AND at>? AND at<=? ORDER BY at DESC LIMIT 2",
            )?;
            let mut rows = stmt.query(params![hash, id, from, now])?;
            if let Some(row) = rows.next()? {
                job.caller = row.get(0)?;
                job.select_ms = row.get(1)?;
                job.wait_ms = row.get(2)?;
                job.sync_ms = row.get(3)?;
                job.submit_ms = row.get(4)?;
                // Only a recorded constraint rules out a forecast. The display
                // also labels waits without a recorded reason as "other".
                let constraint: Option<String> = row.get(5)?;
                let unconstrained = constraint.is_none();
                job.pressure = pressure(constraint, job.wait_ms.unwrap_or_default());
                let at = row.get(7)?;
                if row.get::<_, String>(6)? == "accepted" && rows.next()?.is_none() {
                    unique_launch = Some((at, unconstrained));
                    if let Some(submit_ms) = job.submit_ms {
                        job.submit_details = SubmitDetails::read(&db, &hash, id, at, submit_ms)?;
                    }
                }
            }
            let mut stmt = db.prepare(
                "SELECT elapsed_ms,bytes FROM downloads WHERE worker=? AND id=? AND at>? AND at<=?",
            )?;
            let mut rows = stmt.query(params![hash, id, from, now])?;
            if let Some(row) = rows.next()? {
                job.pull_ms = row.get(0)?;
                job.bytes = row.get(1)?;
            }
        }
        let completed = completed_in_period(&db)?;
        let sql = format!(
            "{} WHERE id=?4 ORDER BY finished DESC LIMIT 2",
            schema.history(&completed)
        );
        let mut stmt = db.prepare(&sql)?;
        let mut rows = stmt.query(params![hash, from, now, id])?;
        if let Some(row) = rows.next()? {
            job.duration_s = row.get(1)?;
            job.exit_code = row.get(2)?;
            if job.caller.is_none() {
                job.caller = row.get(3)?;
            }
            job.result = row.get(4)?;
            job.setup_s = row.get(5)?;
            job.reservation = row.get(7)?;
            if let Some((at, unconstrained)) = unique_launch
                && rows.next()?.is_none()
            {
                job.observed_total_ms = job.phase_sum();
                if unconstrained {
                    job.forecast_result =
                        ForecastResult::read(&db, &hash, at, now, &job, &completed);
                }
            }
            // Worker phases are available even if a different client launched
            // the job. A failed comparison never blocks ordinary timings.
            if job.successful()
                && !matches!(schema, Schema::Base)
                && let Ok(reference) = recent.analyze(&db, &hash, id, from, now)
            {
                job.launch_delay = reference.delay;
                job.launch_history_complete = reference.complete;
            }
        }
        Ok((job.select_ms.is_some()
            || job.duration_s.is_some()
            || job.pull_ms.is_some()
            || job.joined_requests > 0)
            .then_some(job))
    }
}
