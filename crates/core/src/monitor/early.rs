//! End a selection when the catalog proves that no silent worker can still win it.
use super::{Machine, Monitor, Poll, Query, Reading, Requirements, Source, in_order, parse};
use crate::{HostConfig, HostStatus};
use anyhow::Result;
use std::sync::Arc;

/// Group, then score. The smallest one wins. Equal ranks go by the place in the catalog.
type Rank = (usize, f64);

fn rank(req: &Requirements, host: &HostStatus) -> Option<Rank> {
    let score = req.evaluate(host).ok()?;
    Some((req.group_priority(&host.capabilities)?, score))
}

/// The best rank of any possible direct answer, or nothing if no answer can qualify.
///
/// Only the catalog counts. No earlier reading of the worker is a fact here, also not a fresh
/// frame of the daemon: before the direct probe reads them, a job can end, a lock can go and
/// the load can fall. The age of a frame starts at its arrival, so nobody knows how far the
/// load fell since its sample. On Linux even the number of cores depends on the process.
fn best_case(worker: &Machine, query: &Query, req: &Requirements) -> Option<Rank> {
    let config = &worker.config;
    if !req.allows_project(config) || config.fleet_policy.blocks_without_end() {
        return None;
    }
    let mut host = HostStatus {
        reachable: true,
        // A temporary policy can end before the answer.
        admission_blocked: None,
        ram_avail_gb: f64::INFINITY,
        disk_free_gb: f64::INFINITY,
        affinity: !query.affinity_dir.is_empty(),
        images_ready: !query.image_sets.is_empty(),
        ..worker.initial()
    };
    host.state = parse::state(&host, worker);
    rank(req, &host)
}

/// The workers of one selection, by their place in the catalog.
struct Race {
    best_cases: Vec<Option<Rank>>,
    /// Workers that the selection may leave out while they are silent.
    optional: Vec<bool>,
    silent: Vec<bool>,
    best: Option<Rank>,
}

impl Race {
    /// The caller reports the reading of the `shown` worker even when it loses.
    fn new(
        workers: &[Arc<Machine>],
        query: &Query,
        req: &Requirements,
        shown: Option<&str>,
    ) -> Self {
        let cases = workers.iter().map(|w| best_case(w, query, req));
        let best_cases: Vec<_> = cases.collect();
        let optional = workers.iter().zip(&best_cases).map(|(worker, case)| {
            let ahead = |case: &Rank| best_cases.iter().flatten().any(|other| other < case);
            shown != Some(&worker.config.name) && case.as_ref().is_none_or(ahead)
        });
        Self {
            optional: optional.collect(),
            silent: vec![true; workers.len()],
            best: None,
            best_cases,
        }
    }

    fn answered(&mut self, index: usize, rank: Option<Rank>) {
        self.silent[index] = false;
        if let Some(rank) = rank
            && self.best.is_none_or(|best| rank < best)
        {
            self.best = Some(rank);
        }
    }

    /// Whether every silent worker loses to the best answer, whatever it would say.
    fn over(&self) -> bool {
        self.best.is_some_and(|best| {
            (0..self.silent.len()).all(|i| {
                let loses = self.best_cases[i].is_none_or(|case| best < case);
                !self.silent[i] || self.optional[i] && loses
            })
        })
    }
}

impl Monitor {
    /// Direct readings for a selection. Leave out the workers that did not answer yet and
    /// cannot win. If no worker qualifies, the result has every worker, as in `snapshot`.
    pub async fn snapshot_for_pick(
        &self,
        query: Query,
        approved: Option<&[&HostConfig]>,
        req: &Requirements,
        shown: Option<&str>,
    ) -> Result<Vec<Reading>> {
        let (workers, source) = self.direct().workers(&query, approved).await?;
        let mut race = Race::new(&workers, &query, req, shown);
        let apart = match &*source {
            Source::Remote(ssh) => {
                let mut ssh = ssh.clone();
                ssh.cancellable = true;
                Arc::new(Source::Remote(ssh))
            }
            Source::Demo(_) => Arc::clone(&source),
        };
        let sources = race.optional.iter().map(|optional| match optional {
            true => Arc::clone(&apart),
            false => Arc::clone(&source),
        });
        let mut poll = Poll::start(workers.into_iter().zip(sources), query, false);
        let mut rows = Vec::new();
        while !race.over()
            && let Some((index, reading)) = poll.next().await?
        {
            race.answered(index, rank(req, &reading.host));
            rows.push((index, reading));
        }
        Ok(in_order(rows))
    }
}

#[cfg(test)]
mod tests;
