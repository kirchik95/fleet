use super::*;
use crate::controller::comparison::{Side, State, StatsTab};
use fleet_core::{
    HistoryJob, Language, ThemePreference,
    monitor::{
        daemon::statistics::{Launch, Outcome},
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
    let launch = Launch {
        wait: Duration::from_secs(1),
        sync: Some(Duration::from_millis(250)),
        submit: Some(Duration::from_millis(100)),
        ..Default::default()
    };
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
    endpoint
        .record_launch(
            Some(&hosts[0]),
            Some(&other.id),
            "user",
            Outcome::Accepted,
            &Launch {
                wait: Duration::from_secs(12),
                ..launch
            },
        )
        .unwrap();
    endpoint.record_result(&hosts[0], &other, None).unwrap();
    bench.ctrl.update(cx, |c, cx| {
        c.client = client;
        c.active_modal = ActiveModal::ManageHosts;
        c.editor.tab = HostsTab::Statistics;
        c.history = vec![job, other];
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
            assert!(result.right() <= px(1160.) && result.bottom() <= px(800.));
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
    click(cx, "comparison-recent-1");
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
        }
    }

    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("unknown-id");
    cx.run_until_parked();
    assert!(cx.debug_bounds("comparison-totals").is_none());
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
