//! Pair completed observations. No additional runs, remote reads or changes
//! to selection. Only a client that saw the user's choice can label a run.
use super::*;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickMethod {
    Auto,
    Recommended,
}

impl PickMethod {
    pub(super) fn record(self, db: &Connection, worker: &[u8], id: &str, at: i64) -> Result<()> {
        let method = match self {
            Self::Auto => "auto",
            Self::Recommended => "recommended",
        };
        db.execute(
            "INSERT OR IGNORE INTO pick_markers(worker,id,at,method)
             SELECT worker,id,at,?4 FROM job_forecasts WHERE worker=?1 AND id=?2 AND at=?3",
            params![worker, id, at, method],
        )?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct PickComparison {
    pub samples: u64,
    pub auto_faster: u64,
    pub recommended_faster: u64,
    /// Median of measured Auto minus recommended times, including ties.
    pub median_delta_ms: i64,
}

#[derive(Debug)]
struct Run {
    machine: usize,
    recommended: bool,
    start: i64,
    end: i64,
    total: i64,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Group {
    workload: [u8; 32],
    synced: bool,
    cache: u8,
}

fn sample(row: &rusqlite::Row<'_>, machine: usize) -> Option<(Group, Run)> {
    let workload = row.get::<_, Vec<u8>>(0).ok()?.try_into().ok()?;
    let recommended = row.get(1).ok()?;
    let at = row.get::<_, i64>(2).ok()?;
    let finish = row.get::<_, i64>(3).ok()?;
    let seconds = row.get::<_, i64>(4).ok()?;
    let select = row.get::<_, i64>(5).ok()?;
    let wait = row.get::<_, i64>(6).ok()?;
    let sync = row.get::<_, Option<i64>>(7).ok()?;
    let submit = row.get::<_, i64>(8).ok()?;
    let cache = row.get::<_, u8>(9).ok()?;
    // Each cache component is inapplicable (0), absent (2) or present (3).
    // An unknown observation (1) cannot establish comparable conditions.
    if !matches!(cache, 0 | 2 | 3 | 8 | 10 | 11 | 12 | 14 | 15) {
        return None;
    }
    // Same phases as ForecastResult. Setup is already included, pull is not.
    let total = seconds
        .checked_mul(1000)?
        .checked_add(select)?
        .checked_add(wait)?
        .checked_add(sync.unwrap_or(0))?
        .checked_add(submit)?;
    Some((
        Group {
            workload,
            synced: sync.is_some(),
            cache,
        },
        Run {
            machine,
            recommended,
            // The acknowledgement can follow a short job. Cover the whole
            // worker interval and its client timestamp, even with clock skew.
            start: at.min(finish.checked_sub(seconds)?),
            end: finish.max(at),
            total,
        },
    ))
}

pub(super) fn read(
    db: &Connection,
    hosts: &[HostConfig],
    from: i64,
    now: i64,
) -> Result<Option<PickComparison>> {
    if hosts.len() < 2 {
        return Ok(None);
    }
    let (ready, cache): (bool, bool) = db.query_row(
        "SELECT count(*) FILTER(WHERE name IN ('pick_markers','job_forecasts','launches',
                 'completed','job_facts','submit_details','joined_requests'))=7,
                count(*) FILTER(WHERE name='forecast_cache')=1
         FROM sqlite_master WHERE type='table'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if !ready
        || !db.query_row(
            "SELECT count(DISTINCT method)=2 FROM pick_markers WHERE at>? AND at<=?",
            [from, now],
            |r| r.get::<_, bool>(0),
        )?
    {
        return Ok(None);
    }
    let (state, join) = if cache {
        (
            "coalesce(k.state,0)",
            "LEFT JOIN forecast_cache k
            ON k.worker=f.worker AND k.id=f.id AND k.at=f.at",
        )
    } else {
        ("0", "")
    };
    let completed = completed_in_period(db)?;
    // Check ID uniqueness and concurrent work before applying period or
    // outcome filters. In finish order, any overlap is detected by either
    // the latest preceding finish or the earliest subsequent start. CROSS
    // JOIN keeps the timeline as the outer loop for indexed result lookups.
    let mut stmt = db.prepare(&format!(
        "WITH starts AS (
            SELECT id, at, select_ms, wait_ms, sync_ms, submit_ms
            FROM launches WHERE worker=?1 AND id IS NOT NULL GROUP BY id
            HAVING count(*)=1 AND at>?2 AND at<=?3 AND outcome='accepted'
               AND pressure IS NULL AND select_ms>=0 AND wait_ms>=0
               AND (sync_ms IS NULL OR sync_ms>=0) AND submit_ms>=0
         ), timeline AS (
            SELECT id, finished, count(*) OVER (PARTITION BY id) AS observations,
                max(finished) FILTER(WHERE duration BETWEEN 1 AND finished)
                    OVER (ORDER BY finished,id ROWS BETWEEN UNBOUNDED PRECEDING AND 1 PRECEDING) AS prior_end,
                min(finished-duration) FILTER(WHERE duration BETWEEN 1 AND finished)
                    OVER (ORDER BY finished,id ROWS BETWEEN 1 FOLLOWING AND UNBOUNDED FOLLOWING) AS next_start
            FROM completed WHERE worker=?1
         )
         SELECT f.workload, m.method='recommended', s.at, c.local_end, c.duration,
                s.select_ms, s.wait_ms, s.sync_ms, s.submit_ms, {state}
         FROM timeline t CROSS JOIN {completed} c ON c.id=t.id AND c.finished=t.finished
         JOIN starts s ON t.id=s.id
         JOIN job_facts j ON j.worker=c.worker AND j.finished=c.finished AND j.id=c.id
         JOIN job_forecasts f ON f.worker=c.worker AND f.id=c.id AND f.at=s.at
         JOIN pick_markers m ON m.worker=f.worker AND m.id=f.id AND m.at=f.at
         LEFT JOIN submit_details d ON d.worker=f.worker AND d.id=f.id AND d.at=f.at
         {join}
         WHERE t.observations=1 AND c.code=0 AND j.kind='success' AND c.duration BETWEEN 1 AND c.finished
           AND (t.prior_end IS NULL OR t.prior_end<=c.finished-c.duration)
           AND (t.next_start IS NULL OR t.next_start>=c.finished)
           AND (d.mode IS NULL OR d.mode!='mixed')
           AND s.id NOT IN (SELECT id FROM joined_requests WHERE worker=?1)"
    ))?;
    let mut groups = BTreeMap::<Group, Vec<Run>>::new();
    // Deduplicate repeated filters and never pair aliases for the same SSH target.
    let targets: BTreeSet<_> = hosts.iter().map(|h| (&h.ssh, &h.name)).collect();
    let mut machines = BTreeMap::new();
    for (ssh, name) in targets {
        let hash = key(name, ssh);
        let next = machines.len();
        let machine = *machines.entry(ssh).or_insert(next);
        let mut rows = stmt.query(params![hash, from, now])?;
        while let Some(row) = rows.next()? {
            if let Some((group, run)) = sample(row, machine) {
                groups.entry(group).or_default().push(run);
            }
        }
    }
    let mut deltas = Vec::new();
    for runs in groups.values_mut() {
        pair(runs, &mut deltas);
    }
    Ok(summarize(deltas))
}

// Maintain one latest start per machine. Excluding the current worker needs
// at most two lookups, even when one worker dominates a long history.
#[derive(Default)]
struct Available {
    by_machine: BTreeMap<usize, BinaryHeap<(i64, usize)>>,
    latest: BTreeSet<((i64, usize), usize)>,
}

impl Available {
    fn insert(&mut self, run: &Run, index: usize) {
        let list = self.by_machine.entry(run.machine).or_default();
        if let Some(&top) = list.peek() {
            self.latest.remove(&(top, run.machine));
        }
        list.push((run.start, index));
        self.latest.insert((*list.peek().unwrap(), run.machine));
    }

    fn take(&mut self, run: &Run) -> Option<usize> {
        let &(top, machine) = self.latest.iter().rev().find(|(_, m)| *m != run.machine)?;
        if run.start.abs_diff(top.0) > DAY as u64 {
            return None;
        }
        self.latest.remove(&(top, machine));
        let list = self.by_machine.get_mut(&machine)?;
        list.pop();
        if let Some(&next) = list.peek() {
            self.latest.insert((next, machine));
        }
        Some(top.1)
    }
}

fn pair(runs: &mut [Run], deltas: &mut Vec<i64>) {
    runs.sort_by_key(|r| (r.start, r.end, r.machine));
    let mut pending = BinaryHeap::<Reverse<(i64, usize)>>::new();
    let mut ready = [Available::default(), Available::default()];
    for (i, run) in runs.iter().enumerate() {
        while let Some(&Reverse((end, index))) = pending.peek() {
            if end > run.start {
                break;
            }
            pending.pop();
            let earlier = &runs[index];
            ready[usize::from(earlier.recommended)].insert(earlier, index);
        }
        if let Some(index) = ready[usize::from(!run.recommended)].take(run) {
            let other = &runs[index];
            deltas.push(if run.recommended {
                other.total - run.total
            } else {
                run.total - other.total
            });
        } else {
            pending.push(Reverse((run.end, i)));
        }
    }
}

fn summarize(mut deltas: Vec<i64>) -> Option<PickComparison> {
    let n = deltas.len();
    if n == 0 {
        return None;
    }
    deltas.sort_unstable();
    Some(PickComparison {
        samples: n as u64,
        auto_faster: deltas.iter().filter(|&&d| d < -1000).count() as u64,
        recommended_faster: deltas.iter().filter(|&&d| d > 1000).count() as u64,
        median_delta_ms: i64::midpoint(deltas[(n - 1) / 2], deltas[n / 2]),
    })
}

#[cfg(test)]
mod tests;
