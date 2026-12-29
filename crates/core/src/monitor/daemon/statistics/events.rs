//! The CLI records lifecycle events even when the monitor is offline. No command text,
//! session identifiers, file paths, environment or error descriptions enter these tables.
use super::*;

fn caller(raw: &str) -> &'static str {
    match raw.trim() {
        "codex" => "codex",
        "claude" => "claude",
        "cursor" => "cursor",
        "opencode" => "opencode",
        "gemini" => "gemini",
        "omp" => "omp",
        "pi" => "pi",
        "agy" => "agy",
        "user" | "fleet" | "fleet-next" => "user",
        "" => "unknown",
        _ => "other",
    }
}

impl From<&HistoryJob> for ResultRow {
    fn from(job: &HistoryJob) -> Self {
        let kind = match job.issue() {
            None => "success",
            Some(crate::cli::JobIssue::Setup) => "setup",
            Some(crate::cli::JobIssue::JobTimeout) => "timeout",
            _ => "exit",
        };
        let seconds = i64::try_from(job.duration_s).unwrap_or(i64::MAX);
        Self {
            id: job.id.clone(),
            project: job.project.clone(),
            finished: job.finished_at,
            seconds,
            code: job.exit_code,
            caller: caller(&job.caller),
            kind,
            reservation: match job.exclusive {
                Some(true) => Some("exclusive"),
                _ if !job.locks.is_empty() => Some("resource"),
                Some(false) => Some("none"),
                None => None,
            },
            setup_s: job
                .setup_s
                .and_then(|s| i64::try_from(s).ok())
                .filter(|&s| s <= seconds),
        }
    }
}

impl ResultRow {
    pub(super) fn store(&self, db: &Connection, worker: &[u8], now: i64) -> Result<()> {
        if self.id.is_empty()
            || self.finished <= 0
            || !(now.saturating_sub(RETENTION_SECONDS)..=now.saturating_add(300))
                .contains(&self.finished)
        {
            return Ok(());
        }
        db.prepare_cached("INSERT OR IGNORE INTO completed VALUES(?,?,?,?,?,?)")?
            .execute(params![
                worker,
                self.id,
                self.finished,
                self.project,
                self.seconds,
                self.code
            ])?;
        // Preserve the first observation even outside the small skew window.
        // Another wait closer to the worker time must not change eligibility.
        if self.finished > now {
            db.prepare_cached("INSERT OR IGNORE INTO result_receipts VALUES(?,?,?,?)")?
                .execute(params![worker, self.finished, self.id, now])?;
        }
        // A legacy observer can miss the stop flag. Keep the confirmed stop
        // even if another observation later reports only a zero exit code.
        db.prepare_cached(
            "INSERT INTO job_facts VALUES(?,?,?,?,?,?)
             ON CONFLICT(worker,finished,id) DO UPDATE SET
                caller=CASE WHEN caller='unknown' THEN excluded.caller ELSE caller END,
                kind=CASE WHEN kind='success' THEN excluded.kind ELSE kind END
             WHERE (caller='unknown' AND excluded.caller!='unknown')
                OR (kind='success' AND excluded.kind!='success')",
        )?
        .execute(params![
            worker,
            self.finished,
            self.id,
            self.caller,
            self.kind,
            self.setup_s
        ])?;
        if let Some(reservation) = self.reservation {
            db.prepare_cached("INSERT OR IGNORE INTO job_reservations VALUES(?,?,?,?)")?
                .execute(params![worker, self.finished, self.id, reservation])?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub enum Outcome {
    Accepted,
    NoWorker,
    SyncFailed,
    Unconfirmed,
    Rejected,
    Invalid,
}

impl Outcome {
    fn key(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::NoWorker => "no_worker",
            Self::SyncFailed => "sync_failed",
            Self::Unconfirmed => "unconfirmed",
            Self::Rejected => "rejected",
            Self::Invalid => "invalid",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pressure {
    Slots,
    Exclusive,
    Resource,
    Memory,
    Cpu,
    Disk,
    Capability,
    Policy,
    Offline,
    Other,
}

impl Pressure {
    fn key(self) -> &'static str {
        match self {
            // Older clients store both full slots and exclusivity as "slots".
            Self::Slots => "slots_full",
            Self::Exclusive => "exclusive",
            Self::Resource => "resource",
            Self::Memory => "memory",
            Self::Cpu => "cpu",
            Self::Disk => "disk",
            Self::Capability => "capability",
            Self::Policy => "policy",
            Self::Offline => "offline",
            Self::Other => "other",
        }
    }
}

/// Whether Fleet or the caller picked the worker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Auto,
    Named,
}

impl Choice {
    fn key(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Named => "named",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SubmitMode {
    Agent,
    Script,
    Mixed,
}

impl SubmitMode {
    fn key(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Script => "script",
            Self::Mixed => "mixed",
        }
    }
}

/// Accumulate the same attempts as submit_ms, including explicit refusals.
/// Never retain a payload, a command line or the worker's response.
#[derive(Default)]
pub struct Submission {
    pick_method: Option<PickMethod>,
    forecast: Option<([u8; 32], Option<TimeEstimate>)>,
    sync_bytes: Option<i64>,
    forecast_cache: CacheState,
    mode: Option<SubmitMode>,
    ssh: Duration,
    request_bytes: u64,
    pub after_sync: Option<Duration>,
}

impl Submission {
    /// Only a standard automatic selection or an explicit --forecast-choice.
    pub fn set_pick_method(&mut self, method: PickMethod) {
        self.pick_method = Some(method);
    }

    /// Attach only after the worker confirms the launch. The key contains
    /// no raw command, and a missing estimate still indexes a warmup run.
    pub fn set_forecast(&mut self, workload: [u8; 32], estimate: Option<TimeEstimate>) {
        self.forecast = Some((workload, estimate));
        self.forecast_cache = CacheState::default();
    }

    pub fn set_forecast_cache(&mut self, state: CacheState) {
        self.forecast_cache = state;
    }

    /// A reported zero is different from missing statistics. Ignore values
    /// outside SQLite's integer range without losing the launch.
    pub fn set_sync_bytes(&mut self, bytes: u64) {
        self.sync_bytes = i64::try_from(bytes).ok();
    }

    pub fn record(&mut self, mode: SubmitMode, bytes: usize, ssh: Duration) {
        self.mode = Some(match self.mode {
            Some(previous) if previous != mode => SubmitMode::Mixed,
            _ => mode,
        });
        self.ssh += ssh;
        self.request_bytes = self.request_bytes.saturating_add(bytes as u64);
    }
}

#[derive(Default)]
pub struct Launch {
    pub select: Duration,
    pub wait: Duration,
    pub sync: Option<Duration>,
    pub submit: Option<Duration>,
    pub submission: Submission,
    pub pressure: Option<Pressure>,
    /// Unknown until the request names a worker or asks for automatic selection.
    pub choice: Option<Choice>,
}

fn ms(elapsed: Duration) -> i64 {
    i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
}

/// A busy writer failed to commit. Do not retry other failures or match their text.
pub fn statistics_busy(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<rusqlite::Error>()
        .and_then(rusqlite::Error::sqlite_error_code)
        == Some(rusqlite::ErrorCode::DatabaseBusy)
}

impl Endpoint {
    pub fn record_launch(
        &self,
        host: Option<&HostConfig>,
        id: Option<&str>,
        agent: &str,
        outcome: Outcome,
        event: &Launch,
    ) -> Result<()> {
        self.record_launch_at(host, id, agent, outcome, event, timestamp())
    }

    /// Keep the original launch time even if a foreground job has already finished.
    pub fn record_launch_at(
        &self,
        host: Option<&HostConfig>,
        id: Option<&str>,
        agent: &str,
        outcome: Outcome,
        event: &Launch,
        at: i64,
    ) -> Result<()> {
        let now = timestamp();
        if at < now - RETENTION_SECONDS {
            return Ok(());
        }
        let worker = host.map(|h| key(&h.name, &h.ssh)).unwrap_or_default();
        self.write_statistics(now, |db| {
            db.execute(
                "INSERT INTO launches VALUES(?,?,?,?,?,?,?,?,?,?)",
                params![
                    worker,
                    at,
                    id,
                    caller(agent),
                    outcome.key(),
                    event.pressure.map(Pressure::key),
                    ms(event.select),
                    ms(event.wait),
                    event.sync.map(ms),
                    event.submit.map(ms)
                ],
            )?;
            if let Some(choice) = event.choice {
                db.execute(
                    "INSERT INTO launch_choices VALUES(?,?,?,?)",
                    params![
                        worker,
                        at,
                        choice.key(),
                        matches!(outcome, Outcome::Accepted)
                    ],
                )?;
            }
            let submission = &event.submission;
            if matches!(outcome, Outcome::Accepted)
                && host.is_some()
                && let Some(id) = id.filter(|id| !id.is_empty())
                && let Some((workload, estimate)) = &submission.forecast
            {
                // Keep the key of a retry so a later failure can invalidate
                // old successes. Its timings may span more than one worker.
                let snapshot = estimate.as_ref().filter(|e| {
                    event.pressure.is_none()
                        && submission.mode != Some(SubmitMode::Mixed)
                        && e.is_valid()
                        && e.sync_ms.is_some() == event.sync.is_some()
                });
                forecast::record(
                    db,
                    &worker,
                    id,
                    at,
                    workload,
                    snapshot,
                    submission.forecast_cache,
                )?;
                if event.sync.is_some()
                    && event.pressure.is_none()
                    && submission.mode != Some(SubmitMode::Mixed)
                    && let Some(bytes) = submission.sync_bytes
                {
                    db.execute(
                        "INSERT OR IGNORE INTO sync_payloads(worker,id,at,bytes) VALUES(?,?,?,?)",
                        params![worker, id, at, bytes],
                    )?;
                }
                if event.pressure.is_none()
                    && submission.mode != Some(SubmitMode::Mixed)
                    && let Some(method) = submission.pick_method
                {
                    method.record(db, &worker, id, at)?;
                }
            }
            if let (Outcome::Accepted, Some(id), Some(mode)) = (outcome, id, submission.mode) {
                // An older daemon may have claimed this hour's cleanup without pruning this table.
                prune_submit_details(db, now - RETENTION_SECONDS)?;
                db.execute(
                    "INSERT OR IGNORE INTO submit_details VALUES(?,?,?,?,?,?,?)",
                    params![
                        worker,
                        id,
                        at,
                        mode.key(),
                        ms(submission.ssh),
                        submission.request_bytes,
                        submission.after_sync.map(ms),
                    ],
                )?;
            }
            Ok(())
        })
    }

    /// The daemon, wait, and a verified pull may all observe the same result.
    pub fn record_result(
        &self,
        host: &HostConfig,
        job: &HistoryJob,
        download: Option<(Duration, u64)>,
    ) -> Result<()> {
        let worker = key(&host.name, &host.ssh);
        let now = timestamp();
        self.write_statistics(now, |db| {
            if job.finished_at > 0 {
                ResultRow::from(job).store(db, &worker, now)?;
            }
            if let Some((elapsed, bytes)) = download {
                db.execute(
                    "INSERT OR IGNORE INTO downloads VALUES(?,?,?,?,?)",
                    params![worker, job.id, now, ms(elapsed), bytes],
                )?;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_return_of_124_before_the_limit_is_an_exit_and_not_a_timeout() {
        let kind = |seconds: u64, limit: Option<u64>, code: i32| {
            let job = HistoryJob {
                duration_s: seconds,
                timeout_s: limit,
                exit_code: code,
                ..Default::default()
            };
            ResultRow::from(&job).kind
        };
        assert_eq!(kind(30, Some(30), 124), "timeout");
        assert_eq!(kind(41, Some(30), 124), "timeout");
        assert_eq!(kind(29, Some(30), 124), "exit");
        assert_eq!(kind(30, Some(0), 124), "exit");
        assert_eq!(kind(30, None, 124), "exit");
        assert_eq!(kind(30, Some(30), 1), "exit");
        assert_eq!(kind(30, Some(30), 0), "success");
    }
}
