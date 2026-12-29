//! A recent, local reference for individual phases. There is no reliable
//! identity for downloaded artifacts, so pull times are never compared.
use super::*;
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

const MIN_RUNS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchStage {
    Select,
    Wait,
    Sync,
    AfterSync,
    Prepare,
    Ssh,
    Setup,
    Execution,
    WorkerTotal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LaunchDelay {
    pub stage: LaunchStage,
    pub measured_ms: u64,
    pub median_ms: u64,
    pub samples: usize,
}

#[derive(Default)]
pub(super) struct Reference {
    pub(super) delay: Option<LaunchDelay>,
    pub(super) complete: bool,
}

fn successful(job: &HistoryJob) -> bool {
    !job.id.is_empty()
        && job.started_at > 0
        && job.finished_at >= job.started_at
        && job.duration_s == (job.finished_at - job.started_at) as u64
        && job.setup_s.is_none_or(|setup| setup <= job.duration_s)
        && job.exit_code == 0
        && job.timed_out != Some(true)
        && job.stopped != Some(true)
        && job.artifact_error != Some(true)
        && job.failed_stage.is_none()
}

fn comparable(job: &HistoryJob, past: &HistoryJob) -> bool {
    past.finished_at < job.started_at
        && successful(past)
        && job.project == past.project
        && job.cmd == past.cmd
        && job.caller == past.caller
        && job.branch == past.branch
        && job.worktree == past.worktree
        && job.exclusive == past.exclusive
        && job.cpus == past.cpus
        && job.comparison_settings == past.comparison_settings
        && job.locks == past.locks
        && job.timeout_s == past.timeout_s
        && job.capture_changes == past.capture_changes
        && job.setup_s.is_some() == past.setup_s.is_some()
        && job.isolated_cwd_key == past.isolated_cwd_key
        && match &job.isolated_cwd_key {
            None => job.cwd == past.cwd,
            Some(key) => {
                !key.is_empty()
                    && job.cwd.as_ref().is_some_and(|s| !s.is_empty())
                    && past.cwd.as_ref().is_some_and(|s| !s.is_empty())
            }
        }
}

/// Match private input in the current snapshot before starting the background
/// read. Only worker keys, job IDs and timings leave this step.
#[derive(Default)]
pub struct RecentLaunches {
    target: String,
    workers: BTreeMap<Vec<u8>, BTreeMap<String, Completion>>,
}

struct Completion {
    finished: i64,
    duration: u64,
    setup: Option<u64>,
}

impl RecentLaunches {
    pub fn capture(hosts: &[HostStatus], id: &str) -> Self {
        let mut workers = BTreeMap::new();
        for host in hosts {
            if !host.history.iter().any(|job| job.id == id) {
                continue;
            }
            // Even a conflicting failure with the same ID makes the pair ambiguous.
            let mut unique = BTreeMap::new();
            for job in &host.history {
                if job.host == host.name {
                    unique
                        .entry(job.id.as_str())
                        .and_modify(|v| *v = None)
                        .or_insert(Some(job));
                }
            }
            let Some(job) = unique.get(id).copied().flatten() else {
                continue;
            };
            if !successful(job)
                || job.project.trim().is_empty()
                || job.cmd.trim().is_empty()
                // This is the CLI's truncation boundary.
                || job.cmd.chars().count() >= 300
                || job.exclusive.is_none()
                || job.cwd.is_none()
            {
                continue;
            }
            let matches: BTreeMap<_, _> = unique
                .into_values()
                .flatten()
                .filter(|past| past.id == id || comparable(job, past))
                .map(|past| {
                    (
                        past.id.clone(),
                        Completion {
                            finished: past.finished_at,
                            duration: past.duration_s,
                            setup: past.setup_s,
                        },
                    )
                })
                .collect();
            if matches.len() > MIN_RUNS {
                workers.insert(key(&host.name, &host.ssh), matches);
            }
        }
        Self {
            target: id.to_owned(),
            workers,
        }
    }

    pub(super) fn analyze(
        &self,
        db: &Connection,
        hash: &[u8],
        id: &str,
        from: i64,
        now: i64,
    ) -> Result<Reference> {
        let Some(matches) = self.workers.get(hash).filter(|_| id == self.target) else {
            return Ok(Reference::default());
        };
        // Keep local worker results useful on old databases, and for jobs
        // launched by other clients. Never create missing tables on read.
        let (has_choices, has_details): (bool, bool) = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='launch_choices'),
                    EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='submit_details')",
            [], |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        // A choice has only second precision and no job ID. It is attributable
        // only if one accepted launch matches one accepted choice at that time.
        let picks = if has_choices {
            "SELECT at, choice FROM launch_choices JOIN launches USING(worker,at)
             WHERE worker=?1 AND at IN (SELECT at FROM starts) AND accepted AND outcome='accepted'
             GROUP BY at HAVING count(*)=1"
        } else {
            "SELECT NULL AS at, NULL AS choice WHERE 0"
        };
        let details = if has_details {
            "SELECT id, at, mode, request_bytes, after_sync_ms, ssh_ms FROM submit_details
             WHERE worker=?1 AND mode IN ('agent','script') AND request_bytes>0"
        } else {
            "SELECT NULL AS id, NULL AS at, NULL AS mode, NULL AS request_bytes,
                    NULL AS after_sync_ms, NULL AS ssh_ms WHERE 0"
        };
        let completed = completed_in_period(db)?;
        // Group before filtering failures so reused IDs cannot look unique.
        let mut stmt = db.prepare(&format!(
            "WITH candidates AS (SELECT value AS id FROM json_each(?4)),
             starts AS (
                SELECT id, at, select_ms, wait_ms, sync_ms, submit_ms, pressure,
                       count(*)=1 AND outcome='accepted' AS accepted_once FROM launches
                WHERE worker=?1 AND at>?2 AND at<=?3 AND id IN (SELECT id FROM candidates)
                GROUP BY id
             ), results AS (
                SELECT id, finished, duration, setup_s FROM {completed} LEFT JOIN job_facts USING(worker,finished,id)
                WHERE id IN (SELECT id FROM candidates)
                GROUP BY id HAVING count(*)=1 AND code=0 AND kind='success'
             ), picks AS ({picks}), details AS ({details})
             SELECT results.id, starts.at, choice, mode, request_bytes, select_ms, wait_ms, sync_ms,
                    CASE WHEN sync_ms IS NOT NULL THEN after_sync_ms END,
                    submit_ms-ssh_ms, ssh_ms, setup_s, duration, finished,
                    pressure IS NOT NULL
             FROM results LEFT JOIN starts USING(id)
             LEFT JOIN picks USING(at) LEFT JOIN details ON details.id=results.id
                AND details.at=starts.at AND details.ssh_ms BETWEEN 0 AND starts.submit_ms
             WHERE starts.id IS NULL OR accepted_once",
        ))?;
        let ids = serde_json::to_string(&matches.keys().collect::<Vec<_>>())?;
        let mut rows = stmt.query(params![hash, from, now, ids])?;
        let mut current = None;
        let mut previous = Vec::new();
        while let Some(row) = rows.next()? {
            let job_id: String = row.get(0)?;
            let Some(completion) = matches.get(&job_id) else {
                continue;
            };
            if completion.setup != row.get::<_, Option<u64>>(11)?
                || completion.duration != row.get::<_, u64>(12)?
                || completion.finished != row.get::<_, i64>(13)?
                || completion.duration > u64::MAX / 1000
            {
                continue;
            }
            let mut run = Run {
                at: row.get(1)?,
                choice: row.get(2)?,
                mode: row.get(3)?,
                bytes: row.get(4)?,
                phases: [
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                    row.get(9)?,
                    row.get(10)?,
                    completion.setup.map(|s| s * 1000),
                    Some((completion.duration - completion.setup.unwrap_or_default()) * 1000),
                ],
            };
            // A refusal can contribute to the accumulated selection, sync and
            // submission on another worker. Wait and worker phases stay valid.
            if row.get::<_, bool>(14)? {
                run.phases[0] = None;
                run.phases[2..6].fill(None);
            }
            if job_id == id {
                current = Some(run);
            } else {
                previous.push(run);
            }
        }
        Ok(current.map_or_else(Reference::default, |job| job.analyze(&previous)))
    }
}

struct Run {
    at: Option<i64>,
    choice: Option<String>,
    mode: Option<String>,
    bytes: Option<u64>,
    phases: [Option<u64>; 8],
}

impl Run {
    fn comparable(&self, past: &Run, stage: LaunchStage) -> bool {
        use LaunchStage::*;
        if self.at.zip(past.at).is_some_and(|(now, then)| then >= now) {
            return false;
        }
        match stage {
            Select | Wait => self.choice.is_some() && self.choice == past.choice,
            Sync | Setup | Execution | WorkerTotal => true,
            AfterSync | Prepare | Ssh => {
                self.mode.is_some()
                    && self.mode == past.mode
                    && self.phases[2].is_some() == past.phases[2].is_some()
                    && self
                        .bytes
                        .zip(past.bytes)
                        .is_some_and(|(a, b)| a.abs_diff(b) <= a.min(b) / 4)
            }
        }
    }

    fn analyze(&self, previous: &[Run]) -> Reference {
        use LaunchStage::*;
        // Use the two parts of submit_ms, never its overlapping total. A missing
        // setup measurement leaves only a combined worker duration.
        let worker = if self.phases[6].is_some() {
            Execution
        } else {
            WorkerTotal
        };
        let mut complete = true;
        let delay = [Select, Wait, Sync, AfterSync, Prepare, Ssh, Setup, worker]
            .into_iter()
            .enumerate()
            .filter_map(|(i, stage)| {
                let measured_ms = self.phases[i]?;
                let mut times: Vec<_> = previous
                    .iter()
                    .filter(|r| self.comparable(r, stage))
                    .filter_map(|r| r.phases[i])
                    .collect();
                if times.len() < MIN_RUNS {
                    complete = false;
                    return None;
                }
                let median_ms = median(&mut times);
                let excess = measured_ms.checked_sub(median_ms)?;
                let min_ms = if matches!(stage, Setup | Execution | WorkerTotal) {
                    5000
                } else {
                    1000
                };
                if excess < min_ms || excess < median_ms {
                    return None;
                }
                // A noisy history needs a larger signal. Keep true zeroes and
                // compare by subtraction to avoid doubling a large median.
                for time in &mut times {
                    *time = time.abs_diff(median_ms);
                }
                (excess > median(&mut times).saturating_mul(3)).then_some(LaunchDelay {
                    stage,
                    measured_ms,
                    median_ms,
                    samples: times.len(),
                })
            })
            .max_by_key(|d| d.measured_ms - d.median_ms);
        Reference { delay, complete }
    }
}

fn median(times: &mut [u64]) -> u64 {
    times.sort_unstable();
    u64::midpoint(times[(times.len() - 1) / 2], times[times.len() / 2])
}
