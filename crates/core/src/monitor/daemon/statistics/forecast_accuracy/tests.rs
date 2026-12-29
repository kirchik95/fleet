use super::*;

const NOW: i64 = 100 * DAY;

fn fixture() -> (tempfile::TempDir, Endpoint, Connection, HostConfig) {
    let dir = tempfile::tempdir().unwrap();
    let ep = Endpoint::new(dir.path(), "hosts".as_ref(), "ssh".as_ref());
    let db = ep.stats_db(true).unwrap().unwrap();
    db.execute_batch(include_str!("../schema.sql")).unwrap();
    let host = HostConfig {
        name: "one".into(),
        ssh: "private@target".into(),
        ..Default::default()
    };
    (dir, ep, db, host)
}

fn estimate() -> TimeEstimate {
    TimeEstimate {
        samples: 8,
        total_ms: 10_000,
        select_ms: 100,
        wait_ms: 100,
        sync_ms: Some(500),
        submit_ms: 300,
        worker_ms: 9_000,
        setup_ms: Some(1_000),
        low_ms: 9_000,
        high_ms: 11_000,
    }
}

fn save(
    db: &Connection,
    h: &HostConfig,
    id: &str,
    at: i64,
    seen: i64,
    finished: i64,
    seconds: u64,
) {
    let hash = key(&h.name, &h.ssh);
    db.execute(
        "INSERT INTO launches VALUES(?,?,?,'user','accepted',NULL,100,100,500,300)",
        params![hash, at, id],
    )
    .unwrap();
    forecast::record(
        db,
        &hash,
        id,
        at,
        &[7; 32],
        Some(&estimate()),
        CacheState::default(),
    )
    .unwrap();
    let job = HistoryJob {
        id: id.into(),
        finished_at: finished,
        duration_s: seconds,
        setup_s: (seconds > 0).then_some(1),
        ..Default::default()
    };
    ResultRow::from(&job).store(db, &hash, seen).unwrap();
}

#[test]
fn forecast_accuracy_combines_selected_workers_without_identifiers_or_downloads() {
    let (_dir, ep, db, host) = fixture();
    let other = HostConfig {
        name: "two".into(),
        ..host.clone()
    };
    // Exactly one second outside each bound is still within worker resolution.
    for (id, seconds) in [("private-id", 7), ("b", 11), ("c", 12), ("d", 14)] {
        save(&db, &host, id, NOW - 30, NOW, NOW, seconds);
    }
    save(&db, &other, "private-id", NOW - 30, NOW, NOW, 4);
    db.execute(
        "INSERT INTO downloads VALUES(?,'private-id',?,99999,32)",
        params![key(&host.name, &host.ssh), NOW],
    )
    .unwrap();
    let selected = ep.report_at(std::slice::from_ref(&host), 1, NOW).unwrap();
    assert_eq!(
        selected.analytics.forecast_accuracy,
        Some(ForecastAccuracy {
            samples: 4,
            median_abs_error_ms: 2_500,
            within_range: 2,
            large_errors: 1
        })
    );
    let combined = ep.report_at(&[host, other], 1, NOW).unwrap();
    let json = serde_json::to_value(combined).unwrap();
    assert_eq!(
        json["analytics"]["forecast_accuracy"],
        serde_json::json!({
            "samples": 5, "median_abs_error_ms": 3000, "within_range": 2, "large_errors": 2
        })
    );
    assert!(!json.to_string().contains("private"));
}

#[test]
fn forecast_accuracy_matches_single_job_for_zero_second_results() {
    let (_dir, ep, db, h) = fixture();
    let now = timestamp();
    save(&db, &h, "instant", now, now, now, 0);
    let job = ep.job_timing(&h, "instant", 1).unwrap().unwrap();
    let result = job.forecast_result.unwrap();
    assert_eq!(job.duration_s, Some(0));
    assert_eq!((result.actual_ms, result.delta_ms), (1_000, -9_000));

    let accuracy = || {
        ep.report_at(std::slice::from_ref(&h), 1, now)
            .unwrap()
            .analytics
            .forecast_accuracy
            .unwrap()
    };
    assert_eq!(
        accuracy(),
        ForecastAccuracy {
            samples: 1,
            median_abs_error_ms: result.delta_ms.unsigned_abs(),
            within_range: 0,
            large_errors: 1,
        }
    );

    // A recorded zero-second setup is also valid. A second, exact forecast
    // must count alongside the short job in both the median and the totals.
    db.execute("UPDATE job_facts SET setup_s=0", []).unwrap();
    save(&db, &h, "exact", now - 30, now, now - 10, 9);
    assert_eq!(
        accuracy(),
        ForecastAccuracy {
            samples: 2,
            median_abs_error_ms: 4_500,
            within_range: 1,
            large_errors: 1,
        }
    );
}

#[test]
fn forecast_accuracy_requires_both_events_in_one_period_and_uses_local_receipts() {
    let (_dir, ep, db, host) = fixture();
    let edge = NOW - DAY;
    for (id, at, seen, finished, duration) in [
        ("previous", edge - 10, edge, edge + 5, 9),
        ("launch outside", edge, NOW, NOW, 15),
        ("result outside", edge + 1, edge, edge, 15),
        ("too early", NOW - 10, NOW, NOW + 6, 15),
        ("current", NOW - 10, NOW, NOW + 5, 10),
    ] {
        save(&db, &host, id, at, seen, finished, duration);
    }
    let (a, b) = ep.compare_at(&[host], 1, NOW, false).unwrap();
    let previous = a.analytics.forecast_accuracy.unwrap();
    let current = b.analytics.forecast_accuracy.unwrap();
    assert_eq!((previous.samples, previous.median_abs_error_ms), (1, 0));
    assert_eq!((current.samples, current.median_abs_error_ms), (1, 1_000));
}

#[test]
fn forecast_accuracy_excludes_ambiguous_failed_and_incomplete_pairs_before_aggregation() {
    for change in [
        "INSERT INTO completed SELECT worker,id,finished-172800,project,duration,1 FROM completed",
        "INSERT INTO launches SELECT worker,at-172800,id,caller,'rejected',NULL,0,0,NULL,NULL FROM launches",
        "UPDATE job_forecasts SET at=at-1",
        "UPDATE job_forecasts SET worker=zeroblob(32)",
        "UPDATE job_forecasts SET estimate=NULL",
        "UPDATE job_forecasts SET estimate='invalid'",
        "UPDATE job_forecasts SET estimate=json_set(estimate,'$.high_ms',0)",
        "UPDATE job_forecasts SET estimate=json_set(estimate,'$.worker_ms',0,'$.setup_ms',null)",
        "UPDATE launches SET pressure='slots_full'",
        "UPDATE launches SET outcome='unconfirmed'",
        "UPDATE launches SET sync_ms=NULL",
        "UPDATE launches SET submit_ms=NULL",
        "UPDATE launches SET select_ms=-1",
        "UPDATE launches SET wait_ms=-1",
        "UPDATE launches SET sync_ms=-1",
        "UPDATE launches SET submit_ms=-1",
        "INSERT INTO submit_details SELECT worker,id,at,'mixed',5,0,NULL FROM launches",
        "DELETE FROM job_facts",
        "UPDATE job_facts SET kind='stopped'",
        "UPDATE job_facts SET setup_s=12",
        "UPDATE job_facts SET setup_s=-1",
        "UPDATE completed SET code=1",
        "UPDATE completed SET duration=0", // The recorded one-second setup would exceed duration.
        "UPDATE completed SET duration=-1",
        "UPDATE completed SET duration=9223372036854775807",
    ] {
        let (_dir, ep, db, h) = fixture();
        save(&db, &h, "bad", NOW - 30, NOW, NOW, 10);
        db.execute_batch(change).unwrap();
        save(&db, &h, "good", NOW - 30, NOW, NOW, 9);
        let report = ep.report_at(&[h], 1, NOW).unwrap();
        let f = report.analytics.forecast_accuracy.unwrap();
        assert_eq!((f.samples, f.median_abs_error_ms), (1, 0), "{change}");
    }
}

#[test]
fn forecast_accuracy_handles_unsynced_runs_and_omits_empty_samples() {
    let (_dir, ep, db, h) = fixture();
    save(&db, &h, "nosync", NOW - 30, NOW, NOW, 9);
    db.execute("UPDATE launches SET sync_ms=NULL", []).unwrap();
    let read = || ep.report_at(std::slice::from_ref(&h), 1, NOW).unwrap();
    assert!(
        serde_json::to_value(read()).unwrap()["analytics"]
            .get("forecast_accuracy")
            .is_none()
    );
    let e = TimeEstimate {
        sync_ms: None,
        ..estimate()
    };
    db.execute(
        "UPDATE job_forecasts SET estimate=?",
        [serde_json::to_string(&e).unwrap()],
    )
    .unwrap();
    let f = read().analytics.forecast_accuracy.unwrap();
    assert_eq!(
        (f.samples, f.median_abs_error_ms, f.within_range),
        (1, 500, 1)
    );
}

#[test]
fn forecast_accuracy_ignores_absent_optional_tables_without_upgrading_them() {
    let (_dir, ep, db, h) = fixture();
    save(&db, &h, "old", NOW - 30, NOW, NOW, 9);
    db.execute_batch("DROP TABLE result_receipts; DROP TABLE submit_details")
        .unwrap();
    let read = || ep.report_at(std::slice::from_ref(&h), 1, NOW).unwrap();
    assert_eq!(read().analytics.forecast_accuracy.unwrap().samples, 1);
    db.execute_batch("DROP TABLE job_forecasts").unwrap();
    let json = serde_json::to_value(read()).unwrap();
    assert_eq!(json["analytics"]["completed"], 1);
    assert!(json["analytics"].get("forecast_accuracy").is_none());
    assert!(db.prepare("SELECT * FROM job_forecasts").is_err());
}

#[test]
fn forecast_accuracy_counts_only_material_misses_beyond_the_expanded_range() {
    let (_dir, ep, db, h) = fixture();
    for (id, duration, high) in [
        ("small", 34, 31_000),
        ("large", 35, 31_000),
        ("wide", 35, 35_000),
    ] {
        save(&db, &h, id, NOW - 60, NOW, NOW, duration);
        let e = TimeEstimate {
            total_ms: 30_000,
            low_ms: 29_000,
            high_ms: high,
            worker_ms: 29_000,
            ..estimate()
        };
        db.execute(
            "UPDATE job_forecasts SET estimate=? WHERE id=?",
            params![serde_json::to_string(&e).unwrap(), id],
        )
        .unwrap();
    }
    let f = ep
        .report_at(&[h], 1, NOW)
        .unwrap()
        .analytics
        .forecast_accuracy
        .unwrap();
    assert_eq!((f.samples, f.within_range, f.large_errors), (3, 1, 1));
}
