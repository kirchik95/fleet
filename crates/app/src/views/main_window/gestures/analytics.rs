use super::*;
use fleet_core::{
    Language, ThemePreference,
    monitor::daemon::statistics::{Analytics, ForecastAccuracy, PickComparison, Report, Worker},
};

fn click(cx: &mut VisualTestContext, id: &'static str) {
    let position = cx.debug_bounds(id).unwrap().center();
    cx.simulate_click(position, Modifiers::default());
    cx.run_until_parked();
}

#[gpui_kit::test]
fn analytics_explains_missing_forecasts_and_compares_only_observed_pairs(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("analytics-forecast", cx);
    bench.ctrl.update(cx, |c, cx| {
        c.active_modal = ActiveModal::ManageHosts;
        c.editor.tab = HostsTab::Statistics;
        c.stats.days = 7;
        c.stats.report = Some(Report {
            days: 7,
            workers: vec![Worker {
                name: "a".into(),
                ..Default::default()
            }],
            analytics: Analytics {
                completed: 50,
                attempts: 50,
                ..Default::default()
            },
            ..Default::default()
        });
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("forecast-accuracy").is_none());
    click(cx, "stats-analytics");
    assert!(cx.debug_bounds("accuracy-empty").is_some());
    assert!(cx.debug_bounds("pick-comparison").is_none());

    bench.ctrl.update(cx, |c, cx| {
        let data = &mut c.stats.report.as_mut().unwrap().analytics;
        data.forecast_accuracy = Some(ForecastAccuracy {
            samples: 50,
            within_range: 42,
            median_abs_error_ms: 1_240,
            large_errors: 3,
        });
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("accuracy-empty").is_none());
    assert!(cx.debug_bounds("forecast-accuracy").is_some());
    assert!(cx.debug_bounds("pick-comparison").is_none());

    bench.ctrl.update(cx, |c, cx| {
        c.stats.report.as_mut().unwrap().analytics.pick_comparison = Some(PickComparison {
            samples: 12,
            auto_faster: 3,
            recommended_faster: 7,
            median_delta_ms: 3_400,
        });
        cx.notify();
    });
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
                let accuracy = cx.debug_bounds("forecast-accuracy").unwrap();
                let pairs = cx.debug_bounds("pick-comparison").unwrap();
                assert!(accuracy.bottom() < pairs.origin.y);
                assert!(pairs.bottom() <= px(670.) && pairs.right() < px(width));
                for (bounds, columns) in [
                    (
                        accuracy,
                        &["accuracy-range", "accuracy-median", "accuracy-large"][..],
                    ),
                    (
                        pairs,
                        &[
                            "picks-auto",
                            "picks-tie",
                            "picks-recommended",
                            "picks-median",
                        ][..],
                    ),
                ] {
                    let mut edge = bounds.origin.x;
                    for &column in columns {
                        let metric = cx.debug_bounds(column).unwrap();
                        assert!(metric.origin.x > edge && metric.right() < bounds.right());
                        edge = metric.right();
                    }
                }
            }
        }
    }

    // A different report can have matched runs but no saved forecasts.
    bench.ctrl.update(cx, |c, cx| {
        c.stats.report.as_mut().unwrap().analytics.forecast_accuracy =
            Some(ForecastAccuracy::default());
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("accuracy-empty").is_some());
    assert!(cx.debug_bounds("pick-comparison").is_some());
    click(cx, "stats-day");
    assert!(cx.debug_bounds("forecast-accuracy").is_none());
    assert!(cx.debug_bounds("pick-comparison").is_none());
}
