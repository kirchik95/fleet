use super::*;

fn fixture() -> (tempfile::TempDir, Endpoint, HostConfig) {
    let dir = tempfile::tempdir().unwrap();
    let ep = Endpoint::new(dir.path(), "hosts".as_ref(), "ssh".as_ref());
    let host = HostConfig {
        name: "one".into(),
        ssh: "private@target".into(),
        ..Default::default()
    };
    (dir, ep, host)
}

fn history(id: &str, end: i64, seconds: u64) -> HistoryJob {
    HistoryJob {
        id: id.into(),
        caller: "codex".into(),
        finished_at: end,
        duration_s: seconds,
        project: "test".into(),
        cmd: "never-store-command".into(),
        session: "never-store-session".into(),
        ..Default::default()
    }
}

#[test]
fn old_database_is_read_only_until_first_write_and_gains_known_callers() {
    let (_dir, ep, h) = fixture();
    let now = timestamp() - 5;
    let db = ep.stats_db(true).unwrap().unwrap();
    db.execute_batch(
        include_str!("schema.sql")
            .split("-- Side tables")
            .next()
            .unwrap(),
    )
    .unwrap();
    db.execute(
        "INSERT INTO completed VALUES(?,?,?,'test',12,0)",
        params![key(&h.name, &h.ssh), "abc", now],
    )
    .unwrap();
    let hosts = std::slice::from_ref(&h);
    let r = ep.statistics(hosts, 7).unwrap();
    assert_eq!(r.analytics.agents[0].name, "unknown");
    assert_eq!(r.analytics.sync.avg_ms, None);
    assert!(db.prepare("SELECT * FROM launches").is_err());
    ep.record_result(&h, &history("abc", now, 12), None)
        .unwrap();
    let r = ep.statistics(hosts, 7).unwrap();
    assert_eq!(r.analytics.completed, 1);
    assert_eq!(r.analytics.agents[0].name, "codex");
    assert_eq!(r.workers[0].avg_seconds, Some(12.));
}

#[test]
fn admission_and_receipts_are_scoped_private_and_deduplicated() {
    let (_dir, ep, h) = fixture();
    let hosts = std::slice::from_ref(&h);
    let event = Launch {
        wait: Duration::from_secs(2),
        sync: Some(Duration::from_millis(142)),
        pressure: Some(Pressure::Slots),
        ..Default::default()
    };
    ep.record_launch(None, None, "private-caller", Outcome::NoWorker, &event)
        .unwrap();
    ep.record_launch(
        Some(&h),
        Some("abc"),
        "codex",
        Outcome::Accepted,
        &Launch::default(),
    )
    .unwrap();
    let mut job = history("abc", timestamp() - 1, 35);
    job.setup_s = Some(5);
    job.exit_code = 124;
    job.timeout_s = Some(35);
    for _ in 0..2 {
        ep.record_result(&h, &job, Some((Duration::from_millis(70), 123)))
            .unwrap();
    }
    let a = ep.statistics(hosts, 1).unwrap().analytics;
    assert_eq!((a.attempts, a.accepted, a.waited), (2, 1, 1));
    assert_eq!((a.wait.avg_ms, a.wait.p95_ms), (Some(1000.), Some(2000)));
    assert_eq!((a.pull.count, a.downloaded_bytes), (1, 123));
    assert_eq!((a.completed, a.failed, a.timeouts), (1, 1, 1));
    assert_eq!(a.setup.p95_ms, Some(5000));
    let subset = ep.worker_statistics(hosts, 1).unwrap().analytics;
    assert_eq!(subset.attempts, 1);
    assert!(subset.pressures.is_empty());
    let job = ep.job_timing(&h, "abc", 1).unwrap().unwrap();
    assert_eq!(
        (job.setup_s, job.duration_s, job.pull_ms),
        (Some(5), Some(35), Some(70))
    );
    let raw = fs::read(ep.socket.with_extension("sqlite3")).unwrap();
    for token in [
        "private-caller",
        "private@target",
        "never-store-command",
        "never-store-session",
    ] {
        assert!(!String::from_utf8_lossy(&raw).contains(token));
    }
    let other = HostConfig {
        ssh: "new".into(),
        ..h.clone()
    };
    assert!(ep.job_timing(&other, "abc", 1).unwrap().is_none());
    let now = timestamp() + 31 * DAY;
    ep.write_statistics(now, |_| Ok(())).unwrap();
    let a = ep.statistics(hosts, 30).unwrap().analytics;
    assert_eq!((a.completed, a.attempts, a.pull.count), (0, 0, 0));
}

#[test]
fn intervals_do_not_double_count_concurrent_or_touching_jobs() {
    let (_dir, ep, h) = fixture();
    let end = timestamp() - 5;
    for job in [
        history("a", end - 10, 15),
        history("b", end - 5, 10),
        history("c", end, 5),
        history("d", end, 0),
    ] {
        ep.record_result(&h, &job, None).unwrap();
    }
    let a = ep.statistics(&[h], 7).unwrap().analytics;
    assert_eq!(
        (
            a.completed,
            a.compute_seconds,
            a.busy_seconds,
            a.peak_parallel
        ),
        (4, 30, 25, 2)
    );
}

#[test]
fn capacity_requires_two_different_workers_in_the_same_minute() {
    let (_dir, ep, h) = fixture();
    let h2 = HostConfig {
        name: "two".into(),
        ssh: "other".into(),
        ..Default::default()
    };
    let mut state = HostStatus {
        name: h.name.clone(),
        ssh: h.ssh.clone(),
        max_jobs: 1,
        ..Default::default()
    };
    let idle = Sample::from_host(&state, 0);
    state.jobs.push(Default::default());
    let full = Sample::from_host(&state, 0);
    let other = HostStatus {
        name: h2.name.clone(),
        ssh: h2.ssh.clone(),
        ..Default::default()
    };
    let now = timestamp() - 5;
    ep.record_at(vec![idle, full, Sample::from_host(&other, 0)], now)
        .unwrap();
    let one = ep.report_at(std::slice::from_ref(&h), 1, now).unwrap();
    assert_eq!(one.analytics.idle_and_full_minutes, 0);
    assert_eq!(one.workers[0].full_minutes, 1);
    assert_eq!(one.workers[0].peak_jobs, 1);
    let both = ep.report_at(&[h, h2], 1, now).unwrap();
    assert_eq!(both.analytics.idle_and_full_minutes, 1);
}

#[test]
fn cli_and_monitor_can_report_the_same_job_concurrently() {
    use std::sync::Barrier;
    let (_dir, ep, h) = fixture();
    let barrier = Barrier::new(8);
    let now = timestamp() - 5;
    std::thread::scope(|scope| {
        for n in 0..8 {
            let (ep, h, barrier) = (&ep, &h, &barrier);
            scope.spawn(move || {
                let job = history(&format!("job-{n}"), now, 5);
                let mut status = HostStatus {
                    name: h.name.clone(),
                    ssh: h.ssh.clone(),
                    ..Default::default()
                };
                status.history.push(job.clone());
                barrier.wait();
                ep.record_launch(
                    Some(h),
                    Some(&job.id),
                    "codex",
                    Outcome::Accepted,
                    &Launch::default(),
                )
                .unwrap();
                ep.record_result(h, &job, None).unwrap();
                ep.record_statistics(vec![Sample::from_host(&status, 0)])
                    .unwrap();
            });
        }
    });
    let r = ep.statistics(&[h], 1).unwrap();
    assert_eq!(
        (
            r.analytics.completed,
            r.analytics.attempts,
            r.analytics.peak_parallel
        ),
        (8, 8, 8)
    );
    assert_eq!(r.projects[0].jobs, 8);
    assert_eq!(r.workers[0].samples, 8);
}

#[test]
fn phase_percentiles_include_zero_and_ignore_absent_observations() {
    let (_dir, ep, h) = fixture();
    for n in 0..20 {
        let launch = Launch {
            wait: Duration::from_millis(n),
            ..Default::default()
        };
        ep.record_launch(Some(&h), None, "codex", Outcome::Rejected, &launch)
            .unwrap();
    }
    let a = ep.statistics(&[h], 1).unwrap().analytics;
    assert_eq!(
        (a.wait.avg_ms, a.wait.p95_ms, a.waited),
        (Some(9.5), Some(18), 19)
    );
    assert_eq!(
        (a.sync.avg_ms, a.sync.p95_ms, a.sync.count),
        (None, None, 0)
    );
}
