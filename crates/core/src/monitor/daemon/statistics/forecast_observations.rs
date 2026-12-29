//! Match both forecast reports in one pass per table and worker. Keep only the
//! candidate IDs in memory. An unrelated job can still overlap a measured run.
use super::*;
use pick_comparison::Marker;
use rusqlite::{Row, Rows, Statement};
use std::collections::{BTreeMap, BTreeSet, HashMap};

struct Timing {
    select: u64,
    wait: u64,
    sync: Option<u64>,
    submit: u64,
}

impl Timing {
    fn read(row: &Row<'_>) -> Option<Self> {
        Some(Self {
            select: row.get(3).ok()?,
            wait: row.get(4).ok()?,
            sync: row.get(5).ok()?,
            submit: row.get(6).ok()?,
        })
    }
}

struct Candidate {
    at: i64,
    estimate: Option<TimeEstimate>,
    marker: Option<Marker>,
    launch: Option<Timing>,
    result: Option<(i64, u64)>,
}

impl Candidate {
    // Choice comparisons require an unambiguous ID across all stored rows.
    // Accuracy follows stats --job and checks the retention window as of now.
    fn reject(&mut self, in_retention: bool) {
        self.marker = None;
        if in_retention {
            self.estimate = None;
        }
    }
}

fn candidates(db: &Connection, details: bool, compare: bool, cache: bool) -> Result<Statement<'_>> {
    let (methods, single_method) = if details {
        (
            "LEFT JOIN submit_details d USING(worker,id,at)",
            "AND (d.mode IS NULL OR d.mode!='mixed')",
        )
    } else {
        ("", "")
    };
    let (columns, markers, filter) = if compare {
        (
            "f.workload, CASE WHEN m.method IS NOT NULL AND f.id NOT IN
              (SELECT id FROM joined_requests WHERE worker=?1) THEN m.method='recommended' END",
            "LEFT JOIN pick_markers m USING(worker,id,at)",
            "OR m.method IS NOT NULL",
        )
    } else {
        ("NULL,NULL", "", "")
    };
    let (state, states) = if compare && cache {
        (
            "coalesce(k.state,0)",
            "LEFT JOIN forecast_cache k USING(worker,id,at)",
        )
    } else {
        ("0", "")
    };
    Ok(db.prepare(&format!(
        "SELECT f.id,f.at,f.estimate,{columns},{state}
         FROM job_forecasts f {markers} {states} {methods}
         WHERE f.worker=?1 AND f.at>?2 AND f.at<=?3 AND f.id!=''
           AND (f.estimate IS NOT NULL {filter}) {single_method}"
    ))?)
}

fn marker(row: &Row<'_>) -> Option<Marker> {
    Some(Marker {
        recommended: row.get(4).ok()?,
        workload: row.get_ref(3).ok()?.as_blob().ok()?.try_into().ok()?,
        cache: row.get(5).ok()?,
    })
}

#[derive(Default)]
struct Observations {
    ids: HashMap<String, usize>,
    jobs: Vec<Candidate>,
}

impl Observations {
    fn load(mut rows: Rows<'_>) -> Result<Self> {
        let mut history = Self::default();
        while let Some(row) = rows.next()? {
            let estimate = row
                .get_ref(2)?
                .as_str()
                .ok()
                .and_then(|v| serde_json::from_str(v).ok());
            let marker = marker(row);
            if estimate.is_none() && marker.is_none() {
                continue;
            }
            let (Ok(id), Ok(at)) = (row.get(0), row.get(1)) else {
                continue;
            };
            history.ids.insert(id, history.jobs.len());
            history.jobs.push(Candidate {
                at,
                estimate,
                marker,
                launch: None,
                result: None,
            });
        }
        Ok(history)
    }

    fn index(&self, row: &Row<'_>) -> Option<usize> {
        self.ids.get(row.get_ref(0).ok()?.as_str().ok()?).copied()
    }

    fn launches(&mut self, mut rows: Rows<'_>, oldest: i64, now: i64) -> Result<()> {
        while let Some(row) = rows.next()? {
            let Some(i) = self.index(row) else { continue };
            let job = &mut self.jobs[i];
            let Ok(at) = row.get::<_, i64>(1) else {
                job.reject(true);
                continue;
            };
            if job.launch.is_some() || job.at != at || !row.get::<_, bool>(2)? {
                job.reject(at > oldest && at <= now);
                continue;
            }
            job.launch = Timing::read(row);
            if job.launch.is_none() {
                job.reject(true);
            }
        }
        Ok(())
    }

    fn results(&mut self, mut rows: Rows<'_>, from: i64, now: i64) -> Result<()> {
        // Read the (worker,finished,id) index backwards. The earliest later
        // start detects even a long job that spans several shorter ones.
        // Only the very next valid finish can invalidate the pending job.
        let mut later_start = i64::MAX;
        let mut pending: Option<(i64, usize)> = None;
        while let Some(row) = rows.next()? {
            let Ok(finished) = row.get::<_, i64>(1) else {
                if let Some(i) = self.index(row) {
                    self.jobs[i].marker = None;
                }
                continue;
            };
            let seconds = row.get::<_, i64>(2).unwrap_or(-1);
            let overlaps = finished > later_start;
            let interval = (1..=finished).contains(&seconds);
            if interval {
                if let Some((start, i)) = pending.take()
                    && start < finished
                {
                    self.jobs[i].marker = None;
                }
                later_start = later_start.min(finished - seconds);
            }
            let Some(i) = self.index(row) else { continue };
            let job = &mut self.jobs[i];
            let Ok(end) = row.get::<_, i64>(3) else {
                job.reject(true);
                continue;
            };
            if job.result.is_some()
                || end <= from
                || end > now
                || !(0..=finished).contains(&seconds)
                || !row.get::<_, bool>(4)?
            {
                job.reject(end > now - RETENTION_SECONDS && end <= now);
                continue;
            }
            if !row
                .get::<_, Option<i64>>(5)
                .is_ok_and(|setup| setup.is_none_or(|s| (0..=seconds).contains(&s)))
            {
                job.estimate = None;
            }
            // Whole-second rounding can yield a valid estimate comparison,
            // but no worker interval against which to check concurrent jobs.
            if overlaps || !interval {
                job.marker = None;
            } else if job.marker.is_some() {
                pending = Some((finished - seconds, i));
            }
            job.result = Some((end, seconds as u64));
        }
        Ok(())
    }
}

pub(super) fn read(
    db: &Connection,
    hosts: &[HostConfig],
    from: i64,
    now: i64,
) -> Result<(Option<ForecastAccuracy>, Option<PickComparison>)> {
    let (ready, details, markers, cache): (bool, bool, bool, bool) = db.query_row(
        "SELECT count(*) FILTER(WHERE name IN ('job_forecasts','job_facts','launches','completed'))=4,
                count(*) FILTER(WHERE name='submit_details')=1,
                count(*) FILTER(WHERE name IN ('pick_markers','joined_requests'))=2,
                count(*) FILTER(WHERE name='forecast_cache')=1
         FROM sqlite_master WHERE type='table'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    if !ready || hosts.is_empty() {
        return Ok((None, None));
    }
    let compare = details
        && markers
        && hosts.len() >= 2
        && db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pick_markers WHERE at>?1 AND at<=?2 AND method='auto')
            AND EXISTS(SELECT 1 FROM pick_markers WHERE at>?1 AND at<=?2 AND method='recommended')",
                [from, now],
                |r| r.get::<_, bool>(0),
            )
            .unwrap_or(false);
    let mut saved = candidates(db, details, compare, cache)
        .or_else(|_| candidates(db, details, false, false))?;
    let mut accuracy = forecast_accuracy::Samples::default();
    let mut pairs = pick_comparison::Samples::default();
    // Deduplicate repeated filters and never pair aliases for the same SSH target.
    let targets: BTreeSet<_> = hosts.iter().map(|h| (&h.ssh, &h.name)).collect();
    let mut machines = BTreeMap::new();
    let oldest = now - RETENTION_SECONDS;
    for (ssh, name) in targets {
        let hash = key(name, ssh);
        let mut history = Observations::load(saved.query(params![hash, from, now])?)?;
        if history.jobs.is_empty() {
            continue;
        }
        let all = history.jobs.iter().any(|j| j.marker.is_some());
        let bounds = if all { "" } else { "AND at>?2 AND at<=?3" };
        let mut launches = db.prepare_cached(&format!(
            "SELECT id,at,outcome='accepted' AND pressure IS NULL,select_ms,wait_ms,sync_ms,submit_ms
             FROM launches WHERE worker=?1 AND id IS NOT NULL {bounds}"
        ))?;
        let completed = if all {
            completed_history(db)?
        } else {
            completed_in_period(db)?
        };
        let mut results = db.prepare_cached(&format!(
            "SELECT c.id,c.finished,c.duration,c.local_end,coalesce(c.code=0 AND j.kind='success',0),j.setup_s
             FROM {completed} c LEFT JOIN job_facts j USING(worker,finished,id)
             ORDER BY c.finished DESC"
        ))?;
        let args = params![hash, oldest, now];
        let args = if all { &args[..1] } else { args };
        history.launches(launches.query(args)?, oldest, now)?;
        history.results(results.query(args)?, from, now)?;
        let next = machines.len();
        let machine = *machines.entry(ssh).or_insert(next);
        for candidate in history.jobs {
            let (Some(t), Some((end, seconds))) = (candidate.launch, candidate.result) else {
                continue;
            };
            let job = JobTiming {
                select_ms: Some(t.select),
                wait_ms: Some(t.wait),
                sync_ms: t.sync,
                submit_ms: Some(t.submit),
                duration_s: Some(seconds),
                exit_code: Some(0),
                result: Some("success".into()),
                ..Default::default()
            };
            if let Some(estimate) = candidate.estimate {
                accuracy.push(estimate, &job);
            }
            if let Some(marker) = candidate.marker {
                pairs.push(marker, machine, candidate.at, end, &job);
            }
        }
    }
    Ok((accuracy.finish(), pairs.finish()))
}

#[cfg(test)]
mod tests;
