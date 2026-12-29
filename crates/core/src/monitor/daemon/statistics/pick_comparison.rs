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

pub(super) struct Marker {
    pub workload: [u8; 32],
    pub recommended: bool,
    pub cache: u8,
}

#[derive(Default)]
pub(super) struct Samples(BTreeMap<Group, Vec<Run>>);

impl Samples {
    pub(super) fn push(
        &mut self,
        marker: Marker,
        machine: usize,
        at: i64,
        finish: i64,
        job: &JobTiming,
    ) {
        let Marker {
            workload,
            recommended,
            cache,
        } = marker;
        // Each cache component is inapplicable (0), absent (2) or present (3).
        // An unknown observation (1) cannot establish comparable conditions.
        if !matches!(cache, 0 | 2 | 3 | 8 | 10 | 11 | 12 | 14 | 15) {
            return;
        }
        let Some((total, start)) = measured(job, finish) else {
            return;
        };
        self.0
            .entry(Group {
                workload,
                synced: job.sync_ms.is_some(),
                cache,
            })
            .or_default()
            .push(Run {
                machine,
                recommended,
                // The acknowledgement can follow a short job. Cover the whole
                // worker interval and its client timestamp, even with clock skew.
                start: at.min(start),
                end: finish.max(at),
                total,
            });
    }

    pub(super) fn finish(mut self) -> Option<PickComparison> {
        let mut deltas = Vec::new();
        for runs in self.0.values_mut() {
            pair(runs, &mut deltas);
        }
        summarize(deltas)
    }
}

fn measured(job: &JobTiming, finish: i64) -> Option<(i64, i64)> {
    // Same phases as ForecastResult. Setup is already included, pull is not.
    let seconds = job.duration_s?;
    let total = seconds
        .checked_mul(1000)?
        .checked_add(job.select_ms?)?
        .checked_add(job.wait_ms?)?
        .checked_add(job.sync_ms.unwrap_or(0))?
        .checked_add(job.submit_ms?)?;
    Some((
        i64::try_from(total).ok()?,
        finish.checked_sub(i64::try_from(seconds).ok()?)?,
    ))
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
