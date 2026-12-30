//! Local samples, never commands, logs or process lists. One private DB per daemon scope.
mod analytics;
mod delay;
mod events;
mod forecast;
mod forecast_accuracy;
mod forecast_observations;
mod forecast_result;
#[cfg(target_os = "linux")]
mod journal;
mod offload;
mod pick_comparison;
#[cfg(test)]
mod tests_analytics;

use super::Endpoint;
use crate::monitor::timestamp;
use crate::{HistoryJob, HostConfig, HostStatus};
pub use analytics::{
    Agent, Analytics, HostChoice, JobTiming, Phase, Reservation, SubmissionSamples, SubmitDetails,
    WorkerSubmissions,
};
use anyhow::{Context, Result, ensure};
pub use delay::{LaunchDelay, LaunchStage, RecentLaunches};
pub use events::{Choice, Launch, Outcome, Pressure, Submission, SubmitMode, statistics_busy};
pub use forecast::{CacheSignal, CacheState, ForecastConfidence, TimeEstimate};
pub use forecast_accuracy::ForecastAccuracy;
pub use forecast_result::{ForecastPhase, ForecastResult, PhaseComparison};
pub use offload::{LocalComparison, Offload};
pub use pick_comparison::{PickComparison, PickMethod};
use rusqlite::{Connection, OpenFlags, params};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::time::Duration;

const DAY: i64 = 86400;
const RETENTION_SECONDS: i64 = 30 * DAY;

const CLOCK_SKEW_SECONDS: i64 = 5;

/// Accept a small clock difference only for a result already returned by a
/// worker. Never use this as a look-ahead window for local report periods.
pub fn latest_worker_finish(now: i64) -> i64 {
    now.saturating_add(CLOCK_SKEW_SECONDS)
}

/// Bind the worker hash to ?1, exclusive start to ?2 and inclusive end to ?3.
fn completed_in_period(db: &Connection) -> Result<String> {
    let history = completed_history(db)?;
    // Raw bounds keep the (worker,finished,id) index useful even with receipts.
    Ok(format!(
        "(SELECT * FROM {history}
          WHERE finished>?2 AND finished<=?3+{CLOCK_SKEW_SECONDS}
            AND local_end>?2 AND local_end<=?3)"
    ))
}

/// Keep the worker's raw finish for joins and overlap checks. Use the first
/// local receipt for period membership, never a future timestamp by itself.
fn completed_history(db: &Connection) -> Result<String> {
    let receipts: bool = db.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='result_receipts')",
    )?.query_row([], |r| r.get(0))?;
    if !receipts {
        return Ok("(SELECT *, finished AS local_end FROM completed WHERE worker=?1)".into());
    }
    Ok(format!(
        "(SELECT c.*, coalesce(r.received,c.finished) AS local_end
          FROM completed c LEFT JOIN result_receipts r
            ON r.worker=c.worker AND r.finished=c.finished AND r.id=c.id
           AND r.received BETWEEN c.finished-{CLOCK_SKEW_SECONDS} AND c.finished-1
          WHERE c.worker=?1)"
    ))
}

fn prune_submit_details(db: &Connection, oldest: i64) -> Result<()> {
    db.execute("DELETE FROM submit_details WHERE at<?", [oldest])?;
    Ok(())
}

fn key(name: &str, ssh: &str) -> Vec<u8> {
    Sha256::digest(format!("{name}\0{ssh}")).to_vec()
}

struct ResultRow {
    id: String,
    project: String,
    finished: i64,
    seconds: i64,
    code: i32,
    caller: &'static str,
    kind: &'static str,
    reservation: Option<&'static str>,
    setup_s: Option<i64>,
}

pub struct Sample {
    key: Vec<u8>,
    cpu: Option<f64>,
    ram: Option<f64>,
    disk: Option<f64>,
    idle: bool,
    full: bool,
    active: usize,
    traffic: u64,
    jobs: Vec<ResultRow>,
}

impl Sample {
    pub fn from_host(h: &HostStatus, traffic: u64) -> Self {
        let reserved = h.reserved();
        Self {
            key: key(&h.name, &h.ssh),
            cpu: h.cpu_pct,
            ram: (h.ram_total_gb > 0.).then_some(100. * h.ram_used_gb / h.ram_total_gb),
            disk: (h.disk_total_gb > 0.).then_some(h.disk_used_pct as f64),
            idle: !reserved && h.occupied_slots() == 0,
            full: reserved || h.occupied_slots() >= h.effective_max_jobs() as usize,
            active: h.jobs.len(),
            traffic,
            jobs: h
                .history
                .iter()
                .filter(|j| !j.id.is_empty())
                .map(ResultRow::from)
                .collect(),
        }
    }
}

#[derive(Default, Debug, Serialize)]
pub struct Report {
    pub analytics: Analytics,
    pub days: u32,
    pub workers: Vec<Worker>,
    pub projects: Vec<Project>,
}

impl Report {
    fn empty(days: u32) -> Self {
        Self {
            days,
            ..Self::default()
        }
    }
}

#[derive(Default, Debug, Serialize)]
pub struct Worker {
    pub name: String,
    pub samples: u64,
    pub capacity_minutes: u64,
    pub full_minutes: u64,
    pub peak_jobs: u64,
    pub cpu: Option<f64>,
    pub ram: Option<f64>,
    pub disk: Option<f64>,
    pub idle_pct: Option<f64>,
    pub stream_bytes: u64,
    pub jobs: u64,
    pub failed: u64,
    pub avg_seconds: Option<f64>,
    pub cpu_series: Vec<Option<f64>>,
    pub ram_series: Vec<Option<f64>>,
    pub failures: Vec<(i32, u64)>,
}

#[derive(Default, Debug, Serialize)]
pub struct Project {
    pub name: String,
    pub jobs: u64,
    pub failed: u64,
    pub avg_seconds: f64,
}

/// Bound each write. A launch can retry once after its background reply or foreground wait.
/// The tests start many writers at once and need more time on a slow disk. A deadlock of two
/// writers still fails at once, because SQLite does not wait in that case.
const LOCK_WAIT: Duration = Duration::from_millis(if cfg!(test) { 30_000 } else { 650 });

impl Endpoint {
    pub(super) fn statistics_writer(&self) -> tokio::sync::mpsc::Sender<Sample> {
        let (sender, mut queue) = tokio::sync::mpsc::channel(64);
        let writer = self.clone();
        tokio::spawn(async move {
            let mut last_error = None;
            loop {
                let mut samples = Vec::new();
                if queue.recv_many(&mut samples, 64).await == 0 {
                    break;
                }
                let db = writer.clone();
                let result =
                    tokio::task::spawn_blocking(move || db.record_statistics(samples)).await;
                if let Ok(Err(err)) = result {
                    let reason = err.to_string();
                    if last_error.as_ref() != Some(&reason) {
                        eprintln!("Fleet statistics: {reason}");
                        last_error = Some(reason);
                    }
                } else {
                    last_error = None
                }
            }
        });
        sender
    }

    fn stats_db(&self, write: bool) -> Result<Option<Connection>> {
        let path = self.socket.with_extension("sqlite3");
        if !write && !path.try_exists()? {
            return Ok(None);
        }
        if write {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&self.directory)?;
        }
        self.check_directory()?;
        ensure!(!path.is_symlink(), "Unexpected statistics link");
        let flags = if write {
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE
        } else {
            OpenFlags::SQLITE_OPEN_READ_ONLY
        };
        let db = Connection::open_with_flags(&path, flags | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
        db.busy_timeout(LOCK_WAIT)?;
        #[cfg(target_os = "linux")]
        if !write {
            return Ok(Some(journal::reader(db, &path)?));
        }
        Ok(Some(db))
    }

    /// The caller runs this on a blocking worker, outside the UI and SSH loops.
    pub fn record_statistics(&self, samples: Vec<Sample>) -> Result<()> {
        self.record_at(samples, timestamp())
    }

    fn record_at(&self, samples: Vec<Sample>, now: i64) -> Result<()> {
        self.write_statistics(now, |tx| {
            let minute = now / 60 * 60;
            for s in samples {
                tx.execute("INSERT INTO usage VALUES(?1,?2,60,1,coalesce(?3,0),?3 IS NOT NULL,
                    coalesce(?4,0),?4 IS NOT NULL,coalesce(?5,0),?5 IS NOT NULL,?6,?7)
                    ON CONFLICT(worker,at,span) DO UPDATE SET n=n+1,
                    cpu=cpu+excluded.cpu,nc=nc+excluded.nc,ram=ram+excluded.ram,nr=nr+excluded.nr,
                    disk=disk+excluded.disk,nd=nd+excluded.nd,idle=idle+excluded.idle,traffic=traffic+excluded.traffic",
                    params![s.key,minute,s.cpu,s.ram,s.disk,s.idle,s.traffic])?;
                tx.execute("INSERT INTO capacity VALUES(?,?,?,?,?)
                    ON CONFLICT(worker,minute) DO UPDATE SET idle=max(idle,excluded.idle),
                    full=max(full,excluded.full),peak=max(peak,excluded.peak)",
                    params![s.key,minute,s.idle,s.full,s.active])?;
                for job in s.jobs {
                    job.store(tx, &s.key, now)?;
                }
            }
            Ok(())
        })
    }

    fn write_statistics(
        &self,
        now: i64,
        save: impl FnOnce(&Connection) -> Result<()>,
    ) -> Result<()> {
        let mut db = self.stats_db(true)?.context("Open statistics")?;
        #[cfg(target_os = "linux")]
        let store = self.socket.with_extension("sqlite3");
        #[cfg(target_os = "linux")]
        let log = journal::prepare(&db, &store)?;
        // CLI and monitor writers share the DB. Acquire the write lock before reading its schema.
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute_batch(include_str!("statistics/schema.sql"))?;
        let oldest = now - RETENTION_SECONDS;
        // An older writer can own the shared hourly cleanup. Release expired
        // IDs before the next launch can reuse the same (worker,id) key.
        tx.execute("DELETE FROM pick_markers WHERE at<?", [oldest])?;
        save(&tx)?;
        let hour = now / 3600 * 3600;
        // Run once per hour on the first receipt-aware write, even without clock skew.
        if tx.execute("INSERT OR IGNORE INTO receipt_retention VALUES(?)", [hour])? != 0 {
            tx.execute("DELETE FROM receipt_retention WHERE hour<>?", [hour])?;
            tx.execute("DELETE FROM result_receipts WHERE finished<?", [oldest])?;
        }
        if tx.execute("INSERT OR IGNORE INTO retention VALUES(?)", [hour])? != 0 {
            tx.execute("DELETE FROM retention WHERE hour<>?", [hour])?;
            tx.execute("DELETE FROM capacity WHERE minute<?", [oldest])?;
            tx.execute("DELETE FROM launches WHERE at<?", [oldest])?;
            tx.execute("DELETE FROM launch_choices WHERE at<?", [oldest])?;
            prune_submit_details(&tx, oldest)?;
            forecast::prune(&tx, oldest)?;
            tx.execute("DELETE FROM joined_requests WHERE at<?", [oldest])?;
            tx.execute("DELETE FROM downloads WHERE at<?", [oldest])?;
            tx.execute("DELETE FROM job_reservations WHERE finished<?", [oldest])?;
            tx.execute("DELETE FROM job_facts WHERE finished<?", [oldest])?;
            tx.execute("DELETE FROM completed WHERE finished<?", [oldest])?;
            tx.execute("DELETE FROM usage WHERE at<?", [oldest])?;
            let cutoff = hour - 2 * DAY;
            tx.execute("INSERT OR REPLACE INTO usage
                SELECT worker,at/3600*3600,3600,sum(n),sum(cpu),sum(nc),sum(ram),sum(nr),sum(disk),sum(nd),sum(idle),sum(traffic)
                FROM usage WHERE at<? AND span=60 GROUP BY worker,at/3600",[cutoff])?;
            tx.execute("DELETE FROM usage WHERE at<? AND span=60", [cutoff])?;
        }
        tx.commit()?;
        #[cfg(target_os = "linux")]
        if log {
            journal::trim(&db, &store);
        }
        Ok(())
    }

    pub fn statistics(&self, hosts: &[HostConfig], days: u32) -> Result<Report> {
        self.report_at(hosts, days, timestamp())
    }

    pub fn worker_statistics(&self, hosts: &[HostConfig], days: u32) -> Result<Report> {
        self.read_stats(hosts, days, timestamp(), false)
    }

    /// Two adjacent periods, oldest first, from the same read-only snapshot.
    /// Fleet-wide statistics include attempts without a selected worker.
    pub fn compare_statistics(
        &self,
        hosts: &[HostConfig],
        days: u32,
        all: bool,
    ) -> Result<(Report, Report)> {
        self.compare_at(hosts, days, timestamp(), all)
    }

    /// Path scoped to this catalog and SSH program, in the private monitor directory.
    pub fn comparison_request(&self) -> Result<std::path::PathBuf> {
        self.check_directory()?;
        Ok(self.socket.with_extension("comparison.pending"))
    }

    pub fn compare_at(
        &self,
        hosts: &[HostConfig],
        days: u32,
        now: i64,
        all: bool,
    ) -> Result<(Report, Report)> {
        ensure!(matches!(days, 1 | 7), "Compare 1 or 7 days");
        let Some(mut db) = self.stats_db(false)? else {
            return Ok((Report::empty(days), Report::empty(days)));
        };
        let tx = db.transaction()?;
        let period = |end| Self::read_period(&tx, hosts, days, end, all);
        Ok((period(now - days as i64 * DAY)?, period(now)?))
    }

    fn report_at(&self, hosts: &[HostConfig], days: u32, now: i64) -> Result<Report> {
        self.read_stats(hosts, days, now, true)
    }

    fn read_stats(&self, hosts: &[HostConfig], days: u32, now: i64, all: bool) -> Result<Report> {
        ensure!(matches!(days, 1 | 7 | 30), "Choose 1, 7 or 30 days");
        let Some(mut db) = self.stats_db(false)? else {
            return Ok(Report::empty(days));
        };
        let tx = db.transaction()?;
        Self::read_period(&tx, hosts, days, now, all)
    }

    // Apply (from, now] to every observation. An event on a boundary belongs
    // to the period ending there, even when both reports are requested at once.
    fn read_period(
        db: &Connection,
        hosts: &[HostConfig],
        days: u32,
        now: i64,
        all: bool,
    ) -> Result<Report> {
        let mut report = Report::empty(days);
        // The file exists before the first write is complete.
        let ready = "SELECT count(*)>0 FROM sqlite_master WHERE name='usage'";
        if !db.query_row(ready, [], |r| r.get::<_, bool>(0))? {
            return Ok(report);
        }
        let from = now - days as i64 * DAY;
        let step = match days {
            1 => 3600,
            7 => 21600,
            _ => DAY,
        };
        let count = (days as i64 * DAY / step) as usize;
        let mut metrics = analytics::Accumulator::new(db)?;
        let mut projects = std::collections::BTreeMap::<String, Project>::new();
        for host in hosts {
            let hash = key(&host.name, &host.ssh);
            let mut w = db.query_row(
                "SELECT sum(n),sum(cpu)/sum(nc),sum(ram)/sum(nr),sum(disk)/sum(nd),
                        100.0*sum(idle)/sum(n),sum(traffic)
                 FROM usage WHERE worker=? AND at>? AND at<=?",
                params![hash, from, now],
                |r| {
                    Ok(Worker {
                        name: host.name.clone(),
                        samples: r.get::<_, Option<u64>>(0)?.unwrap_or(0),
                        cpu: r.get(1)?,
                        ram: r.get(2)?,
                        disk: r.get(3)?,
                        idle_pct: r.get(4)?,
                        stream_bytes: r.get::<_, Option<u64>>(5)?.unwrap_or(0),
                        cpu_series: vec![None; count],
                        ram_series: vec![None; count],
                        ..Default::default()
                    })
                },
            )?;
            let mut series = db.prepare_cached(
                "SELECT (at-?2-1)/?4,sum(cpu)/sum(nc),sum(ram)/sum(nr) FROM usage
                WHERE worker=?1 AND at>?2 AND at<=?3 GROUP BY 1",
            )?;
            let mut rows = series.query(params![hash, from, now, step])?;
            while let Some(row) = rows.next()? {
                let b = row.get::<_, usize>(0)?.min(count - 1);
                w.cpu_series[b] = row.get(1)?;
                w.ram_series[b] = row.get(2)?;
            }
            metrics.worker(db, &hash, from, now, &mut w, &mut projects)?;
            if w.jobs > 0 || w.samples > 0 {
                report.workers.push(w);
            }
        }
        report.analytics = metrics.finish(db, from, now, all && !hosts.is_empty())?;
        // A missing or unreadable optional index must not hide the rest of the report.
        (
            report.analytics.forecast_accuracy,
            report.analytics.pick_comparison,
        ) = forecast_observations::read(db, hosts, from, now).unwrap_or_default();
        report.projects = projects
            .into_values()
            .map(|mut p| {
                p.avg_seconds /= p.jobs as f64;
                p
            })
            .collect();
        report.projects.sort_by_key(|a| std::cmp::Reverse(a.jobs));
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keeps_only_measured_intervals_and_deduplicates_history() {
        let d = tempfile::tempdir().unwrap();
        let db = Endpoint::new(d.path(), "catalog".as_ref(), "/bin/ssh".as_ref());
        let mut host = HostConfig {
            name: "one".into(),
            ssh: "private@target".into(),
            ..Default::default()
        };
        let mut h = HostStatus {
            name: host.name.clone(),
            ssh: host.ssh.clone(),
            ram_total_gb: 10.,
            ram_used_gb: 6.,
            ..Default::default()
        };
        let now = 100 * DAY + 4500;
        assert!(db.report_at(&[], 8, now).is_err());
        assert!(db.statistics(&[], 7).unwrap().workers.is_empty());
        h.history.push(HistoryJob {
            id: "one".into(),
            project: "docs".into(),
            finished_at: now - 120,
            exit_code: 4,
            duration_s: 27,
            cmd: "must-not-persist".into(),
            ..Default::default()
        });
        for (t, cpu) in [(0, Some(20.)), (61, Some(40.)), (95, None)] {
            h.cpu_pct = cpu;
            db.record_at(vec![Sample::from_host(&h, 400)], now - 120 + t)
                .unwrap();
        }
        let report = db.report_at(std::slice::from_ref(&host), 1, now).unwrap();
        let w = &report.workers[0];
        assert_eq!((w.jobs, w.failed, w.avg_seconds), (1, 1, Some(27.)));
        assert_eq!(report.projects[0].failed, 1);
        assert_eq!(
            (w.samples, w.cpu, w.ram, w.stream_bytes),
            (3, Some(30.), Some(60.), 1200)
        );
        assert_eq!(w.failures, [(4, 1)]);
        assert_eq!(w.cpu_series.iter().flatten().count(), 1);
        let raw = String::from_utf8_lossy(&fs::read(db.socket.with_extension("sqlite3")).unwrap())
            .into_owned();
        assert!(!raw.contains("private@target") && !raw.contains("must-not-persist"));
        db.record_at(vec![Sample::from_host(&h, 0)], now + 4 * DAY)
            .unwrap();
        let report = db
            .report_at(std::slice::from_ref(&host), 7, now + 4 * DAY)
            .unwrap();
        assert_eq!(report.workers[0].samples, 4);
        assert_eq!(report.workers[0].jobs, 1);
        assert_eq!(report.workers[0].cpu, Some(30.));
        db.record_at(vec![Sample::from_host(&h, 0)], now + 35 * DAY)
            .unwrap();
        let report = db
            .report_at(std::slice::from_ref(&host), 30, now + 35 * DAY)
            .unwrap();
        assert_eq!((report.workers[0].samples, report.workers[0].jobs), (1, 0));
        host.ssh = "another".into();
        assert!(
            db.report_at(&[host], 30, now + 35 * DAY)
                .unwrap()
                .workers
                .is_empty()
        );
    }

    /// The file exists before the first write is complete. A report must not fail then.
    #[test]
    fn a_report_during_the_first_write_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let ep = Endpoint::new(dir.path(), "hosts".as_ref(), "/bin/ssh".as_ref());
        let hosts = [HostConfig::default()];
        let json = |report: Report| serde_json::to_value(report).unwrap();
        let mut db = ep.stats_db(true).unwrap().unwrap();
        #[cfg(target_os = "linux")]
        journal::prepare(&db, &ep.socket.with_extension("sqlite3")).unwrap();
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        tx.execute_batch(include_str!("statistics/schema.sql"))
            .unwrap();
        let empty = json(Report::empty(7));
        assert_eq!(json(ep.report_at(&hosts, 7, 0).unwrap()), empty);
        let (before, now) = ep.compare_at(&hosts, 7, 0, true).unwrap();
        assert_eq!((json(before), json(now)), (empty.clone(), empty));
    }
}
