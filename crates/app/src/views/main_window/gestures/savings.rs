use super::*;
use crate::controller::comparison::{Side, State, StatsTab};
use fleet_core::{
    HistoryJob, Language, ThemePreference,
    monitor::{
        daemon::statistics::{Launch, Outcome, SubmitMode, TimeEstimate},
        timestamp,
    },
};

fn click(cx: &mut VisualTestContext, id: &'static str) {
    let at = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("missing {id}"))
        .center();
    cx.simulate_click(at, Modifiers::default());
    cx.run_until_parked();
}

fn choose_another_job(cx: &mut VisualTestContext, id: &'static str) {
    // The full timing breakdown can push the recent jobs below the fold.
    let position = cx.debug_bounds("submission-A").unwrap().center();
    cx.simulate_event(ScrollEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.), px(-240.))),
        ..Default::default()
    });
    cx.run_until_parked();
    click(cx, id);
}

fn open_comparison(bench: &Bench, cx: &mut VisualTestContext) {
    let catalog = bench.dir.join("hosts.json");
    let ssh = bench.dir.join("missing-ssh");
    let hosts = fleet_core::load_host_configs_from(&catalog).unwrap();
    let client = FleetClient::configured(
        Monitor::read_only(catalog.clone(), ssh.clone(), None).with_daemon(&bench.dir),
        bench.dir.join("missing-cli"),
        String::new(),
        vec![
            ("HOME".into(), bench.dir.display().to_string()),
            ("FLEET_CONFIG".into(), catalog.display().to_string()),
            ("FLEET_STATE_DIR".into(), bench.dir.display().to_string()),
            ("FLEET_SSH".into(), ssh.display().to_string()),
        ],
    );
    let endpoint = client.daemon().unwrap();
    let job = HistoryJob {
        host: "b".into(),
        id: "shared-id".into(),
        finished_at: timestamp() - 3,
        duration_s: 9,
        setup_s: Some(3),
        ..Default::default()
    };
    let mut launch = Launch {
        wait: Duration::from_secs(1),
        sync: Some(Duration::from_millis(250)),
        submit: Some(Duration::from_millis(100)),
        ..Default::default()
    };
    launch
        .submission
        .record(SubmitMode::Agent, 864, Duration::from_millis(80));
    launch.submission.after_sync = Some(Duration::from_millis(35));
    launch.submission.set_forecast(
        [17; 32],
        Some(TimeEstimate {
            samples: 5,
            low_ms: 8_000,
            high_ms: 11_000,
            total_ms: 8_500,
            select_ms: 100,
            wait_ms: 100,
            sync_ms: Some(200),
            submit_ms: 100,
            worker_ms: 8_000,
            setup_ms: Some(1_000),
        }),
    );
    endpoint
        .record_launch(
            Some(&hosts[1]),
            Some(&job.id),
            "user",
            Outcome::Accepted,
            &launch,
        )
        .unwrap();
    endpoint
        .record_result(&hosts[1], &job, Some((Duration::from_millis(50), 128)))
        .unwrap();
    let mut other = job.clone();
    other.host = "a".into();
    other.duration_s = 1;
    other.setup_s = None;
    let mut second = Launch {
        wait: Duration::from_secs(12),
        submission: Default::default(),
        ..launch
    };
    second
        .submission
        .record(SubmitMode::Script, 12_480, Duration::from_millis(95));
    endpoint
        .record_launch(
            Some(&hosts[0]),
            Some(&other.id),
            "user",
            Outcome::Accepted,
            &second,
        )
        .unwrap();
    endpoint.record_result(&hosts[0], &other, None).unwrap();
    let failed = HistoryJob {
        id: "failed".into(),
        exit_code: 3,
        failed_stage: Some("setup".into()),
        ..job.clone()
    };
    endpoint
        .record_launch(
            Some(&hosts[1]),
            Some(&failed.id),
            "user",
            Outcome::Accepted,
            &second,
        )
        .unwrap();
    endpoint.record_result(&hosts[1], &failed, None).unwrap();
    endpoint
        .record_launch(
            Some(&hosts[1]),
            Some("pending"),
            "user",
            Outcome::Accepted,
            &second,
        )
        .unwrap();
    // Only the completion of this 25-hour job falls in the 24-hour report.
    let old = HistoryJob {
        host: "a".into(),
        id: "old".into(),
        started_at: job.finished_at - 25 * 3600,
        duration_s: 25 * 3600,
        ..job.clone()
    };
    endpoint.record_result(&hosts[0], &old, None).unwrap();
    bench.ctrl.update(cx, |c, cx| {
        c.client = client;
        c.active_modal = ActiveModal::ManageHosts;
        c.editor.tab = HostsTab::Statistics;
        c.history = vec![job, other, failed, old];
        c.load_stats(7, cx);
    });
    queue::settle(bench, cx, |c| !c.stats.loading);
    click(cx, "stats-compare");
}

#[gpui_kit::test]
fn comparing_a_recent_job_includes_overhead_and_clears_stale_results(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("compare-job", cx);
    open_comparison(&bench, cx);
    click(cx, "comparison-recent-0");
    cx.simulate_input("10");
    cx.run_until_parked();
    bench.view.read_with(cx, |v, cx| {
        let form = &v.comparison_form;
        assert_eq!(form.host.read(cx).value().as_ref(), "b");
        assert_eq!(form.job.read(cx).value().as_ref(), "shared-id");
        assert_eq!(form.local.read(cx).value().as_ref(), "10");
    });
    cx.simulate_keystrokes("enter");
    queue::settle(&bench, cx, |c| {
        !matches!(c.stats.comparison.state, State::Reading)
    });
    bench.ctrl.read_with(cx, |c, _| {
        let State::Ready { job, local_seconds } = &c.stats.comparison.state else {
            panic!(
                "Enter did not compare the selected job: {:?}",
                c.stats.comparison.state
            )
        };
        assert_eq!((job.host.as_str(), *local_seconds), ("b", 10));
        let delta = job.compare_local(*local_seconds).unwrap();
        let details = job.submit_details.as_ref().unwrap();
        assert_eq!(
            (details.prepare_ms, details.ssh_ms, details.after_sync_ms),
            (20, 80, Some(35))
        );
        assert_eq!(delta.execution_delta_s, 1);
        assert_eq!(delta.overhead_ms, Some(1400));
        assert_eq!(delta.estimated_savings_ms, Some(-400));
    });
    for lang in [Language::En, Language::Ru] {
        for theme in [ThemePreference::Light, ThemePreference::Dark] {
            bench.ctrl.update(cx, |c, cx| {
                c.language = lang;
                c.theme_preference = theme;
                cx.notify();
            });
            cx.run_until_parked();
            let result = cx.debug_bounds("comparison-result").unwrap();
            assert!(cx.debug_bounds("forecast-result").is_none());
            assert!(result.right() <= px(1160.) && result.bottom() <= px(800.));
            assert!(cx.debug_bounds("submission-A").unwrap().bottom() <= px(670.));
            assert!(cx.debug_bounds("submission-B").is_none());
            assert!(cx.debug_bounds("stats-refresh").unwrap().right() <= px(1160.));
        }
    }
    // Editing a measurement must hide the previous answer before resubmitting.
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("100");
    cx.run_until_parked();
    bench.view.read_with(cx, |v, cx| {
        assert_eq!(v.comparison_form.local.read(cx).value().as_ref(), "100");
    });
    assert!(cx.debug_bounds("comparison-result").is_none());
    assert!(cx.debug_bounds("submission-A").is_none());
    click(cx, "compare-job");
    queue::settle(&bench, cx, |c| {
        !matches!(c.stats.comparison.state, State::Reading)
    });
    bench.ctrl.read_with(cx, |c, _| {
        let State::Ready { job, local_seconds } = &c.stats.comparison.state else {
            panic!(
                "Compare did not update the estimate: {:?}",
                c.stats.comparison.state
            )
        };
        assert_eq!((job.host.as_str(), *local_seconds), ("b", 100));
        let delta = job.compare_local(*local_seconds).unwrap();
        assert_eq!(delta.estimated_savings_ms, Some(89_600));
    });
    choose_another_job(cx, "comparison-recent-1");
    assert!(cx.debug_bounds("comparison-result").is_none());
    click(cx, "compare-job");
    bench.ctrl.read_with(cx, |c, _| {
        assert!(matches!(c.stats.comparison.state, State::InvalidTime))
    });
    click(cx, "stats-day");
    queue::settle(&bench, cx, |c| !c.stats.loading);
    bench.ctrl.read_with(cx, |c, _| {
        assert!(matches!(c.stats.comparison.state, State::Empty));
        assert_eq!(c.stats.days, 1);
    });
}

#[gpui_kit::test]
fn comparison_navigation_is_independent_of_the_aggregate_report(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("compare-navigation", cx);
    for (loading, error) in [(false, None), (true, None), (false, Some("unavailable"))] {
        bench.ctrl.update(cx, |c, cx| {
            c.active_modal = ActiveModal::ManageHosts;
            c.editor.tab = HostsTab::Statistics;
            c.stats.tab = StatsTab::Load;
            c.stats.loading = loading;
            c.stats.error = error.map(str::to_string);
            cx.notify();
        });
        cx.run_until_parked();
        click(cx, "stats-analytics");
        click(cx, "stats-compare");
        assert!(cx.debug_bounds("compare-job").is_some());
        click(cx, "stats-resources");
        assert!(cx.debug_bounds("compare-job").is_none());
    }
}

#[gpui_kit::test]
fn comparing_workers_requires_two_explicit_pairs_and_preserves_a_missing_pull(
    cx: &mut TestAppContext,
) {
    let (bench, cx) = Bench::new("compare-workers", cx);
    open_comparison(&bench, cx);
    let settled = |c: &FleetController| !matches!(c.stats.comparison.state, State::Reading);
    click(cx, "comparison-workers");
    click(cx, "comparison-a-0");
    click(cx, "compare-job");
    bench.ctrl.read_with(cx, |c, _| {
        assert!(matches!(
            c.stats.comparison.state,
            State::InvalidJob(Side::B)
        ));
    });
    click(cx, "comparison-b-0");
    click(cx, "compare-job");
    queue::settle(&bench, cx, settled);
    bench.ctrl.read_with(cx, |c, _| {
        assert!(matches!(c.stats.comparison.state, State::SameWorker));
    });

    click(cx, "comparison-b-1");
    cx.simulate_keystrokes("enter");
    queue::settle(&bench, cx, settled);
    bench.ctrl.read_with(cx, |c, _| {
        let State::Pair { a, b } = &c.stats.comparison.state else {
            panic!("Expected two jobs, got {:?}", c.stats.comparison.state);
        };
        assert_eq!(a.job_id, b.job_id);
        assert_eq!((a.host.as_str(), b.host.as_str()), ("b", "a"));
        assert_eq!((a.observed_total_ms, a.pull_ms), (Some(10_400), Some(50)));
        assert_eq!((b.observed_total_ms, b.pull_ms), (Some(13_350), None));
        assert_eq!(a.submit_details.as_ref().unwrap().mode, "agent");
        let detail = b.submit_details.as_ref().unwrap();
        assert_eq!(detail.mode, "script");
        assert_eq!(detail.after_sync_ms, None);
    });
    for lang in [Language::En, Language::Ru] {
        for theme in [ThemePreference::Light, ThemePreference::Dark] {
            bench.ctrl.update(cx, |c, cx| {
                c.language = lang;
                c.theme_preference = theme;
                cx.notify();
            });
            cx.run_until_parked();
            let totals = cx.debug_bounds("comparison-totals").unwrap();
            assert!(totals.right() <= px(1160.) && totals.bottom() <= px(670.));
            let first = cx.debug_bounds("submission-A").unwrap();
            let second = cx.debug_bounds("submission-B").unwrap();
            assert!(first.bottom() <= second.origin.y);
            assert!(second.bottom() <= px(670.));
        }
    }

    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("unknown-id");
    cx.run_until_parked();
    assert!(cx.debug_bounds("comparison-totals").is_none());
    assert!(cx.debug_bounds("submission-B").is_none());
    click(cx, "compare-job");
    queue::settle(&bench, cx, settled);
    bench.ctrl.read_with(cx, |c, _| {
        assert!(matches!(c.stats.comparison.state, State::NoData(Side::B)));
    });
    click(cx, "comparison-local");
    bench.ctrl.read_with(cx, |c, _| {
        assert!(matches!(c.stats.comparison.state, State::Empty));
    });
    bench.view.read_with(cx, |v, cx| {
        assert_eq!(v.comparison_form.host.read(cx).value().as_ref(), "b");
        assert!(v.comparison_form.local.read(cx).value().is_empty());
    });
}

#[gpui_kit::test]
fn forecast_result_uses_only_the_selected_run_and_disappears_on_edit(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("one-forecast", cx);
    open_comparison(&bench, cx);
    click(cx, "comparison-single");
    click(cx, "comparison-recent-0");
    queue::settle(&bench, cx, |c| {
        !matches!(c.stats.comparison.state, State::Reading)
    });
    bench.ctrl.read_with(cx, |c, _| {
        let State::Single { job } = &c.stats.comparison.state else {
            panic!("Expected one run");
        };
        let summary = job.forecast_result.as_ref().unwrap();
        assert_eq!((summary.actual_ms, summary.delta_ms), (10_350, 1_850));
        assert_eq!(job.observed_total_ms, Some(10_400));
    });
    for language in [Language::En, Language::Ru] {
        for theme in [ThemePreference::Light, ThemePreference::Dark] {
            bench.ctrl.update(cx, |c, cx| {
                c.language = language;
                c.theme_preference = theme;
                cx.notify();
            });
            cx.run_until_parked();
            let result = cx.debug_bounds("forecast-result").unwrap();
            assert!(result.right() <= px(1160.) && result.bottom() <= px(670.));
            assert!(cx.debug_bounds("single-job-timings").is_none());
            assert!(cx.debug_bounds("comparison-result").is_none());
        }
    }
    bench.view.update_in(cx, |view, window, cx| {
        window.focus(&view.comparison_form.job.read(cx).focus_handle(cx), cx);
    });
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("different-id");
    cx.run_until_parked();
    assert!(cx.debug_bounds("forecast-result").is_none());
}

#[gpui_kit::test]
fn one_run_shows_failed_and_legacy_jobs_without_a_local_measurement(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("one-run", cx);
    open_comparison(&bench, cx);
    let settled = |c: &FleetController| !matches!(c.stats.comparison.state, State::Reading);
    click(cx, "stats-day");
    queue::settle(&bench, cx, |c| !c.stats.loading);
    click(cx, "comparison-single");
    click(cx, "comparison-recent-2");
    queue::settle(&bench, cx, settled);
    bench.ctrl.read_with(cx, |c, _| {
        let State::Single { job } = &c.stats.comparison.state else {
            panic!("Expected a failed job, got {:?}", c.stats.comparison.state);
        };
        assert_eq!(job.exit_code, Some(3));
        assert_eq!(job.result.as_deref(), Some("setup"));
        assert_eq!(job.submit_details.as_ref().unwrap().ssh_ms, 95);
        assert_eq!(job.observed_total_ms, None);
    });
    for language in [Language::En, Language::Ru] {
        for theme in [ThemePreference::Light, ThemePreference::Dark] {
            bench.ctrl.update(cx, |c, cx| {
                c.language = language;
                c.theme_preference = theme;
                cx.notify();
            });
            cx.run_until_parked();
            assert!(cx.debug_bounds("single-job-timings").is_some());
            assert!(cx.debug_bounds("forecast-result").is_none());
            assert!(cx.debug_bounds("submission-A").is_some());
            assert!(cx.debug_bounds("comparison-result").is_none());
        }
    }

    choose_another_job(cx, "comparison-recent-3");
    queue::settle(&bench, cx, settled);
    bench.ctrl.read_with(cx, |c, _| {
        let State::Single { job } = &c.stats.comparison.state else {
            panic!("Expected a completion without launch measurements");
        };
        assert_eq!(c.stats.days, 1);
        assert_eq!(job.duration_s, Some(25 * 3600));
        assert_eq!(
            (job.submit_ms, job.sync_ms, job.wait_ms),
            (None, None, None)
        );
    });
    assert!(cx.debug_bounds("single-job-timings").is_some());
    assert!(cx.debug_bounds("single-job-missing").is_some());
    assert!(cx.debug_bounds("submission-A").is_none());
    click(cx, "comparison-local");
    assert!(cx.debug_bounds("single-job-timings").is_none());
}

#[gpui_kit::test]
fn one_run_shows_a_submission_without_a_completion(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("one-pending", cx);
    open_comparison(&bench, cx);
    click(cx, "comparison-single");
    bench.view.update_in(cx, |view, window, cx| {
        view.comparison_form.fill("b", "pending", "", window, cx);
    });
    cx.run_until_parked();
    click(cx, "compare-job");
    queue::settle(&bench, cx, |c| {
        !matches!(c.stats.comparison.state, State::Reading)
    });
    bench.ctrl.read_with(cx, |c, _| {
        let State::Single { job } = &c.stats.comparison.state else {
            panic!("Expected a launch without a completion");
        };
        assert!(job.exit_code.is_none() && job.duration_s.is_none());
        assert!(job.observed_total_ms.is_none());
    });
    assert!(cx.debug_bounds("single-job-missing").is_some());
    assert!(cx.debug_bounds("submission-A").is_some());
}

#[gpui_kit::test]
fn two_workers_show_both_rows_even_when_only_b_has_details(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("compare-partial", cx);
    open_comparison(&bench, cx);
    click(cx, "comparison-workers");
    click(cx, "comparison-a-2");
    click(cx, "comparison-b-0");
    click(cx, "compare-job");
    queue::settle(&bench, cx, |c| {
        !matches!(c.stats.comparison.state, State::Reading)
    });
    bench.ctrl.read_with(cx, |c, _| {
        let State::Pair { a, b } = &c.stats.comparison.state else {
            panic!("Expected a pair with details only for worker B");
        };
        assert!(a.submit_details.is_none());
        assert_eq!(b.submit_details.as_ref().unwrap().after_sync_ms, Some(35));
    });
    let first = cx.debug_bounds("submission-A").unwrap();
    let second = cx.debug_bounds("submission-B").unwrap();
    assert!(first.bottom() <= second.origin.y);
    assert!(second.bottom() <= px(670.));
}
