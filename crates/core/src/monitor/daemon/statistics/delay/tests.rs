use super::*;

fn snapshot(now: i64) -> HostStatus {
    let history = (0..=MIN_RUNS)
        .map(|i| {
            let finished_at = now - 60 - (i as i64) * 120;
            HistoryJob {
                host: "forge".into(),
                id: format!("job-{i}"),
                project: "catalog".into(),
                cmd: "private command".into(),
                cwd: Some(format!("private directory {i}")),
                isolated_cwd_key: Some("common".into()),
                exclusive: Some(false),
                started_at: finished_at - 96,
                finished_at,
                duration_s: 96,
                ..Default::default()
            }
        })
        .collect();
    HostStatus {
        name: "forge".into(),
        ssh: "private@forge".into(),
        history,
        ..Default::default()
    }
}

#[test]
fn match_complete_inputs_unique_earlier_successes_and_exact_worker() {
    let base = snapshot(10_000);
    let eligible = |host: &HostStatus| {
        !RecentLaunches::capture(std::slice::from_ref(host), "job-0")
            .workers
            .is_empty()
    };
    assert!(eligible(&base));
    for edit in [
        (|j: &mut HistoryJob| j.host = "other".into()) as fn(&mut HistoryJob),
        |j| j.cmd = "other".into(),
        |j| j.project.clear(),
        |j| j.branch = "feature".into(),
        |j| j.exclusive = Some(true),
        |j| j.cpus = Some(8),
        |j| j.comparison_settings = Some(serde_json::json!({"cache":true})),
        |j| j.locks.push("test-db".into()),
        |j| j.isolated_cwd_key = None,
        |j| j.cwd = None,
        |j| j.exit_code = 2,
        |j| j.timed_out = Some(true),
        |j| j.stopped = Some(true),
        |j| j.artifact_error = Some(true),
        |j| j.id = "job-0".into(),
        |j| j.id = "job-2".into(),
        |j| j.started_at = 0,
        |j| {
            j.finished_at += 120;
            j.started_at += 120;
        },
    ] {
        let mut host = base.clone();
        edit(&mut host.history[1]);
        assert!(!eligible(&host));
    }
    let mut host = base.clone();
    for j in &mut host.history {
        j.cmd = "я".repeat(300);
    }
    assert!(!eligible(&host));
    let mut host = base;
    for j in &mut host.history {
        j.isolated_cwd_key = None;
    }
    assert!(!eligible(&host));
    for j in &mut host.history {
        j.cwd = Some(String::new());
    }
    assert!(eligible(&host));
    host.history[0].stopped = Some(true);
    assert!(!eligible(&host));
}

#[test]
fn worker_cpu_and_cache_settings_are_read_without_changing_typed_json() {
    let parse = |cpus, cache| {
        serde_json::from_value::<HistoryJob>(serde_json::json!({
            "cpus":cpus, "comparison_settings":{"cache":cache,"source":"worker","keep":false}
        }))
        .unwrap()
    };
    let mut host = snapshot(10_000);
    for j in &mut host.history {
        let meta = parse(8, true);
        j.cpus = meta.cpus;
        j.comparison_settings = meta.comparison_settings;
    }
    let eligible = |host: &HostStatus| {
        !RecentLaunches::capture(std::slice::from_ref(host), "job-0")
            .workers
            .is_empty()
    };
    assert!(eligible(&host));
    host.history[0].cpus = Some(2);
    assert!(!eligible(&host));
    host.history[0].cpus = Some(8);
    host.history[0].comparison_settings = parse(8, false).comparison_settings;
    assert!(!eligible(&host));
    let output = serde_json::to_value(&host.history[0]).unwrap();
    assert!(output.get("cpus").is_none());
    assert!(output.get("comparison_settings").is_none());
    let old: HistoryJob = serde_json::from_value(output).unwrap();
    assert!(old.cpus.is_none() && old.comparison_settings.is_none());
}

#[test]
fn median_requires_a_meaningful_excess_despite_noise_and_outliers() {
    let run = |at, ms| Run {
        at: Some(at),
        choice: Some("auto".into()),
        mode: Some("agent".into()),
        bytes: Some(864),
        phases: [Some(ms), None, None, None, None, None, None, None],
    };
    let delay = |ms, past: &[u64]| {
        run(2, ms)
            .analyze(&past.iter().map(|&v| run(1, v)).collect::<Vec<_>>())
            .delay
    };
    assert_eq!(delay(999, &[0; 5]), None);
    assert_eq!(delay(1000, &[0; 5]).unwrap().median_ms, 0);
    assert_eq!(delay(4000, &[10; 4]), None);
    assert_eq!(delay(3999, &[2000; 5]), None);
    assert_eq!(delay(4000, &[2000; 5]).unwrap().samples, 5);
    assert_eq!(delay(4000, &[100, 1000, 2000, 3000, 4000]), None);
    assert_eq!(
        delay(4800, &[500, 300, 610, 590, u64::MAX, 700])
            .unwrap()
            .median_ms,
        600
    );
    assert_eq!(delay(u64::MAX, &[u64::MAX - 1; 6]), None);
}

#[test]
fn each_phase_needs_its_own_five_samples() {
    let run = |wait, setup, execution| Run {
        at: None,
        choice: Some("named".into()),
        mode: None,
        bytes: None,
        phases: [
            None,
            wait,
            None,
            None,
            None,
            None,
            Some(setup),
            Some(execution),
        ],
    };
    let mut previous: Vec<_> = (0..5).map(|_| run(Some(0), 1000, 4000)).collect();
    previous[0].phases[1] = None;
    let incomplete = run(Some(60_000), 1000, 8999).analyze(&previous);
    assert!(!incomplete.complete && incomplete.delay.is_none());
    let reference = run(Some(60_000), 1000, 9000).analyze(&previous);
    assert!(!reference.complete);
    assert_eq!(reference.delay.unwrap().stage, LaunchStage::Execution);
    previous.push(run(Some(0), 1000, 4000));
    let reference = run(Some(60_000), 1000, 9000).analyze(&previous);
    assert!(reference.complete);
    assert_eq!(reference.delay.unwrap().stage, LaunchStage::Wait);
    assert_eq!(reference.delay.unwrap().samples, 5);
}

#[test]
fn database_matches_the_snapshot_once_and_ignores_ambiguous_or_incompatible_jobs() {
    let dir = tempfile::tempdir().unwrap();
    let ep = Endpoint::new(dir.path(), "hosts".as_ref(), "ssh".as_ref());
    let now = timestamp();
    // Read the latest result at its local receipt time while matching the
    // worker's original timestamp in the comparison snapshot.
    let mut host = snapshot(now + 62);
    assert_eq!(host.history[0].finished_at, now + 2);
    let config = HostConfig {
        name: host.name.clone(),
        ssh: host.ssh.clone(),
        ..Default::default()
    };
    let hash = key(&host.name, &host.ssh);
    let mut db = ep.stats_db(true).unwrap().unwrap();
    db.execute_batch(include_str!("../schema.sql")).unwrap();
    for (job, ssh) in host.history.iter().zip([4800, 500, 590, 600, 610, 650]) {
        let at = job.started_at;
        ResultRow::from(job).store(&db, &hash, now).unwrap();
        db.execute(
            "INSERT INTO launches VALUES(?,?,?,'user','accepted',NULL,100,0,3400,?)",
            params![hash, at, job.id, ssh + 20],
        )
        .unwrap();
        db.execute(
            "INSERT INTO launch_choices VALUES(?,?,'auto',1)",
            params![hash, at],
        )
        .unwrap();
        db.execute(
            "INSERT INTO submit_details VALUES(?,?,?,'agent',?,864,35)",
            params![hash, job.id, at, ssh],
        )
        .unwrap();
    }
    let capture = |host: &HostStatus| RecentLaunches::capture(std::slice::from_ref(host), "job-0");
    let recent = capture(&host);
    let read = |history: &RecentLaunches| {
        ep.job_timing_with_history(&config, "job-0", 1, history)
            .unwrap()
            .unwrap()
    };
    let job = read(&recent);
    assert!(job.launch_history_complete);
    assert_eq!(
        job.launch_delay,
        Some(LaunchDelay {
            stage: LaunchStage::Ssh,
            measured_ms: 4800,
            median_ms: 600,
            samples: 5,
        })
    );
    let ordinary = ep.job_timing(&config, "job-0", 1).unwrap().unwrap();
    assert!(ordinary.launch_delay.is_none());
    assert_eq!(
        serde_json::to_value(job).unwrap(),
        serde_json::to_value(ordinary).unwrap()
    );
    assert!(
        recent
            .analyze(&db, &hash, "job-1", now - DAY, now)
            .unwrap()
            .delay
            .is_none()
    );
    assert!(
        recent
            .analyze(&db, &hash, "job-0", host.history[5].started_at, now)
            .unwrap()
            .delay
            .is_none()
    );
    let mut other = host.clone();
    other.ssh = "replacement".into();
    assert!(read(&capture(&other)).launch_delay.is_none());
    assert!(!read(&capture(&other)).launch_history_complete);
    for sql in [
        "UPDATE launches SET pressure='other' WHERE id='job-0'",
        "UPDATE launches SET pressure='slots_full' WHERE id='job-1'",
        "UPDATE launches SET outcome='rejected' WHERE id='job-1'",
        "UPDATE job_facts SET kind='exit' WHERE id='job-1'",
        "UPDATE completed SET code=1 WHERE id='job-1'",
        "UPDATE completed SET duration=97 WHERE id='job-1'",
        "UPDATE submit_details SET mode='script' WHERE id='job-1'",
        "UPDATE submit_details SET mode='mixed' WHERE id='job-0'",
        "UPDATE submit_details SET request_bytes=1081 WHERE id='job-1'",
        "INSERT INTO launches SELECT * FROM launches WHERE id='job-1'",
        "INSERT INTO completed SELECT worker,id,finished+1,project,duration,code FROM completed WHERE id='job-1'",
    ] {
        let tx = db.transaction().unwrap();
        tx.execute_batch(sql).unwrap();
        assert_eq!(
            recent
                .analyze(&tx, &hash, "job-0", now - DAY, now)
                .unwrap()
                .delay,
            None,
            "{sql}"
        );
    }
    for sql in [
        "UPDATE submit_details SET after_sync_ms=NULL WHERE id='job-1'",
        "UPDATE launch_choices SET choice='named' WHERE at=(SELECT min(at) FROM launch_choices)",
        "INSERT INTO launch_choices SELECT * FROM launch_choices LIMIT 1",
        "DELETE FROM launch_choices",
        "DROP TABLE launch_choices",
    ] {
        let tx = db.transaction().unwrap();
        tx.execute_batch(sql).unwrap();
        let reference = recent.analyze(&tx, &hash, "job-0", now - DAY, now).unwrap();
        assert_eq!(reference.delay.unwrap().stage, LaunchStage::Ssh, "{sql}");
        assert!(!reference.complete);
    }
    db.execute_batch("UPDATE launches SET pressure='slots_full', wait_ms=300000, sync_ms=500000 WHERE id='job-0'").unwrap();
    assert_eq!(
        read(&recent).launch_delay,
        Some(LaunchDelay {
            stage: LaunchStage::Wait,
            measured_ms: 300_000,
            median_ms: 0,
            samples: 5,
        })
    );
    db.execute_batch("UPDATE launches SET wait_ms=50 WHERE id='job-0'")
        .unwrap();
    assert!(read(&recent).launch_delay.is_none());
    // Setup accounts for the entire increase. It must not also appear in execution.
    for job in &mut host.history {
        let setup = if job.id == "job-0" { 32 } else { 2 };
        job.setup_s = Some(setup);
        job.duration_s = 64 + setup;
        job.started_at = job.finished_at - job.duration_s as i64;
        db.execute(
            "UPDATE job_facts SET setup_s=? WHERE id=?",
            params![setup, job.id],
        )
        .unwrap();
        db.execute(
            "UPDATE completed SET duration=? WHERE id=?",
            params![job.duration_s, job.id],
        )
        .unwrap();
    }
    assert_eq!(
        read(&capture(&host)).launch_delay,
        Some(LaunchDelay {
            stage: LaunchStage::Setup,
            measured_ms: 32_000,
            median_ms: 2000,
            samples: 5,
        })
    );
    db.execute_batch("DROP TABLE launch_choices").unwrap();
    assert_eq!(
        read(&capture(&host)).launch_delay.unwrap().stage,
        LaunchStage::Setup
    );
    db.execute_batch("DROP TABLE submit_details").unwrap();
    assert_eq!(read(&capture(&host)).submit_ms, Some(4820));
    db.execute_batch("DELETE FROM launches").unwrap();
    let worker_only = read(&capture(&host));
    assert_eq!(worker_only.launch_delay.unwrap().stage, LaunchStage::Setup);
    assert!(worker_only.launch_history_complete);
}
