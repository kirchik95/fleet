//! End a selection when no silent worker can still win it, or when it had enough time.
use super::{Machine, Monitor, Query, Reading, Requirements, daemon::Endpoint, in_order, parse};
use crate::{HostConfig, HostStatus};
use anyhow::Result;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::{Instant, sleep, sleep_until};

/// Answers of healthy workers arrive close together. Do not ask the daemon between them.
const SETTLE: Duration = Duration::from_millis(20);
/// The daemon gets a new frame when a job starts or ends, and otherwise every few seconds.
const ASK_AGAIN: Duration = Duration::from_millis(500);
/// The smallest part of a load average that can be left when a direct probe reads it. The
/// kernel lowers it by e^(-t/60) in t seconds, in steps of 5 s. A frame is valid for 20 s, an
/// agent can hand out a sample that is already 15 s old, and a probe ends after 9 s: 49 s, 0.44.
const LOAD_LEFT: f64 = 0.4;
/// The shortest time that silent workers get after the first usable answer. In 92 surveys of
/// a real pool, 99% of the answers from workers with a good connection arrived within it.
/// If the first answer took longer, every connection is slow, so wait as long again.
const PATIENCE: Duration = Duration::from_millis(600);

/// What one selection needs to know besides the direct readings.
#[derive(Debug)]
pub struct Contest<'a> {
    pub requirements: &'a Requirements,
    /// Its fresh frames can only rule a worker out. The winner always answers directly.
    pub daemon: Option<Endpoint>,
    /// The caller reports the reading of this worker even when it loses.
    pub shown: Option<&'a str>,
}

/// Selection order: group, score, then the place in the catalog. The smallest one wins.
type Rank = (usize, f64, usize);

/// A worker without a direct answer, with its place in the catalog.
type Silent = (usize, Arc<Machine>);

fn rank(req: &Requirements, index: usize, host: &HostStatus) -> Option<Rank> {
    let score = req.evaluate(host).ok()?;
    Some((req.group_priority(&host.capabilities)?, score, index))
}

/// Whether a direct probe of this silent worker can still beat the best answer. `frame` is
/// the fresh reading of the daemon. Without one, nothing is known about the worker.
fn can_win(
    best: Rank,
    (index, worker): &Silent,
    frame: Option<Reading>,
    query: &Query,
    req: &Requirements,
) -> bool {
    let Some(frame) = frame else { return true };
    // The jobs of the frame stay, because the agent reports the end of a job at once.
    // Give the worker the best possible value for everything else.
    let mut host = HostStatus {
        exclusive_lock: None,
        starting_jobs: 0,
        active_procs: Vec::new(),
        ram_avail_gb: f64::INFINITY,
        disk_free_gb: f64::INFINITY,
        admission_blocked: None,
        affinity: !query.affinity_dir.is_empty(),
        images_ready: !query.image_sets.is_empty(),
        // `state` below keeps an old exclusive state, so clear it first.
        state: Default::default(),
        ..frame.host
    };
    if let Some(load) = host.load.first_mut() {
        // Both readings are rounded to two decimals.
        *load = (*load * LOAD_LEFT - 0.01).max(0.0);
    }
    host.state = parse::state(&host, worker);
    rank(req, *index, &host).is_some_and(|rank| rank < best)
}

/// Return once every silent worker has a fresh frame that rules it out.
async fn decided(best: Rank, silent: &[Silent], query: &Query, contest: &Contest<'_>) {
    if silent.is_empty() {
        return;
    }
    let shown = silent
        .iter()
        .any(|(_, w)| contest.shown == Some(&w.config.name));
    let Some(daemon) = contest.daemon.as_ref().filter(|_| !shown) else {
        return std::future::pending().await;
    };
    let mut pause = SETTLE;
    'ask: loop {
        sleep(pause).await;
        pause = ASK_AGAIN;
        for item in silent {
            let frame = daemon.cached(&item.1, &Query::default()).await;
            if can_win(best, item, frame, query, contest.requirements) {
                continue 'ask;
            }
        }
        return;
    }
}

/// Return once the silent workers had enough time. A fallback never displaces the first
/// group, so wait for the first group without this limit.
async fn enough(best: Rank, limit: Instant, silent: &[Silent], req: &Requirements) {
    let ahead = |w: &Machine| req.group_priority(&w.config.capabilities) < Some(best.0);
    if silent.iter().any(|(_, w)| ahead(w)) {
        return std::future::pending().await;
    }
    sleep_until(limit).await;
}

impl Monitor {
    /// Direct readings for a selection. Leave out the workers that did not answer yet and
    /// cannot win or had enough time. If no worker qualifies, the result has every worker,
    /// as in `snapshot`.
    pub async fn snapshot_for_pick(
        &self,
        query: Query,
        approved: Option<&[&HostConfig]>,
        contest: &Contest<'_>,
    ) -> Result<Vec<Reading>> {
        let start = Instant::now();
        let mut poll = self.poll(query.clone(), false, approved).await?;
        let mut silent: Vec<Silent> = std::mem::take(&mut poll.workers)
            .into_iter()
            .enumerate()
            // The catalog alone rules these out.
            .filter(|(_, w)| contest.requirements.catalog_rejection(&w.config).is_none())
            .collect();
        let mut rows = Vec::new();
        let mut best = None::<Rank>;
        let mut limit = start;
        loop {
            let row = match best {
                None => poll.next().await?,
                Some(best) => tokio::select! {
                    biased;
                    row = poll.next() => row?,
                    () = decided(best, &silent, &query, contest) => None,
                    () = enough(best, limit, &silent, contest.requirements) => None,
                },
            };
            let Some((index, reading)) = row else { break };
            silent.retain(|(i, _)| *i != index);
            if let Some(new) = rank(contest.requirements, index, &reading.host)
                && best.is_none_or(|old| new < old)
            {
                if best.is_none_or(|old| new.0 < old.0) {
                    // The first usable answer of this group.
                    limit = Instant::now() + PATIENCE.max(start.elapsed());
                }
                best = Some(new);
            }
            rows.push((index, reading));
        }
        Ok(in_order(rows))
    }
}

#[cfg(test)]
mod tests;
