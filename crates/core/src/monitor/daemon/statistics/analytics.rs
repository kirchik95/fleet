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

#[derive(Debug, Default, Serialize)]
pub struct Analytics {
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
    pub outcomes: BTreeMap<String, u64>,
    pub pressures: BTreeMap<String, u64>,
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
    extended: bool,
    report: Analytics,
    agents: BTreeMap<String, Agent>,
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
}

fn extended_schema(db: &Connection) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='job_facts')",
        [],
        |row| row.get(0),
    )?)
}

impl Accumulator {
    pub(super) fn new(db: &Connection) -> Result<Self> {
        Ok(Self {
            extended: extended_schema(db)?,
            ..Self::default()
        })
    }

    fn agent(&mut self, name: String) -> &mut Agent {
        self.agents.entry(name.clone()).or_insert_with(|| Agent {
            name,
            ..Default::default()
        })
    }

    fn launches(&mut self, db: &Connection, hash: &[u8], from: i64, now: i64) -> Result<()> {
        let mut stmt = db.prepare_cached(
            "SELECT caller,outcome,pressure,select_ms,wait_ms,sync_ms,submit_ms
            FROM launches WHERE worker=? AND at BETWEEN ? AND ?",
        )?;
        let mut rows = stmt.query(params![hash, from, now])?;
        while let Some(row) = rows.next()? {
            let outcome: String = row.get(1)?;
            let accepted = u64::from(outcome == "accepted");
            let agent = self.agent(row.get(0)?);
            agent.attempts += 1;
            agent.accepted += accepted;
            self.report.attempts += 1;
            self.report.accepted += accepted;
            *self.report.outcomes.entry(outcome).or_default() += 1;
            if let Some(reason) = row.get::<_, Option<String>>(2)? {
                *self.report.pressures.entry(reason).or_default() += 1;
            }
            let wait: u64 = row.get(4)?;
            self.report.waited += u64::from(wait > 0);
            self.select.push(row.get(3)?);
            self.wait.push(Some(wait));
            self.sync.push(row.get(5)?);
            self.submit.push(row.get(6)?);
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
        // Old databases can be read in place before the first write by the new client.
        let query = if self.extended {
            "SELECT finished,duration,code,coalesce(caller,'unknown'),kind,setup_s,project
             FROM completed LEFT JOIN job_facts USING(worker,finished,id)
             WHERE worker=? AND finished BETWEEN ? AND ?"
        } else {
            "SELECT finished,duration,code,'unknown',NULL,NULL,project FROM completed
             WHERE worker=? AND finished BETWEEN ? AND ?"
        };
        let mut stmt = db.prepare_cached(query)?;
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
            let agent = self.agent(row.get(3)?);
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
                row.get::<_, Option<u64>>(5)?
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
        if !self.extended {
            return Ok(());
        }
        self.launches(db, hash, from, now)?;
        let mut stmt = db.prepare_cached(
            "SELECT elapsed_ms,bytes FROM downloads WHERE worker=? AND at BETWEEN ? AND ?",
        )?;
        let mut rows = stmt.query(params![hash, from, now])?;
        while let Some(row) = rows.next()? {
            self.pull.push(row.get(0)?);
            self.report.downloaded_bytes = self.report.downloaded_bytes.saturating_add(row.get(1)?);
        }
        let mut stmt = db.prepare_cached(
            "SELECT minute,idle,full,peak FROM capacity WHERE worker=? AND minute BETWEEN ? AND ?",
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
        if all && self.extended {
            self.launches(db, &[], from, now)?;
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
        r.capacity_minutes = self.capacity.len();
        r.idle_and_full_minutes = self.overlap.len();
        r.select = self.select.finish();
        r.wait = self.wait.finish();
        r.sync = self.sync.finish();
        r.submit = self.submit.finish();
        r.setup = self.setup.finish();
        r.remote = self.remote.finish();
        r.pull = self.pull.finish();
        Ok(self.report)
    }
}

#[derive(Default, Debug, Serialize)]
pub struct JobTiming {
    pub host: String,
    pub job_id: String,
    pub caller: Option<String>,
    pub select_ms: Option<u64>,
    pub wait_ms: Option<u64>,
    pub sync_ms: Option<u64>,
    pub submit_ms: Option<u64>,
    pub setup_s: Option<u64>,
    pub duration_s: Option<u64>,
    pub exit_code: Option<i32>,
    pub result: Option<String>,
    pub pull_ms: Option<u64>,
    pub bytes: Option<u64>,
}

impl Endpoint {
    pub fn job_timing(&self, host: &HostConfig, id: &str, days: u32) -> Result<Option<JobTiming>> {
        ensure!(matches!(days, 1 | 7 | 30), "Choose 1, 7 or 30 days");
        let Some(mut conn) = self.stats_db(false)? else {
            return Ok(None);
        };
        let db = conn.transaction()?;
        let now = timestamp();
        let from = now - days as i64 * DAY;
        let hash = key(&host.name, &host.ssh);
        let mut job = JobTiming {
            host: host.name.clone(),
            job_id: id.into(),
            ..Default::default()
        };
        let extended = extended_schema(&db)?;
        if extended {
            let mut stmt = db.prepare(
                "SELECT caller,select_ms,wait_ms,sync_ms,submit_ms FROM launches
              WHERE worker=? AND id=? AND at BETWEEN ? AND ? ORDER BY at DESC LIMIT 1",
            )?;
            let mut rows = stmt.query(params![hash, id, from, now])?;
            if let Some(row) = rows.next()? {
                job.caller = row.get(0)?;
                job.select_ms = row.get(1)?;
                job.wait_ms = row.get(2)?;
                job.sync_ms = row.get(3)?;
                job.submit_ms = row.get(4)?;
            }
            let mut stmt=db.prepare("SELECT elapsed_ms,bytes FROM downloads WHERE worker=? AND id=? AND at BETWEEN ? AND ?")?;
            let mut rows = stmt.query(params![hash, id, from, now])?;
            if let Some(row) = rows.next()? {
                job.pull_ms = row.get(0)?;
                job.bytes = row.get(1)?;
            }
        }
        let sql = if extended {
            "SELECT duration,code,caller,kind,setup_s FROM completed LEFT JOIN job_facts USING(worker,finished,id)
             WHERE worker=? AND id=? AND finished BETWEEN ? AND ? ORDER BY finished DESC LIMIT 1"
        } else {
            "SELECT duration,code,NULL,NULL,NULL FROM completed
             WHERE worker=? AND id=? AND finished BETWEEN ? AND ? ORDER BY finished DESC LIMIT 1"
        };
        let mut stmt = db.prepare(sql)?;
        let mut rows = stmt.query(params![hash, id, from, now])?;
        if let Some(row) = rows.next()? {
            job.duration_s = row.get(0)?;
            job.exit_code = row.get(1)?;
            if job.caller.is_none() {
                job.caller = row.get(2)?;
            }
            job.result = row.get(3)?;
            job.setup_s = row.get(4)?;
        }
        Ok(
            (job.select_ms.is_some() || job.duration_s.is_some() || job.pull_ms.is_some())
                .then_some(job),
        )
    }
}
