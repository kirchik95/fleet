use super::*;
use crate::controller::comparison::SubmissionFilter;
use fleet_core::{
    Language, ThemePreference,
    monitor::daemon::statistics::{Launch, Outcome},
};

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let point = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("missing {selector}"))
        .center();
    cx.simulate_click(point, Modifiers::default());
    cx.run_until_parked();
}

#[gpui_kit::test]
fn worker_performance_reads_local_launches_without_usage_samples_or_ssh(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("performance", cx);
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
    let endpoint = client.daemon().unwrap().clone();
    bench.ctrl.update(cx, |c, cx| {
        c.client = client;
        c.active_modal = ActiveModal::ManageHosts;
        c.editor.tab = HostsTab::Statistics;
        c.load_stats(7, cx);
    });
    queue::settle(&bench, cx, |c| !c.stats.loading);
    click(cx, "stats-performance");
    assert!(cx.debug_bounds("performance-empty").is_some());

    // A worker with only unconfirmed submissions must not disappear as an empty period.
    endpoint
        .record_launch(
            Some(&hosts[1]),
            None,
            "user",
            Outcome::Unconfirmed,
            &Launch {
                submit: Some(Duration::from_secs(20)),
                ..Default::default()
            },
        )
        .unwrap();
    click(cx, "stats-refresh");
    queue::settle(&bench, cx, |c| !c.stats.loading);
    assert!(cx.debug_bounds("performance-empty").is_none());
    assert!(cx.debug_bounds("performance-unconfirmed-1").is_some());
    assert!(cx.debug_bounds("performance-unconfirmed-0").is_none());
    for ms in 1..=20 {
        endpoint
            .record_launch(
                Some(&hosts[0]),
                Some(&format!("demo-{ms}")),
                "user",
                Outcome::Accepted,
                &Launch {
                    submit: Some(Duration::from_millis(ms)),
                    ..Default::default()
                },
            )
            .unwrap();
    }
    endpoint
        .record_launch(
            Some(&hosts[1]),
            Some("missing"),
            "user",
            Outcome::Accepted,
            &Launch::default(),
        )
        .unwrap();
    click(cx, "stats-refresh");
    queue::settle(&bench, cx, |c| !c.stats.loading);
    assert!(cx.debug_bounds("performance-empty").is_none());
    bench.ctrl.read_with(cx, |c, _| {
        let report = c.stats.report.as_ref().unwrap();
        assert!(report.workers.is_empty());
        let rows = &report.analytics.worker_submissions;
        assert_eq!(rows.len(), 6);
        assert_eq!(
            (rows[0].unknown.median_ms, rows[0].unknown.p95_ms),
            (Some(10.5), Some(19))
        );
        assert_eq!(
            (rows[1].missing, rows[1].accepted, rows[1].unconfirmed),
            (1, 1, 1)
        );
        assert_eq!(rows[1].unknown.median_ms, None);
    });

    for (id, filter) in [
        ("performance-agent", SubmissionFilter::Agent),
        ("performance-script", SubmissionFilter::Script),
        ("performance-unknown", SubmissionFilter::Unknown),
    ] {
        click(cx, id);
        bench.ctrl.read_with(cx, |c, _| {
            assert_eq!(c.stats.submission_filter, Some(filter));
        });
    }
    for width in [920., 1160.] {
        cx.simulate_resize(size(px(width), px(800.)));
        for language in [Language::En, Language::Ru] {
            for theme in [ThemePreference::Light, ThemePreference::Dark] {
                bench.ctrl.update(cx, |c, cx| {
                    c.language = language;
                    c.theme_preference = theme;
                    cx.notify();
                });
                cx.run_until_parked();
                let first = cx.debug_bounds("performance-row-0").unwrap();
                let plot = cx.debug_bounds("performance-plot-0").unwrap();
                let gap = cx.debug_bounds("performance-gap-0").unwrap();
                assert!(plot.size.width > px(90.) && plot.right() < gap.origin.x);
                assert!(gap.right() <= first.right() && first.right() < px(width));
                assert!(cx.debug_bounds("stats-refresh").unwrap().right() < px(width));
                assert!(
                    cx.debug_bounds("performance-unconfirmed-1")
                        .unwrap()
                        .right()
                        <= first.right()
                );
            }
        }
    }
    click(cx, "stats-day");
    queue::settle(&bench, cx, |c| !c.stats.loading);
    bench.ctrl.read_with(cx, |c, _| {
        assert_eq!(c.stats.report.as_ref().unwrap().days, 1);
        assert_eq!(c.selected_host, "a");
    });
    assert!(cx.debug_bounds("performance-row-0").is_some());
}
