use super::*;

const NOW: i64 = 100 * DAY;

fn fixture() -> (Connection, [HostConfig; 2]) {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(include_str!("../schema.sql")).unwrap();
    let hosts = ["a", "b"].map(|name| HostConfig {
        name: name.into(),
        ssh: name.into(),
        ..Default::default()
    });
    let estimate = TimeEstimate {
        samples: 3,
        total_ms: 10_200,
        select_ms: 100,
        wait_ms: 0,
        sync_ms: None,
        submit_ms: 100,
        worker_ms: 10_000,
        setup_ms: None,
        low_ms: 10_000,
        high_ms: 10_400,
    };
    // Same ID on distinct workers. The first acknowledgment follows the worker start.
    for (host, at, end, seconds, method) in [
        (&hosts[0], NOW - 89, NOW - 86, 14, PickMethod::Auto),
        (&hosts[1], NOW - 60, NOW - 50, 10, PickMethod::Recommended),
    ] {
        let hash = key(&host.name, &host.ssh);
        db.execute(
            "INSERT INTO launches VALUES(?,?,'same','user','accepted',NULL,100,0,NULL,100)",
            params![hash, at],
        )
        .unwrap();
        forecast::record(
            &db,
            &hash,
            "same",
            at,
            &[0; 32],
            Some(&estimate),
            CacheState::default(),
        )
        .unwrap();
        method.record(&db, &hash, "same", at).unwrap();
        db.execute(
            "INSERT INTO completed VALUES(?,'same',?,'example',?,0)",
            params![hash, end, seconds],
        )
        .unwrap();
        db.execute(
            "INSERT INTO job_facts VALUES(?,?,'same','user','success',NULL)",
            params![hash, end],
        )
        .unwrap();
    }
    (db, hosts)
}

fn counts(db: &Connection, hosts: &[HostConfig]) -> (u64, u64) {
    let (accuracy, comparison) = read(db, hosts, NOW - 90, NOW).unwrap();
    (
        accuracy.map_or(0, |a| a.samples),
        comparison.map_or(0, |c| c.samples),
    )
}

#[test]
fn shared_forecast_scans_keep_accuracy_and_choice_independent() {
    let (mut db, hosts) = fixture();
    let repeated = [hosts[1].clone(), hosts[0].clone(), hosts[1].clone()];
    assert_eq!(counts(&db, &repeated), (2, 1));
    for (change, expected) in [
        ("DROP TABLE pick_markers", (2, 0)),
        ("DROP TABLE submit_details", (2, 0)),
        ("DROP TABLE joined_requests", (2, 0)),
        (
            "DROP TABLE result_receipts; DROP TABLE forecast_cache",
            (2, 1),
        ),
        ("DROP TABLE job_forecasts", (0, 0)),
        ("UPDATE job_forecasts SET estimate=NULL", (0, 1)),
        ("UPDATE job_forecasts SET estimate='invalid'", (0, 1)),
        ("UPDATE completed SET duration=0", (2, 0)),
        ("UPDATE job_facts SET setup_s=15", (0, 1)),
        ("UPDATE pick_markers SET at=at+1", (2, 0)),
        ("UPDATE job_forecasts SET at=at+1", (0, 0)),
        ("UPDATE launches SET at=at+1", (0, 0)),
        ("UPDATE job_facts SET finished=finished+1", (0, 0)),
        // Ambiguity checks include failures and extend beyond the report.
        (
            "INSERT INTO launches SELECT worker,at-172800,id,caller,'rejected',NULL,0,0,NULL,NULL FROM launches",
            (0, 0),
        ),
        (
            "INSERT INTO completed SELECT worker,id,finished-172800,project,duration,1 FROM completed",
            (0, 0),
        ),
        // A later duplicate invalidates pairing but cannot change past accuracy.
        (
            "INSERT INTO launches SELECT worker,at+200,id,caller,'rejected',NULL,0,0,NULL,NULL FROM launches",
            (2, 0),
        ),
        (
            "INSERT INTO completed SELECT worker,id,finished+200,project,duration,1 FROM completed",
            (2, 0),
        ),
    ] {
        let tx = db.transaction().unwrap();
        tx.execute_batch(change).unwrap();
        assert_eq!(counts(&tx, &hosts), expected, "{change}");
    }
}

#[test]
fn forecast_pairs_check_intervals_across_both_period_boundaries() {
    let (mut db, hosts) = fixture();
    let hash = key(&hosts[0].name, &hosts[0].ssh);
    // The first worker interval is [NOW-100, NOW-86). A zero-duration
    // observation cannot obscure the nearest earlier positive interval.
    db.execute(
        "INSERT INTO completed VALUES(?,'instant',?,'example',0,0)",
        params![hash, NOW - 87],
    )
    .unwrap();
    for (offset, duration, pairs) in [
        (-100, 5, 1),
        (-99, 5, 0),
        (-86, 5, 0),
        (-85, 1, 1),
        (1, 87, 1),
        (1, 88, 0),
    ] {
        let tx = db.transaction().unwrap();
        tx.execute(
            "INSERT INTO completed VALUES(?,'other',?,'example',?,1)",
            params![hash, NOW + offset, duration],
        )
        .unwrap();
        assert_eq!(counts(&tx, &hosts), (2, pairs), "{offset} {duration}");
    }
}
