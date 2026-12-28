//! Use only the selected worker's current snapshot. Its clock measures both
//! elapsed time and completed runs, including setup.
use fleet_core::{FleetJob, HostStatus, L10n, Language, l10n::ru_plural};
use std::collections::HashSet;

const MAX_AGE_S: i64 = 30 * 24 * 60 * 60;
const MIN_RUNS: usize = 3;

fn median(sorted: &[u64]) -> u64 {
    u64::midpoint(sorted[(sorted.len() - 1) / 2], sorted[sorted.len() / 2])
}

fn typical_duration(host: &HostStatus, job: &FleetJob) -> Option<(u64, usize)> {
    let start = job.started_at.filter(|&t| t > 0)?;
    if !host.reachable
        || job.project.trim().is_empty()
        || job.cmd.trim().is_empty()
        // The CLI stores at most 300 characters. Matching prefixes can hide different commands.
        || job.cmd.chars().count() >= 300
    {
        return None;
    }

    let mut attempts = HashSet::new();
    let mut durations = Vec::new();
    for past in &host.history {
        if past.host != host.name
            || past.project != job.project
            || past.cmd != job.cmd
            || past.branch != job.branch
            || past.worktree != job.worktree
            || past.cwd.is_none()
            || past.isolated_cwd_key != job.isolated_cwd_key
            || (job.isolated_cwd_key.is_none() && past.cwd.as_ref() != Some(&job.cwd))
            || past.exclusive.unwrap_or_default() != job.exclusive
            || past.locks != job.locks
            || past.id.is_empty()
            || past.id == job.id
            || past.finished_at <= 0
            || !(start - MAX_AGE_S..=start).contains(&past.finished_at)
            || !attempts.insert(past.id.as_str())
        {
            continue;
        }
        if past.exit_code == 0
            && past.stopped != Some(true)
            && past.timed_out != Some(true)
            && past.artifact_error != Some(true)
            && past.duration_s > 0
        {
            durations.push(past.duration_s);
        }
    }

    if durations.len() < MIN_RUNS {
        return None;
    }
    durations.sort_unstable();
    let center = median(&durations);
    durations.retain(|&s| s.abs_diff(center) <= center / 4);
    // At least two thirds of all comparable attempts must be consistent successes.
    let n = durations.len();
    (n >= MIN_RUNS && n * 3 >= attempts.len() * 2).then(|| (median(&durations), n))
}

pub(super) struct JobProgress {
    pub elapsed: String,
    pub outlook: String,
    pub reference: Option<String>,
    /// Time relative to the typical duration. Never imply that an active job has finished.
    pub time_fraction: Option<f32>,
    pub current: bool,
}

impl JobProgress {
    pub fn new(host: &HostStatus, job: &FleetJob, lang: Language, current: bool) -> Self {
        let current = current
            && host.reachable
            && !matches!(host.transport.as_str(), "disabled" | "deferred");
        let elapsed = if job.elapsed_s == 0 && job.started_at.is_none_or(|t| t <= 0) {
            L10n::pick(lang, "Время неизвестно", "Elapsed time unknown").into()
        } else {
            let time = L10n::duration(lang, job.elapsed_s);
            match lang {
                Language::Ru => format!("Прошло {time}"),
                Language::En => format!("{time} elapsed"),
            }
        };
        let Some((seconds, n)) = current.then(|| typical_duration(host, job)).flatten() else {
            return Self {
                elapsed,
                outlook: if current {
                    L10n::pick(
                        lang,
                        "Недостаточно данных для прогноза",
                        "Not enough data for an estimate",
                    )
                } else {
                    L10n::pick(lang, "Прогноз недоступен", "Estimate unavailable")
                }
                .into(),
                reference: None,
                time_fraction: None,
                current,
            };
        };
        let usual = L10n::duration(lang, seconds);
        let delta = L10n::duration(lang, seconds.abs_diff(job.elapsed_s));
        let reference = match lang {
            Language::Ru => {
                let runs = ru_plural(n, "запуск", "запуска", "запусков");
                format!("Обычно {usual}  ·  {n} {runs}")
            }
            Language::En => format!("Typically {usual}  ·  {n} runs"),
        };
        let outlook = match job.elapsed_s.cmp(&seconds) {
            std::cmp::Ordering::Less => match lang {
                Language::Ru => format!("Осталось около {delta}"),
                Language::En => format!("About {delta} left"),
            },
            std::cmp::Ordering::Equal => {
                L10n::pick(lang, "Прогноз истёк", "Estimate reached").into()
            }
            std::cmp::Ordering::Greater => match lang {
                Language::Ru => format!("На {delta} дольше прогноза"),
                Language::En => format!("{delta} over estimate"),
            },
        };
        Self {
            elapsed,
            outlook,
            reference: Some(reference),
            time_fraction: (job.elapsed_s < seconds)
                .then_some(job.elapsed_s as f32 / seconds as f32),
            current,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fleet_core::HistoryJob;

    const START: i64 = 10_000_000;

    fn sample(durations: &[u64]) -> (HostStatus, FleetJob) {
        let job = FleetJob {
            id: "now".into(),
            project: "catalog".into(),
            cmd: "cargo test".into(),
            cwd: "~/fleet-work/catalog".into(),
            branch: "main".into(),
            started_at: Some(START),
            ..Default::default()
        };
        let mut host = HostStatus {
            name: "forge".into(),
            reachable: true,
            ..Default::default()
        };
        for (i, &duration_s) in durations.iter().enumerate() {
            let finished_at = START - (i as i64 + 1) * 10_000;
            host.history.push(HistoryJob {
                id: format!("run-{i}"),
                host: host.name.clone(),
                project: job.project.clone(),
                cmd: job.cmd.clone(),
                cwd: Some(job.cwd.clone()),
                branch: job.branch.clone(),
                started_at: finished_at - duration_s as i64,
                finished_at,
                duration_s,
                ..Default::default()
            });
        }
        (host, job)
    }

    #[test]
    fn compares_working_directories_from_worker_history() {
        let (host, mut job) = sample(&[60; 3]);
        job.cmd = "npm test".into();
        job.cwd = "packages/web".into();
        let mut rows = serde_json::to_value(&host.history).unwrap();
        for row in rows.as_array_mut().unwrap() {
            row["cmd"] = job.cmd.clone().into();
            row["cwd"] = job.cwd.clone().into();
        }
        let estimate = |rows: &serde_json::Value| {
            let mut reading = host.clone();
            reading.history = serde_json::from_value(rows.clone()).unwrap();
            typical_duration(&reading, &job)
        };
        assert_eq!(estimate(&rows), Some((60, 3)));
        rows[0]["cwd"] = "packages/api".into();
        assert_eq!(estimate(&rows), None);
        rows[0].as_object_mut().unwrap().remove("cwd");
        assert_eq!(estimate(&rows), None);
    }

    #[test]
    fn compares_isolated_copies_only_with_a_matching_source_and_directory_key() {
        let (mut host, mut job) = sample(&[60; 3]);
        job.cwd = "/home/a/fleet-work/catalog-123000-abcd/packages/web".into();
        for (i, row) in host.history.iter_mut().enumerate() {
            row.cwd = Some(format!(
                "/home/a/fleet-work/catalog-12300{i}-4567/packages/web"
            ));
        }
        // Never assume a suffix is disposable when a legacy snapshot lacks the key.
        assert_eq!(typical_duration(&host, &job), None);
        job.isolated_cwd_key = Some("web".into());
        for row in &mut host.history {
            row.isolated_cwd_key = job.isolated_cwd_key.clone();
        }
        assert_eq!(typical_duration(&host, &job), Some((60, 3)));
        host.history[0].isolated_cwd_key = None;
        assert_eq!(typical_duration(&host, &job), None);
        host.history[0].isolated_cwd_key = Some("api".into());
        assert_eq!(typical_duration(&host, &job), None);
    }

    #[test]
    fn only_distinct_comparable_past_runs_count() {
        let (mut host, mut job) = sample(&[90, 92, 94]);
        let original = host.history[2].clone();
        let changes: &[fn(&mut HistoryJob)] = &[
            |h| h.host = "studio".into(),
            |h| h.project = "docs".into(),
            |h| h.branch = "release".into(),
            |h| h.worktree = "copy".into(),
            |h| h.cmd.push_str(" --release"),
            |h| h.exclusive = Some(true),
            |h| h.locks.push("db".into()),
            |h| h.id = "run-0".into(),
            |h| h.id = "now".into(),
            |h| h.finished_at = START + 1,
            |h| h.finished_at = START - MAX_AGE_S - 1,
            |h| h.duration_s = 0,
            |h| h.exit_code = 1,
            |h| h.stopped = Some(true),
            |h| h.timed_out = Some(true),
            |h| h.artifact_error = Some(true),
        ];
        for change in changes {
            change(&mut host.history[2]);
            assert_eq!(typical_duration(&host, &job), None, "{:?}", host.history[2]);
            host.history[2] = original.clone();
        }
        assert_eq!(typical_duration(&host, &job), Some((92, 3)));
        for cmd in ["".to_string(), "я".repeat(300)] {
            job.cmd = cmd;
            for h in &mut host.history {
                h.cmd.clone_from(&job.cmd);
            }
            assert_eq!(typical_duration(&host, &job), None);
        }
    }

    #[test]
    fn skips_offline_or_incomplete_readings() {
        let (mut host, mut job) = sample(&[100, 100, 100]);
        host.reachable = false;
        assert_eq!(typical_duration(&host, &job), None);
        host.reachable = true;
        job.started_at = None;
        assert_eq!(typical_duration(&host, &job), None);
        job.started_at = Some(START);
        job.project.clear();
        for past in &mut host.history {
            past.project.clear();
        }
        assert_eq!(typical_duration(&host, &job), None);
    }

    #[test]
    fn suppresses_sparse_unstable_or_frequently_failing_runs() {
        for times in [&[100, 102][..], &[1, 60, 900], &[1, 2, 100, 105, 110]] {
            let (host, job) = sample(times);
            assert_eq!(typical_duration(&host, &job), None);
        }
        let (mut host, job) = sample(&[99, 101, 100, 98, 102]);
        host.history[0].exit_code = 124;
        assert_eq!(typical_duration(&host, &job), Some((100, 4)));
        host.history[1].stopped = Some(true);
        assert_eq!(typical_duration(&host, &job), None);
    }

    #[test]
    fn reports_the_stable_sample_and_handles_a_job_past_its_estimate() {
        let (host, mut job) = sample(&[102, 3_600, 98, 100]);
        job.elapsed_s = 70;
        let ru = JobProgress::new(&host, &job, Language::Ru, true);
        assert_eq!(ru.elapsed, "Прошло 1 мин 10 с");
        assert_eq!(ru.outlook, "Осталось около 30 с");
        assert_eq!(ru.reference.unwrap(), "Обычно 1 мин 40 с  ·  3 запуска");
        assert_eq!(ru.time_fraction, Some(0.7));
        let en = JobProgress::new(&host, &job, Language::En, true);
        assert_eq!(en.elapsed, "1 min 10 s elapsed");
        assert_eq!(en.outlook, "About 30 s left");
        assert_eq!(en.reference.unwrap(), "Typically 1 min 40 s  ·  3 runs");
        job.elapsed_s = 100;
        let at_limit = JobProgress::new(&host, &job, Language::En, true);
        assert_eq!(at_limit.outlook, "Estimate reached");
        assert_eq!(at_limit.time_fraction, None);
        job.elapsed_s = 110;
        let over = JobProgress::new(&host, &job, Language::Ru, true);
        assert_eq!(over.outlook, "На 10 с дольше прогноза");
        assert_eq!(over.time_fraction, None);
        assert_eq!(
            JobProgress::new(&host, &job, Language::En, true).outlook,
            "10 s over estimate"
        );
    }

    #[test]
    fn no_time_bar_for_a_paused_stale_or_incomplete_snapshot() {
        let (mut host, mut job) = sample(&[60; 3]);
        job.elapsed_s = 20;
        let paused = JobProgress::new(&host, &job, Language::Ru, false);
        assert_eq!(paused.elapsed, "Прошло 20 с");
        assert!(!paused.current);
        assert_eq!(paused.time_fraction, None);
        assert_eq!(paused.reference, None);
        host.transport = "deferred".into();
        let stale = JobProgress::new(&host, &job, Language::En, true);
        assert!(!stale.current);
        assert_eq!(stale.time_fraction, None);
        host.transport = "daemon".into();
        job.started_at = None;
        job.elapsed_s = 0;
        let missing = JobProgress::new(&host, &job, Language::En, true);
        assert!(missing.current);
        assert_eq!(missing.elapsed, "Elapsed time unknown");
        assert_eq!(missing.outlook, "Not enough data for an estimate");
        assert_eq!(missing.time_fraction, None);
    }
}
