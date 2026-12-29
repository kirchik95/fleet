use super::*;

fn estimate() -> TimeEstimate {
    TimeEstimate {
        samples: 8,
        total_ms: 10_000,
        select_ms: 200,
        wait_ms: 100,
        sync_ms: Some(700),
        submit_ms: 300,
        worker_ms: 9_000,
        setup_ms: Some(1_000),
        low_ms: 8_000,
        high_ms: 12_000,
    }
}

fn measured() -> JobTiming {
    JobTiming {
        exit_code: Some(0),
        result: Some("success".into()),
        select_ms: Some(100),
        wait_ms: Some(0),
        sync_ms: Some(600),
        submit_ms: Some(800),
        duration_s: Some(10),
        setup_s: Some(2),
        pull_ms: Some(1_500),
        ..Default::default()
    }
}

#[test]
fn forecast_uses_the_median_total_and_counts_the_worker_once_without_pull() {
    let result = ForecastResult::compare(estimate(), &measured()).unwrap();
    assert_eq!(result.phases.len(), 5);
    assert_eq!(result.actual_ms, 11_500);
    assert_eq!(result.delta_ms, 1_500);
    assert_eq!(result.delta_pct, 15.);
    assert_eq!(result.phases[0].delta_ms, -100);
    assert_eq!(result.phases[3].delta_ms, 500);
    let largest = result.largest_overrun.unwrap();
    assert_eq!(largest.phase, ForecastPhase::Submit);
    assert_eq!(largest.delta_ms, 500);
    assert_eq!(largest.actual_ms, 800);
    let mut matched = estimate();
    matched.total_ms = result.actual_ms;
    let exact = ForecastResult::compare(matched, &measured()).unwrap();
    assert_eq!((exact.delta_ms, exact.delta_pct), (0, 0.));
    assert_eq!(exact.largest_overrun, Some(largest));
}

#[test]
fn worker_rounding_preserves_raw_deltas_without_masking_precise_overruns() {
    let mut actual = measured();
    actual.submit_ms = Some(300);
    let rounded = ForecastResult::compare(estimate(), &actual).unwrap();
    let json = serde_json::to_value(rounded).unwrap();
    assert_eq!(json["actual_ms"], 11_000);
    assert_eq!(json["delta_ms"], 1_000);
    assert_eq!(json["delta_pct"], 10.0);
    assert_eq!(json["phases"][4]["delta_ms"], 1_000);
    assert!(json["largest_overrun"].is_null());

    actual.submit_ms = Some(303);
    let measured = ForecastResult::compare(estimate(), &actual).unwrap();
    assert_eq!(measured.delta_ms, 1_003);
    let peak = measured.largest_overrun.unwrap();
    assert_eq!((peak.phase, peak.delta_ms), (ForecastPhase::Submit, 3));

    actual.duration_s = Some(11);
    let slower = ForecastResult::compare(estimate(), &actual).unwrap();
    let peak = slower.largest_overrun.unwrap();
    assert_eq!((peak.phase, peak.delta_ms), (ForecastPhase::Worker, 2_000));
}

#[test]
fn match_sync_presence_and_keep_negative_deviations_without_inventing_an_overrun() {
    let mut forecast = estimate();
    let mut actual = measured();
    actual.sync_ms = None;
    assert!(ForecastResult::compare(forecast.clone(), &actual).is_none());
    forecast.sync_ms = None;
    assert!(ForecastResult::compare(forecast.clone(), &measured()).is_none());
    actual.duration_s = Some(8);
    actual.submit_ms = Some(200);
    let faster = ForecastResult::compare(forecast, &actual).unwrap();
    assert_eq!(faster.phases.len(), 4);
    assert_eq!(faster.delta_ms, -1_700);
    assert_eq!(faster.delta_pct, -17.);
    assert!(faster.largest_overrun.is_none());
}

#[test]
fn unsafe_or_incomplete_timings_do_not_produce_an_error_percentage() {
    for job in [
        JobTiming {
            duration_s: None,
            ..measured()
        },
        JobTiming {
            duration_s: Some(u64::MAX),
            ..measured()
        },
        JobTiming {
            submit_ms: None,
            ..measured()
        },
        JobTiming {
            exit_code: Some(1),
            ..measured()
        },
        JobTiming {
            result: Some("exit".into()),
            ..measured()
        },
        JobTiming {
            result: None,
            ..measured()
        },
    ] {
        assert!(ForecastResult::compare(estimate(), &job).is_none());
    }
    let mut invalid = estimate();
    invalid.total_ms = 0;
    assert!(ForecastResult::compare(invalid, &measured()).is_none());
}

#[test]
fn old_malformed_or_ambiguous_forecasts_never_replace_regular_job_timings() {
    // Neither a failed result nor a rejected launch may be ignored simply
    // because it falls outside the selected day but within retention.
    for change in [
        "INSERT INTO completed SELECT worker,id,finished-172800,project,duration,1 FROM completed",
        "INSERT INTO launches SELECT worker,at-172800,id,caller,'rejected',NULL,0,0,NULL,NULL FROM launches",
        "UPDATE job_forecasts SET at=at-2",
        "UPDATE job_forecasts SET estimate=NULL",
        "UPDATE job_forecasts SET estimate='invalid'",
        "UPDATE job_forecasts SET worker=zeroblob(32)",
        "UPDATE launches SET pressure='slots_full'",
        "UPDATE submit_details SET mode='mixed'",
        "DROP TABLE job_forecasts",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = Endpoint::new(dir.path(), "hosts".as_ref(), "ssh".as_ref());
        let host = HostConfig {
            name: "one".into(),
            ssh: "private@target".into(),
            ..Default::default()
        };
        let mut launch = Launch {
            select: Duration::from_millis(100),
            wait: Duration::from_millis(20),
            sync: Some(Duration::from_millis(600)),
            submit: Some(Duration::from_millis(800)),
            ..Default::default()
        };
        launch
            .submission
            .record(SubmitMode::Agent, 80, Duration::from_millis(300));
        launch.submission.set_forecast([12; 32], Some(estimate()));
        endpoint
            .record_launch(Some(&host), Some("abc"), "user", Outcome::Accepted, &launch)
            .unwrap();
        let read = || endpoint.job_timing(&host, "abc", 1).unwrap().unwrap();
        assert!(read().forecast_result.is_none());
        let job = HistoryJob {
            id: "abc".into(),
            finished_at: timestamp() - 3,
            duration_s: 10,
            ..Default::default()
        };
        endpoint.record_result(&host, &job, None).unwrap();
        let original = read();
        assert_eq!(original.forecast_result.unwrap().delta_ms, 1_520);
        let db = endpoint.stats_db(true).unwrap().unwrap();
        db.execute_batch(change).unwrap();
        let job = read();
        assert_eq!(job.observed_total_ms, Some(11_520));
        assert!(
            serde_json::to_value(job)
                .unwrap()
                .get("forecast_result")
                .is_none(),
            "unexpected forecast after {change}"
        );
        if change.starts_with("DROP") {
            assert!(db.prepare("SELECT * FROM job_forecasts").is_err());
        }
    }
}
