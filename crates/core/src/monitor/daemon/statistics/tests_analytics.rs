use super::*;
use crate::HostState;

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
        exclusive: Some(false),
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
    assert!(r.analytics.worker_submissions.is_empty());
    assert!(db.prepare("SELECT * FROM launches").is_err());
    ep.record_result(&h, &history("abc", now, 12), None)
        .unwrap();
    let r = ep.statistics(hosts, 7).unwrap();
    assert_eq!(r.analytics.completed, 1);
    assert_eq!(r.analytics.agents[0].name, "codex");
    assert_eq!(r.workers[0].avg_seconds, Some(12.));
}

#[test]
fn submission_breakdown_coexists_with_legacy_launch_writers() {
    let (_dir, ep, h) = fixture();
    let db = ep.stats_db(true).unwrap().unwrap();
    db.execute_batch(include_str!("schema.sql")).unwrap();
    db.execute_batch("DROP TABLE submit_details").unwrap();
    let legacy = |host: &HostConfig, id: &str| {
        db.execute(
            "INSERT INTO launches VALUES(?, ?, ?, 'user', 'accepted', NULL, 5, 0, NULL, 42)",
            params![key(&host.name, &host.ssh), timestamp(), id],
        )
        .unwrap();
        let job = ep.job_timing(host, id, 1).unwrap().unwrap();
        assert_eq!(job.submit_ms, Some(42));
        assert!(
            serde_json::to_value(job)
                .unwrap()
                .get("submit_details")
                .is_none()
        );
    };
    legacy(&h, "old");
    assert!(db.prepare("SELECT * FROM submit_details").is_err());

    let mut launch = Launch {
        sync: Some(Duration::from_millis(21)),
        submit: Some(Duration::from_millis(90)),
        ..Default::default()
    };
    launch.submission.after_sync = Some(Duration::from_millis(8));
    launch
        .submission
        .record(SubmitMode::Agent, 123, Duration::from_millis(20));
    launch
        .submission
        .record(SubmitMode::Script, 750, Duration::from_millis(60));
    ep.record_launch(Some(&h), Some("new"), "user", Outcome::Accepted, &launch)
        .unwrap();
    let other = HostConfig {
        ssh: "replacement".into(),
        ..h.clone()
    };
    legacy(&other, "new");
    let job = ep.job_timing(&h, "new", 1).unwrap().unwrap();
    assert_eq!(job.submit_ms, Some(90));
    assert_eq!(
        serde_json::to_value(job.submit_details).unwrap(),
        serde_json::json!({
            "mode": "mixed", "prepare_ms": 10, "ssh_ms": 80, "request_bytes": 873, "after_sync_ms": 8
        })
    );
    // Two accepted launches with the same worker and ID cannot be attributed safely.
    ep.record_launch(Some(&h), Some("new"), "user", Outcome::Accepted, &launch)
        .unwrap();
    assert!(
        ep.job_timing(&h, "new", 1)
            .unwrap()
            .unwrap()
            .submit_details
            .is_none()
    );
    ep.record_at(vec![], timestamp() + 31 * DAY).unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM submit_details", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn submission_prunes_expired_rows_when_a_legacy_daemon_claimed_the_hour() {
    let (_dir, ep, h) = fixture();
    let db = ep.stats_db(true).unwrap().unwrap();
    db.execute_batch(include_str!("schema.sql")).unwrap();
    let now = timestamp();
    // Cover a possible hour boundary between the simulated daemon and CLI writes.
    db.execute(
        "INSERT INTO retention VALUES (?1), (?1+3600)",
        [now / 3600 * 3600],
    )
    .unwrap();
    db.execute(
        "INSERT INTO submit_details VALUES (?, 'expired', ?, 'script', 8, 320, NULL)",
        params![key(&h.name, &h.ssh), now - 31 * DAY],
    )
    .unwrap();
    let mut launch = Launch {
        submit: Some(Duration::from_millis(10)),
        ..Default::default()
    };
    launch
        .submission
        .record(SubmitMode::Agent, 90, Duration::from_millis(8));
    ep.record_launch(Some(&h), Some("fresh"), "user", Outcome::Accepted, &launch)
        .unwrap();
    let remaining: String = db
        .query_row("SELECT group_concat(id) FROM submit_details", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(remaining, "fresh");
}

#[test]
fn mixed_version_database_keeps_old_pressure_and_missing_reservations_distinct() {
    let (_dir, ep, h) = fixture();
    let db = ep.stats_db(true).unwrap().unwrap();
    db.execute_batch(include_str!("schema.sql")).unwrap();
    db.execute_batch("DROP TABLE job_reservations").unwrap();
    let now = timestamp() - 10;
    let worker = key(&h.name, &h.ssh);
    db.execute(
        "INSERT INTO completed VALUES(?, 'old', ?, 'test', 15, 0)",
        params![worker, now],
    )
    .unwrap();
    db.execute(
        "INSERT INTO launches VALUES(?, ?, 'old', 'codex', 'accepted', 'slots', 40, 35, NULL, NULL)",
        params![worker, now],
    ).unwrap();
    let hosts = std::slice::from_ref(&h);
    let report = ep.statistics(hosts, 1).unwrap().analytics;
    assert_eq!((report.completed, report.reservation_samples), (1, 0));
    assert!(report.reservations.is_empty());
    let old = ep.job_timing(&h, "old", 1).unwrap().unwrap();
    assert!(old.result.is_none() && old.successful());
    assert_eq!(
        (old.reservation, old.pressure.as_deref()),
        (None, Some("slots"))
    );
    assert!(db.prepare("SELECT * FROM job_reservations").is_err());
    // A legacy wait response must not turn a missing flag into an explicit false.
    let legacy: HistoryJob = serde_json::from_value(serde_json::json!({
        "id": "old", "finished_at": now, "duration_s": 15
    }))
    .unwrap();
    ep.record_result(&h, &legacy, None).unwrap();
    assert!(
        ep.job_timing(&h, "old", 1)
            .unwrap()
            .unwrap()
            .reservation
            .is_none()
    );
    for (id, pressure, ms) in [
        ("full", Some(Pressure::Slots), 8),
        ("host", Some(Pressure::Exclusive), 12),
        ("name", Some(Pressure::Resource), 3),
        ("again", Some(Pressure::Resource), 5),
        ("missing", None, 2),
    ] {
        let launch = Launch {
            pressure,
            wait: Duration::from_millis(ms),
            ..Default::default()
        };
        ep.record_launch(Some(&h), Some(id), "codex", Outcome::Accepted, &launch)
            .unwrap();
    }
    let a = ep.statistics(hosts, 1).unwrap().analytics;
    assert_eq!(a.pressures["slots"], 1);
    assert_eq!(a.pressures["resource"], 2);
    assert_eq!(a.pressure_wait_ms["slots"], 35);
    assert_eq!(a.pressure_wait_ms["slots_full"], 8);
    assert_eq!(a.pressure_wait_ms["exclusive"], 12);
    assert_eq!(a.pressure_wait_ms["resource"], 8);
    assert_eq!(a.pressure_wait_ms["other"], 2);
    assert_eq!(a.pressure_wait_ms.values().sum::<u64>(), 65);
    assert_eq!(a.reservation_samples, 0);
    let resource = ep.job_timing(&h, "name", 1).unwrap().unwrap();
    assert_eq!(resource.pressure.as_deref(), Some("resource"));
    let mut observed = history("old", now, 15);
    observed.exclusive = Some(true);
    ep.record_result(&h, &observed, None).unwrap();
    ep.record_result(&h, &legacy, None).unwrap();
    let a = ep.statistics(hosts, 1).unwrap().analytics;
    assert_eq!((a.completed, a.reservation_samples), (1, 1));
    assert_eq!(a.reservations[0].caller, "codex");
}

#[test]
fn reservations_count_jobs_once_by_caller_without_storing_lock_names() {
    let (_dir, ep, h) = fixture();
    let now = timestamp() - 5;
    let mut job = history("a", now, 12);
    job.locks = vec!["never-store-name".into(), "never-store-port".into()];
    ep.record_result(&h, &job, None).unwrap();
    let mut exclusive = history("b", now, 15);
    exclusive.exclusive = Some(true);
    let mut other = history("c", now, 8);
    other.caller = "claude".into();
    other.exclusive = Some(true);
    let mut state = HostStatus {
        name: h.name.clone(),
        ssh: h.ssh.clone(),
        history: vec![job, exclusive, other, history("plain", now, 4)],
        ..Default::default()
    };
    let mut second = history("d", now, 3);
    second.exclusive = Some(true);
    state.history.push(second);
    ep.record_statistics(vec![Sample::from_host(&state, 0)])
        .unwrap();
    let report = ep
        .statistics(std::slice::from_ref(&h), 1)
        .unwrap()
        .analytics;
    assert_eq!((report.completed, report.reservation_samples), (5, 5));
    let groups: Vec<_> = report
        .reservations
        .iter()
        .map(|g| (g.caller.as_str(), g.kind.as_str(), g.jobs, g.seconds))
        .collect();
    assert_eq!(
        groups,
        [
            ("codex", "exclusive", 2, 18),
            ("codex", "resource", 1, 12),
            ("claude", "exclusive", 1, 8),
        ]
    );
    for (id, expected) in [("a", "resource"), ("b", "exclusive"), ("plain", "none")] {
        let timing = ep.job_timing(&h, id, 1).unwrap().unwrap();
        assert_eq!(timing.reservation.as_deref(), Some(expected));
    }
    let raw = fs::read(ep.socket.with_extension("sqlite3")).unwrap();
    assert!(!String::from_utf8_lossy(&raw).contains("never-store-"));
    ep.write_statistics(now + 31 * DAY, |_| Ok(())).unwrap();
    let db = ep.stats_db(false).unwrap().unwrap();
    let rows: usize = db
        .query_row("SELECT count(*) FROM job_reservations", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 0);
}

#[test]
fn a_fast_worker_is_counted_once_at_first_receipt_across_adjacent_periods() {
    let (_dir, ep, h) = fixture();
    let hosts = std::slice::from_ref(&h);
    let at = 100 * DAY;
    let host = HostStatus {
        name: h.name.clone(),
        ssh: h.ssh.clone(),
        history: vec![history("early", at + 2, 8)],
        ..Default::default()
    };
    let report = |end| ep.report_at(hosts, 1, end).unwrap().analytics;
    for seen in [at, at + 1, at + 30] {
        ep.record_at(vec![Sample::from_host(&host, 0)], seen)
            .unwrap();
        assert_eq!(report(at - 1).completed, 0);
        let immediate = report(at);
        assert_eq!((immediate.completed, immediate.busy_seconds), (1, 8));
        assert_eq!(report(at + 30).completed, 1);
        let (before, after) = ep.compare_at(hosts, 1, at + DAY, false).unwrap();
        assert_eq!(
            (before.analytics.completed, after.analytics.completed),
            (1, 0)
        );
    }
    let db = ep.stats_db(false).unwrap().unwrap();
    let pair: (i64, i64) = db.query_row(
        "SELECT finished,received FROM completed JOIN result_receipts USING(worker,finished,id)",
        [], |r| Ok((r.get(0)?, r.get(1)?)),
    ).unwrap();
    assert_eq!(pair, (at + 2, at));
    ep.record_at(vec![], at + 31 * DAY).unwrap();
    let count: usize = db
        .query_row("SELECT count(*) FROM result_receipts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn receipts_expire_once_per_hour_even_when_a_legacy_daemon_claimed_retention() {
    let (_dir, ep, h) = fixture();
    let seen = 100 * DAY;
    let mut host = HostStatus {
        name: h.name,
        ssh: h.ssh,
        history: vec![
            history("expired", seen + 1, 8),
            history("boundary", seen + 2, 8),
            history("recent", seen + 3, 8),
        ],
        ..Default::default()
    };
    ep.record_at(vec![Sample::from_host(&host, 0)], seen)
        .unwrap();
    let db = ep.stats_db(true).unwrap().unwrap();
    let now = seen + RETENTION_SECONDS + 2;
    // The old daemon expires completed jobs but knows nothing about receipts.
    db.execute("DELETE FROM retention", []).unwrap();
    db.execute("INSERT INTO retention VALUES(?)", [now / 3600 * 3600])
        .unwrap();
    db.execute(
        "DELETE FROM completed WHERE finished<?",
        [now - RETENTION_SECONDS],
    )
    .unwrap();
    let receipts = || {
        db.query_row(
            "SELECT count(*),min(finished) FROM result_receipts",
            [],
            |row| Ok((row.get::<_, usize>(0)?, row.get::<_, Option<i64>>(1)?)),
        )
        .unwrap()
    };
    assert_eq!(receipts(), (3, Some(seen + 1)));

    // No new clock skew. Keep the exact cutoff even though its receipt is older.
    host.history = vec![history("ordinary", now, 8)];
    ep.record_at(vec![Sample::from_host(&host, 0)], now)
        .unwrap();
    assert_eq!(receipts(), (2, Some(seen + 2)));
    ep.record_at(vec![], now + 1).unwrap();
    assert_eq!(receipts(), (2, Some(seen + 2)));
    ep.record_at(vec![], now + 3600).unwrap();
    assert_eq!(receipts(), (0, None));
}

#[test]
fn only_confirmed_small_clock_offsets_can_move_a_result_into_a_report() {
    let (_dir, ep, h) = fixture();
    let hosts = std::slice::from_ref(&h);
    let at = 100 * DAY;
    let worker = key(&h.name, &h.ssh);
    let count = |end| ep.report_at(hosts, 1, end).unwrap().analytics.completed;
    ep.write_statistics(at, |db| {
        for (id, end) in [
            ("within", at + 5),
            ("later", at + 6),
            ("invalid", i64::MAX),
            ("missing", 0),
        ] {
            ResultRow::from(&history(id, end, 2)).store(db, &worker, at)?;
        }
        // A second observation falls within the skew allowance. The first
        // one did not, so the date must remain the worker timestamp.
        ResultRow::from(&history("later", at + 6, 2)).store(db, &worker, at + 2)?;
        // A legacy writer has no observation time to support an early result.
        db.execute(
            "INSERT INTO completed VALUES(?, 'legacy', ?, 'test', 2, 0)",
            params![worker, at + 2],
        )?;
        Ok(())
    })
    .unwrap();
    assert_eq!([count(at), count(at + 2), count(at + 6)], [1, 2, 3]);
    let db = ep.stats_db(true).unwrap().unwrap();
    let stored: usize = db
        .query_row("SELECT count(*) FROM completed", [], |r| r.get(0))
        .unwrap();
    assert_eq!(stored, 3);
    db.execute_batch("DROP TABLE result_receipts").unwrap();
    assert_eq!([count(at), count(at + 2), count(at + 6)], [0, 1, 3]);
    assert!(db.prepare("SELECT * FROM result_receipts").is_err());
}

#[test]
fn comparison_and_forecast_do_not_require_synchronized_launch_and_worker_clocks() {
    for skew in [-2, 2] {
        let (_dir, ep, h) = fixture();
        let mut launch = Launch {
            sync: Some(Duration::from_millis(100)),
            submit: Some(Duration::from_millis(200)),
            ..Default::default()
        };
        let key = [7; 32];
        let predict = || ep.forecast(&h, &key, &[], true).unwrap().unwrap();
        launch.submission.set_forecast(key, None);
        for (id, ago) in [("a", 60), ("b", 40), ("c", 20)] {
            ep.record_launch(Some(&h), Some(id), "codex", Outcome::Accepted, &launch)
                .unwrap();
            ep.record_result(&h, &history(id, timestamp() - ago, 4), None)
                .unwrap();
        }
        let original = predict();
        launch.submission.set_forecast(key, Some(original.clone()));
        ep.record_launch(
            Some(&h),
            Some("current"),
            "codex",
            Outcome::Accepted,
            &launch,
        )
        .unwrap();
        let job = history("current", timestamp() + skew, 4);
        for download in [
            None,
            None,
            Some((Duration::from_millis(10), 8)),
            Some((Duration::from_millis(50), 90)),
        ] {
            ep.record_result(&h, &job, download).unwrap();
            let timing = ep.job_timing(&h, "current", 1).unwrap().unwrap();
            assert_eq!(timing.result.as_deref(), Some("success"));
            assert_eq!(
                timing.observed_total_ms,
                Some(if download.is_some() { 4310 } else { 4300 })
            );
            let comparison = timing.forecast_result.unwrap();
            assert_eq!(comparison.estimate, original);
            assert_eq!(comparison.actual_ms, 4300);
            assert_eq!(predict().samples, 4);
        }
        let a = ep.statistics(&[h], 1).unwrap().analytics;
        assert_eq!(
            (a.completed, a.offload.unwrap().jobs, a.downloaded_bytes),
            (4, 4, 8)
        );
    }
}

#[test]
fn comparison_periods_count_shared_boundary_exactly_once() {
    let (_dir, ep, h) = fixture();
    let hosts = std::slice::from_ref(&h);
    assert!(ep.compare_statistics(hosts, 30, true).is_err());
    let (a, b) = ep.compare_statistics(hosts, 7, true).unwrap();
    assert_eq!((a.days, b.days), (7, 7));
    assert!(!ep.socket.with_extension("sqlite3").exists());
    let now = 100 * DAY;
    let boundary = now - DAY;
    for (id, at) in [
        ("outside", now - 2 * DAY),
        ("boundary", boundary),
        ("next", boundary + 60),
        ("latest", now),
    ] {
        let mut job = history(id, at, 5);
        job.exclusive = Some(true);
        let status = HostStatus {
            name: h.name.clone(),
            ssh: h.ssh.clone(),
            history: vec![job],
            ..Default::default()
        };
        ep.record_at(vec![Sample::from_host(&status, 10)], at)
            .unwrap();
        ep.write_statistics(at, |db| {
            db.execute(
                "INSERT INTO launches VALUES(?, ?, ?, 'codex', 'accepted', 'exclusive', 3, 2, NULL, NULL)",
                params![key(&h.name, &h.ssh), at, id],
            )?;
            db.execute(
                "INSERT INTO downloads VALUES(?, ?, ?, 1, 10)",
                params![key(&h.name, &h.ssh), id, at],
            )?;
            Ok(())
        }).unwrap();
    }
    let (before, after) = ep.compare_at(hosts, 1, now, false).unwrap();
    for (r, n) in [(before, 1), (after, 2)] {
        let w = &r.workers[0];
        assert_eq!((w.samples, w.jobs, w.capacity_minutes), (n, n, n));
        assert_eq!(r.analytics.reservations[0].jobs, n);
        assert_eq!(r.analytics.attempts, n);
        assert_eq!(r.analytics.pressure_wait_ms["exclusive"], 2 * n);
        assert_eq!(r.analytics.downloaded_bytes, 10 * n);
    }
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
fn capacity_distinguishes_whole_worker_reservations_from_named_locks() {
    let mut host = HostStatus {
        max_jobs: 5,
        state: HostState::Exclusive,
        ..Default::default()
    };
    let pending = Sample::from_host(&host, 0);
    assert!(pending.full && !pending.idle);
    host.state = HostState::Idle;
    host.exclusive_lock = Some(serde_json::json!({"pending":true}));
    let pending = Sample::from_host(&host, 0);
    assert!(pending.full && !pending.idle);
    host.exclusive_lock = None;
    host.jobs.push(crate::FleetJob {
        exclusive: true,
        ..Default::default()
    });
    assert!(Sample::from_host(&host, 0).full);
    host.jobs[0].exclusive = false;
    host.jobs[0].locks.push("shared".into());
    let partial = Sample::from_host(&host, 0);
    assert!(!partial.idle && !partial.full);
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

#[test]
fn worker_submissions_count_only_accepted_measurements_in_the_period() {
    let (_dir, ep, one) = fixture();
    let two = HostConfig {
        name: "two".into(),
        ..one.clone()
    };
    let third = HostConfig {
        name: "three".into(),
        ..one.clone()
    };
    let now = 100 * DAY;
    ep.write_statistics(now, |db| {
        let insert = |host: &HostConfig, at: i64, outcome: &str, ms: Option<u64>| {
            db.execute(
                "INSERT INTO launches VALUES(?, ?, NULL, 'user', ?, NULL, 5, 0, NULL, ?)",
                params![key(&host.name, &host.ssh), at, outcome, ms],
            )
        };
        for ms in (0..20).rev() {
            insert(&one, now, "accepted", Some(ms))?;
        }
        insert(&one, now, "accepted", None)?;
        insert(&one, now, "rejected", Some(9000))?;
        insert(&one, now, "unconfirmed", Some(20_000))?;
        insert(&one, now, "unconfirmed", None)?;
        insert(&one, now - DAY, "unconfirmed", Some(20_000))?;
        insert(&one, now - DAY, "accepted", Some(6000))?;
        insert(&one, now + 1, "accepted", Some(5000))?;
        for _ in 0..19 {
            insert(&two, now - DAY + 1, "accepted", Some(0))?;
        }
        insert(&third, now, "accepted", None)?;
        Ok(())
    })
    .unwrap();

    // Earlier clients do not identify the submission method.
    ep.stats_db(true)
        .unwrap()
        .unwrap()
        .execute_batch("DROP TABLE submit_details")
        .unwrap();
    let report = ep.report_at(&[one, two, third], 1, now).unwrap();
    // Submissions are available before a usage sample or completion is recorded.
    assert!(report.workers.is_empty());
    let rows = &report.analytics.worker_submissions;
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].name, "one");
    assert_eq!((rows[0].missing, rows[0].excluded), (1, 0));
    assert_eq!((rows[0].unconfirmed, rows[1].unconfirmed), (2, 0));
    assert_eq!(rows[0].agent.count, 0);
    assert_eq!((rows[0].unknown.count, rows[0].accepted), (20, 21));
    assert_eq!(
        (rows[0].unknown.median_ms, rows[0].unknown.p95_ms),
        (Some(9.5), Some(18))
    );
    assert_eq!((rows[1].unknown.count, rows[1].accepted), (19, 19));
    assert_eq!(
        (rows[1].unknown.median_ms, rows[1].unknown.p95_ms),
        (Some(0.), None)
    );
    assert_eq!((rows[2].unknown.count, rows[2].accepted), (0, 1));
    assert_eq!(
        (rows[2].unknown.median_ms, rows[2].unknown.p95_ms),
        (None, None)
    );
    // The fleet-wide phase still includes measured rejected and unconfirmed submissions.
    assert_eq!(report.analytics.submit.count, 41);
    assert!(
        serde_json::to_value(report).unwrap()["analytics"]
            .get("worker_submissions")
            .is_none()
    );
}

#[test]
fn worker_submissions_separate_methods_and_exclude_retries_and_ambiguous_ids() {
    let (_dir, ep, h) = fixture();
    let other = HostConfig {
        name: "two".into(),
        ..h.clone()
    };
    let record = |host: &HostConfig, id: &str, ms, mode, pressure| {
        let mut launch = Launch {
            submit: Some(Duration::from_millis(ms)),
            pressure,
            ..Default::default()
        };
        launch
            .submission
            .record(mode, 200, Duration::from_millis(10));
        ep.record_launch(Some(host), Some(id), "user", Outcome::Accepted, &launch)
            .unwrap();
    };
    for ms in 60..65 {
        record(&h, &format!("agent-{ms}"), ms, SubmitMode::Agent, None);
    }
    for ms in 1_000..1_004 {
        record(&h, &format!("script-{ms}"), ms, SubmitMode::Script, None);
    }
    // A previous worker refused after 5 s. The accepting worker took only 60 ms.
    record(&h, "retry", 5060, SubmitMode::Agent, Some(Pressure::Slots));
    record(&h, "mixed", 10_000, SubmitMode::Mixed, None);
    record(&h, "twice", 1, SubmitMode::Script, None);
    record(&h, "twice", 2, SubmitMode::Agent, None);
    record(&other, "twice", 3, SubmitMode::Agent, None);
    let r = ep.statistics(&[h, other], 7).unwrap();
    let rows = &r.analytics.worker_submissions;
    assert_eq!(r.analytics.accepted, 14);
    assert_eq!(r.analytics.submit.count, 14);
    assert_eq!(
        (rows[0].accepted, rows[0].excluded, rows[0].missing),
        (13, 4, 0)
    );
    assert_eq!(
        (rows[0].agent.count, rows[0].agent.median_ms),
        (5, Some(62.))
    );
    assert_eq!((rows[0].script.count, rows[0].script.median_ms), (4, None));
    assert_eq!(rows[0].unknown.count, 0);
    assert_eq!((rows[1].agent.count, rows[1].excluded), (1, 0));
}

#[test]
fn host_choice_counts_accepted_launches_and_leaves_old_rows_unknown() {
    let (_dir, ep, h) = fixture();
    let other = HostConfig {
        name: "two".into(),
        ssh: "private@other".into(),
        ..Default::default()
    };
    let launch = |choice| Launch {
        choice,
        ..Default::default()
    };
    let record = |host: &HostConfig, outcome, choice| {
        ep.record_launch(Some(host), None, "codex", outcome, &launch(choice))
            .unwrap();
    };
    record(&h, Outcome::Accepted, Some(Choice::Named));
    record(&h, Outcome::Accepted, Some(Choice::Named));
    record(&h, Outcome::Accepted, Some(Choice::Auto));
    record(&h, Outcome::Rejected, Some(Choice::Named));
    record(&h, Outcome::Accepted, None);
    record(&other, Outcome::Accepted, Some(Choice::Auto));
    let hosts = [h.clone(), other];
    let a = ep.statistics(&hosts, 1).unwrap().analytics;
    assert_eq!(a.accepted, 5);
    assert_eq!(
        a.host_choices,
        [
            HostChoice {
                name: "one".into(),
                auto: 1,
                named: 2,
            },
            HostChoice {
                name: "two".into(),
                auto: 1,
                named: 0,
            },
        ]
    );
    // A reader must accept a database that only an older client wrote.
    let db = ep.stats_db(true).unwrap().unwrap();
    db.execute_batch("DROP TABLE launch_choices").unwrap();
    drop(db);
    let old = ep.statistics(&hosts[..1], 1).unwrap().analytics;
    assert_eq!((old.accepted, old.host_choices.len()), (4, 0));
}

#[test]
fn joins_count_each_request_but_never_add_a_launch_or_a_job() {
    let (_dir, ep, h) = fixture();
    let hosts = std::slice::from_ref(&h);
    let other = HostConfig {
        ssh: "other".into(),
        ..h.clone()
    };
    ep.record_launch(
        Some(&h),
        Some("abc"),
        "codex",
        Outcome::Accepted,
        &Launch::default(),
    )
    .unwrap();
    let db = ep.stats_db(true).unwrap().unwrap();
    db.execute_batch("DROP TABLE joined_requests").unwrap();
    assert_eq!(
        ep.statistics(hosts, 1).unwrap().analytics.joined_requests,
        0
    );
    assert!(db.prepare("SELECT * FROM joined_requests").is_err());

    for _ in 0..2 {
        ep.record_join(&h, "abc").unwrap();
    }
    ep.record_join(&other, "abc").unwrap();
    ep.record_join(&h, "another").unwrap();
    let a = ep.statistics(hosts, 1).unwrap().analytics;
    assert_eq!(
        (a.joined_requests, a.attempts, a.accepted, a.completed),
        (3, 1, 1, 0)
    );
    assert_eq!(a.wait.count, 1);
    let job = ep.job_timing(&h, "abc", 1).unwrap().unwrap();
    assert_eq!(job.joined_requests, 2);
    let only_join = ep.job_timing(&h, "another", 1).unwrap().unwrap();
    assert_eq!((only_join.joined_requests, only_join.wait_ms), (1, None));
    assert_eq!(only_join.observed_total_ms, None);
    ep.write_statistics(timestamp() + 31 * DAY, |_| Ok(()))
        .unwrap();
    assert_eq!(
        ep.statistics(hosts, 1).unwrap().analytics.joined_requests,
        0
    );
}

#[test]
fn a_confirmed_stop_with_exit_zero_is_not_a_successful_timing_sample() {
    let (_dir, ep, h) = fixture();
    let launch = Launch {
        sync: Some(Duration::from_millis(100)),
        submit: Some(Duration::from_millis(50)),
        ..Default::default()
    };
    let mut job = history("stopped", timestamp() - 2, 5);
    ep.record_launch(Some(&h), Some(&job.id), "codex", Outcome::Accepted, &launch)
        .unwrap();
    let timing = || ep.job_timing(&h, "stopped", 1).unwrap().unwrap();
    ep.record_result(&h, &job, None).unwrap();
    assert_eq!(timing().result.as_deref(), Some("success"));
    assert!(timing().successful());
    assert_eq!(timing().observed_total_ms, Some(5150));

    // The daemon or a second client can observe the stop after a legacy writer.
    for stopped in [Some(true), None] {
        job.stopped = stopped;
        ep.record_result(&h, &job, None).unwrap();
        let observed = timing();
        assert_eq!(observed.exit_code, Some(0));
        assert!(!observed.successful());
        assert_eq!(observed.observed_total_ms, None);
        assert!(observed.compare_local(60).is_none());
        let a = ep
            .statistics(std::slice::from_ref(&h), 1)
            .unwrap()
            .analytics;
        assert_eq!((a.completed, a.failed), (1, 0));
        assert!(a.offload.is_none());
    }
}

#[test]
fn offload_uses_only_unambiguous_successes_with_matching_worker_launch_and_sync() {
    let (_dir, ep, h) = fixture();
    let other = HostConfig {
        name: "other".into(),
        ..h.clone()
    };
    let end = timestamp() - 2;
    let launch = |host: &HostConfig, id: &str, wait, sync: Option<u64>| {
        let event = Launch {
            select: Duration::from_millis(25),
            wait: Duration::from_millis(wait),
            sync: sync.map(Duration::from_millis),
            submit: Some(Duration::from_millis(100)),
            ..Default::default()
        };
        ep.record_launch(Some(host), Some(id), "codex", Outcome::Accepted, &event)
            .unwrap();
    };
    launch(&h, "a", 0, Some(250));
    launch(&other, "a", 2000, Some(750));
    launch(&h, "b", 1000, Some(500));
    let mut job = history("a", end, 30);
    job.setup_s = Some(6);
    for _ in 0..2 {
        ep.record_result(&h, &job, Some((Duration::from_millis(50), 42)))
            .unwrap();
        ep.record_join(&h, "a").unwrap();
    }
    ep.record_result(&other, &history("a", end, 10), None)
        .unwrap();
    ep.record_result(&h, &history("b", end, 20), None).unwrap();
    let a = ep
        .statistics(&[h.clone(), other.clone()], 1)
        .unwrap()
        .analytics;
    assert_eq!(
        (a.busy_seconds, a.compute_seconds, a.joined_requests),
        (30, 60, 2)
    );
    let s = a.offload.unwrap();
    assert_eq!(
        (s.jobs, s.avg_wait_ms, s.avg_sync_ms, s.avg_remote_ms),
        (3, 1000., 500., 20000.)
    );
    let total = |id| ep.job_timing(&h, id, 1).unwrap().unwrap().observed_total_ms;
    assert_eq!(total("a"), Some(30425));
    assert_eq!(total("b"), Some(21625));
    let a = ep.job_timing(&h, "a", 1).unwrap().unwrap();
    assert_eq!(
        a.compare_local(31),
        Some(LocalComparison {
            execution_delta_s: 1,
            estimated_savings_ms: Some(575),
            overhead_ms: Some(425),
        })
    );
    assert_eq!(
        a.compare_local(30).unwrap().estimated_savings_ms,
        Some(-425)
    );
    assert_eq!(
        a.compare_local(u64::MAX).unwrap().estimated_savings_ms,
        None
    );
    assert!(a.compare_local(0).is_none());

    launch(&h, "b", 0, Some(500)); // Ambiguous launch.
    ep.record_result(&h, &history("a", end - 10, 5), None)
        .unwrap(); // Reused ID.
    launch(&h, "failed", 8888, Some(500));
    let mut failed = history("failed", end, 30);
    failed.exit_code = 4;
    ep.record_result(&h, &failed, None).unwrap();
    launch(&h, "unmeasured", 0, None);
    ep.record_result(&h, &history("unmeasured", end, 10), None)
        .unwrap();
    launch(&other, "different-worker", 0, Some(500));
    ep.record_result(&h, &history("different-worker", end, 12), None)
        .unwrap();
    for id in ["a", "b", "failed", "unmeasured", "different-worker"] {
        assert_eq!(total(id), None);
        let job = ep.job_timing(&h, id, 1).unwrap().unwrap();
        if let Some(comparison) = job.compare_local(31) {
            assert_eq!(comparison.estimated_savings_ms, None);
            assert_eq!(comparison.overhead_ms, None);
        }
    }
    assert!(
        ep.worker_statistics(&[h], 1)
            .unwrap()
            .analytics
            .offload
            .is_none()
    );
}
