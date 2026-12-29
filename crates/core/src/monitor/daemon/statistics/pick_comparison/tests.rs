use super::*;
use PickMethod::{Auto, Recommended};

fn read(
    db: &Connection,
    hosts: &[HostConfig],
    from: i64,
    now: i64,
) -> Result<Option<PickComparison>> {
    Ok(forecast_observations::read(db, hosts, from, now)?.1)
}

fn fixture() -> (tempfile::TempDir, Endpoint, [HostConfig; 2]) {
    let dir = tempfile::tempdir().unwrap();
    let ep = Endpoint::new(dir.path(), "hosts".as_ref(), "ssh".as_ref());
    let hosts = ["a", "b"].map(|name| HostConfig {
        name: name.into(),
        ssh: format!("private@{name}"),
        ..Default::default()
    });
    (dir, ep, hosts)
}

fn save(ep: &Endpoint, host: &HostConfig, id: &str, at: i64, seconds: u64, method: PickMethod) {
    let mut launch = Launch {
        select: Duration::from_millis(100),
        wait: Duration::from_millis(200),
        sync: Some(Duration::from_millis(300)),
        submit: Some(Duration::from_millis(400)),
        choice: Some(if method == Auto {
            Choice::Auto
        } else {
            Choice::Named
        }),
        ..Default::default()
    };
    launch
        .submission
        .record(SubmitMode::Agent, 80, Duration::from_millis(150));
    launch.submission.set_forecast([17; 32], None);
    launch.submission.set_pick_method(method);
    ep.record_launch_at(Some(host), Some(id), "user", Outcome::Accepted, &launch, at)
        .unwrap();
    ep.record_result(
        host,
        &HistoryJob {
            id: id.into(),
            cmd: "private command".into(),
            finished_at: at + seconds as i64,
            duration_s: seconds,
            setup_s: Some(seconds / 2),
            ..Default::default()
        },
        (method == Auto).then_some((Duration::from_secs(90), 3)),
    )
    .unwrap();
}

#[test]
fn measured_pairs_use_only_the_requested_workers_and_period_and_exclude_pull() {
    let (_dir, ep, hosts) = fixture();
    let at = timestamp() - 300;
    save(&ep, &hosts[0], "one", at, 20, Auto);
    save(&ep, &hosts[1], "two", at + 25, 16, Recommended);
    save(&ep, &hosts[1], "three", at + 60, 20, Recommended);
    save(&ep, &hosts[0], "four", at + 100, 18, Auto);
    let db = ep.stats_db(true).unwrap().unwrap();
    db.execute(
        "UPDATE launches SET select_ms=200,wait_ms=400,sync_ms=600,submit_ms=800 WHERE id='one'",
        [],
    )
    .unwrap();
    // +5000 and -2000 ms. Both sync phases are measured and setup is in duration.
    let pairs = ep
        .worker_statistics(&hosts, 1)
        .unwrap()
        .analytics
        .pick_comparison;
    assert_eq!(
        pairs,
        Some(PickComparison {
            samples: 2,
            auto_faster: 1,
            recommended_faster: 1,
            median_delta_ms: 1500
        })
    );
    assert!(
        ep.statistics(&hosts[..1], 1)
            .unwrap()
            .analytics
            .pick_comparison
            .is_none()
    );
    assert_eq!(read(&db, &hosts, at, at + 118).unwrap().unwrap().samples, 1);
    assert!(read(&db, &hosts, at, at + 117).unwrap().is_none());
    let duplicate = [hosts[1].clone(), hosts[0].clone(), hosts[0].clone()];
    assert_eq!(read(&db, &duplicate, at - 1, at + 118).unwrap(), pairs);
    assert_eq!(
        serde_json::to_value(pairs).unwrap(),
        serde_json::json!({
            "samples":2, "auto_faster":1, "recommended_faster":1, "median_delta_ms":1500
        })
    );
}

#[test]
fn incomplete_or_contended_observations_do_not_create_pairs() {
    let (_dir, ep, hosts) = fixture();
    let now = timestamp();
    save(&ep, &hosts[0], "a", now - 120, 20, Auto);
    save(&ep, &hosts[1], "b", now - 60, 16, Recommended);
    let mut db = ep.stats_db(true).unwrap().unwrap();
    let compare = |db: &Connection| read(db, &hosts, now - DAY, now).unwrap();
    assert!(compare(&db).is_some());
    for sql in [
        "UPDATE launches SET pressure='slots_full' WHERE id='a'",
        "UPDATE launches SET outcome='unconfirmed' WHERE id='a'",
        "UPDATE launches SET sync_ms=NULL WHERE id='a'",
        "UPDATE launches SET submit_ms=NULL WHERE id='a'",
        "UPDATE launches SET submit_ms=9223372036854775807 WHERE id='a'",
        "UPDATE completed SET duration=0 WHERE id='a'",
        "UPDATE completed SET code=1 WHERE id='b'",
        "UPDATE job_facts SET kind='exit' WHERE id='b'",
        "UPDATE job_forecasts SET workload=zeroblob(32) WHERE id='b'",
        "UPDATE pick_markers SET at=at+1 WHERE id='a'",
        "UPDATE submit_details SET mode='mixed' WHERE id='a'",
        "INSERT INTO joined_requests SELECT worker,at,id FROM launches WHERE id='b'",
        "INSERT INTO launches SELECT worker,at-172800,id,caller,'rejected',NULL,0,0,NULL,NULL FROM launches WHERE id='a'",
        "INSERT INTO completed SELECT worker,id,finished-172800,project,duration,1 FROM completed WHERE id='b'",
        "INSERT INTO completed SELECT worker,'other',finished-1,project,5,0 FROM completed WHERE id='a'",
        "INSERT INTO completed SELECT worker,'later',finished+60,project,80,0 FROM completed WHERE id='b'",
        "DELETE FROM pick_markers WHERE id='b'",
        "DROP TABLE pick_markers",
        "DROP TABLE job_forecasts",
    ] {
        let tx = db.transaction().unwrap();
        tx.execute_batch(sql).unwrap();
        assert!(compare(&tx).is_none(), "{sql}");
    }
    // Both unsynced is valid. An absent sync is distinct from a measured zero.
    db.execute("UPDATE launches SET sync_ms=NULL", []).unwrap();
    assert!(compare(&db).is_some());
    db.execute("UPDATE launches SET sync_ms=0 WHERE id='b'", [])
        .unwrap();
    assert!(compare(&db).is_none());
}

#[test]
fn pairs_use_receipt_time_without_merging_worker_aliases_or_overlapping_runs() {
    let (_dir, ep, hosts) = fixture();
    let now = timestamp() - 60;
    save(&ep, &hosts[0], "auto", now - 40, 10, Auto);
    save(&ep, &hosts[1], "advice", now - 15, 17, Recommended);
    let db = ep.stats_db(true).unwrap().unwrap();
    let compare = || read(&db, &hosts, now - DAY, now).unwrap();
    assert!(compare().is_none());
    db.execute(
        "INSERT INTO result_receipts SELECT worker,finished,id,? FROM completed WHERE id='advice'",
        [now],
    )
    .unwrap();
    assert_eq!(compare().unwrap().median_delta_ms, -7000);

    // Its worker interval now starts before the earlier job finished.
    db.execute("UPDATE completed SET duration=31 WHERE id='advice'", [])
        .unwrap();
    assert!(compare().is_none());

    let alias = HostConfig {
        name: "alias".into(),
        ..hosts[0].clone()
    };
    save(&ep, &alias, "also-auto-host", now - 20, 10, Recommended);
    assert!(
        read(&db, &[hosts[0].clone(), alias], now - DAY, now)
            .unwrap()
            .is_none()
    );
}

#[test]
fn only_known_matching_cache_states_are_comparable() {
    let (_dir, ep, hosts) = fixture();
    let now = timestamp();
    save(&ep, &hosts[0], "a", now - 90, 12, Auto);
    save(&ep, &hosts[1], "b", now - 60, 15, Recommended);
    let db = ep.stats_db(true).unwrap().unwrap();
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS forecast_cache(
            worker BLOB,id TEXT,at INTEGER,state INTEGER,PRIMARY KEY(worker,id,at));
        INSERT OR REPLACE INTO forecast_cache(worker,id,at,state)
            SELECT worker,id,at,2 FROM job_forecasts;",
    )
    .unwrap();
    let compare = || read(&db, &hosts, now - DAY, now).unwrap();
    assert_eq!(compare().unwrap().auto_faster, 1);
    db.execute("UPDATE forecast_cache SET state=3 WHERE id='a'", [])
        .unwrap();
    assert!(compare().is_none());
    db.execute("UPDATE forecast_cache SET state=1", []).unwrap();
    assert!(compare().is_none());
}

#[test]
fn markers_require_an_indexed_confirmed_choice_and_expire_with_an_older_daemon() {
    let (_dir, ep, hosts) = fixture();
    let at = timestamp() - 60;
    let host = &hosts[0];
    let mut event = Launch::default();
    let write = |id, event: &Launch| {
        ep.record_launch(Some(host), Some(id), "user", Outcome::Accepted, event)
            .unwrap()
    };
    event.submission.set_forecast([4; 32], None);
    event.choice = Some(Choice::Named);
    write("named", &event);
    event.choice = Some(Choice::Auto);
    write("legacy", &event);
    event.submission.set_pick_method(Auto);
    event.pressure = Some(Pressure::Slots);
    write("retry", &event);
    event.pressure = None;
    event
        .submission
        .record(SubmitMode::Mixed, 5, Duration::ZERO);
    write("mixed", &event);
    event.submission = Submission::default();
    event.submission.set_pick_method(Auto);
    write("no-key", &event);
    event.submission.set_forecast([4; 32], None);
    ep.record_launch(
        Some(host),
        Some("failed"),
        "user",
        Outcome::Rejected,
        &event,
    )
    .unwrap();
    save(&ep, host, "known", at, 10, Auto);
    let db = ep.stats_db(true).unwrap().unwrap();
    let ids = || {
        db.query_row("SELECT group_concat(id) FROM pick_markers", [], |r| {
            r.get::<_, Option<String>>(0)
        })
        .unwrap()
    };
    assert_eq!(ids().as_deref(), Some("known"));
    let later = at + 31 * DAY;
    db.execute(
        "INSERT OR IGNORE INTO retention VALUES(?)",
        [later / 3600 * 3600],
    )
    .unwrap();
    ep.record_at(Vec::new(), later).unwrap();
    assert_eq!(ids(), None);
}

#[test]
fn pair_uses_the_latest_finished_alternative_once_and_never_looks_ahead() {
    let run = |start, end, machine, recommended, total| Run {
        machine,
        recommended,
        start,
        end,
        total,
    };
    let mut runs = [
        run(10, 12, 0, false, 10_000),
        run(20, 25, 1, false, 20_000),
        run(26, 28, 2, false, 30_000),
        run(29, 40, 3, false, 40_000),
        run(30, 35, 2, true, 4_000), // Same worker as 26 and overlaps 29.
        run(40, 42, 2, true, 6_000), // Touches the end at 40.
        run(43, 45, 2, true, 7_000),
        run(46, 47, 2, true, 8_000),
    ];
    let mut deltas = vec![];
    pair(&mut runs, &mut deltas);
    assert_eq!(deltas, [16_000, 34_000, 3_000]);
    for (gap, expected) in [(DAY, 1), (DAY + 1, 0)] {
        let mut runs = [
            run(0, 20, 0, true, 12_000),
            run(gap, gap + 10, 1, false, 10_000),
        ];
        deltas.clear();
        pair(&mut runs, &mut deltas);
        assert_eq!(deltas.len(), expected);
    }
}

#[test]
fn median_keeps_signed_differences_including_one_second_ties() {
    assert_eq!(
        summarize(vec![-1001, -1000, 0, 1000, 1001]),
        Some(PickComparison {
            samples: 5,
            auto_faster: 1,
            recommended_faster: 1,
            median_delta_ms: 0,
        })
    );
    assert_eq!(summarize(vec![-2000, 1000]).unwrap().median_delta_ms, -500);
    assert!(summarize(vec![]).is_none());
}
