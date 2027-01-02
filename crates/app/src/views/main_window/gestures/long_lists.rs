//! A long history scrolls like a short one, but builds only the rows in view.
use super::*;
use crate::controller::DockTab;
use fleet_core::{HistoryJob, Language, ThemePreference};
use gpui_kit::{Bounds, InputEvent};

const JOBS: usize = 600;

fn find(cx: &mut VisualTestContext, name: String) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(name.leak())
}

fn area(cx: &mut VisualTestContext, name: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(name)
        .unwrap_or_else(|| panic!("missing {name}"))
}

fn scroll(cx: &mut VisualTestContext, at: Point<Pixels>, delta: ScrollDelta) {
    cx.simulate_event(ScrollEvent {
        position: at,
        delta,
        ..Default::default()
    });
    cx.run_until_parked();
}

fn wheel(cx: &mut VisualTestContext, at: Point<Pixels>, y: f32) {
    scroll(cx, at, ScrollDelta::Pixels(point(px(0.), px(y))));
}

pub(super) fn wheel_to_the_end(cx: &mut VisualTestContext) {
    let at = area(cx, "dock-body").center();
    wheel(cx, at, -1e6);
}

fn near(a: Pixels, b: Pixels) -> bool {
    (a - b).abs() < px(0.51)
}

/// The rows that the pointer can reach, with their places in the full list.
fn rows_in_view(cx: &mut VisualTestContext) -> Vec<(usize, Bounds<Pixels>)> {
    let area = area(cx, "dock-body");
    (0..JOBS + 1)
        .filter_map(|n| Some((n, find(cx, format!("history-row-{n}"))?)))
        .filter(|(_, row)| row.bottom() > area.top() && row.top() < area.bottom())
        .collect()
}

fn job(n: usize) -> HistoryJob {
    HistoryJob {
        host: ["a", "b", "c"][n % 3].into(),
        id: format!("job-{n}"),
        project: "catalog".into(),
        label: format!("build {n}"),
        // A failed job has a second line, so its row is higher.
        exit_code: i32::from(n % 5 == 3),
        ..Default::default()
    }
}

fn history<'a>(
    tag: &str,
    jobs: Vec<HistoryJob>,
    cx: &'a mut TestAppContext,
) -> (Bench, &'a mut VisualTestContext) {
    let (b, cx) = Bench::new(tag, cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    b.view
        .update(cx, |v, cx| v.set_dashboard(Dashboard::Machines, cx));
    b.ctrl.update(cx, |c, cx| {
        c.dock_tab = DockTab::History;
        c.history = jobs;
        cx.notify();
    });
    cx.run_until_parked();
    (b, cx)
}

#[gpui_kit::test]
fn a_long_history_builds_only_the_rows_in_view(cx: &mut TestAppContext) {
    let (b, cx) = history("history-cost", (0..JOBS).map(job).collect(), cx);
    let dock = area(cx, "dock-body");
    let row = find(cx, "history-row-0".into()).unwrap().size.height + px(2.);
    // New data also measures the rows up to 200 px above and below the panel.
    let limit = (dock.size.height + px(400.)) / row + 3.;
    for step in [0., -900., -1e6] {
        wheel(cx, dock.center(), step);
        b.view.read_with(cx, |v, _| v.history_rows.built.set(0));
        b.ctrl.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        let built = b.view.read_with(cx, |v, _| v.history_rows.built.get());
        assert!(built > 0 && built as f32 <= limit, "{built} of {JOBS} rows");
    }
}

#[gpui_kit::test]
fn a_long_history_scrolls_to_both_ends_and_opens_the_job_under_the_pointer(
    cx: &mut TestAppContext,
) {
    let (b, cx) = history("history-ends", (0..JOBS).map(job).collect(), cx);
    let dock = area(cx, "dock-body");
    let first = find(cx, "history-row-0".into()).unwrap();
    assert!(near(first.top(), dock.top() + px(8.)));
    assert!(near(first.left(), dock.left() + px(16.)));
    assert!(near(first.right(), dock.right() - px(16.)));

    for step in 1..=40 {
        let before = rows_in_view(cx);
        wheel(cx, dock.center(), -70.);
        let after = rows_in_view(cx);
        let same: Vec<_> = after
            .iter()
            .filter_map(|(n, now)| Some((before.iter().find(|(m, _)| m == n)?.1, now)))
            .collect();
        assert!(!same.is_empty(), "step {step}");
        for (was, now) in same {
            assert!(near(was.top() - px(70.), now.top()), "step {step}");
            assert!(near(was.size.height, now.size.height), "step {step}");
        }
        // Nothing is missing at the edges and between the rows.
        assert!(after[0].1.top() <= dock.top() + px(2.), "step {step}");
        let last = after.last().unwrap().1;
        assert!(last.bottom() >= dock.bottom() - px(2.), "step {step}");
        for pair in after.windows(2) {
            assert_eq!(pair[0].0 + 1, pair[1].0);
            assert!(near(pair[0].1.bottom() + px(2.), pair[1].1.top()));
        }
    }

    // A click after scrolling opens the row that is there now.
    let rows = rows_in_view(cx);
    let (n, row) = rows[rows.len() / 2];
    cx.simulate_click(row.center(), Modifiers::default());
    cx.run_until_parked();
    b.ctrl.update(cx, |c, cx| {
        let job = job(n);
        assert_eq!(c.dock_tab, DockTab::LiveLog);
        assert_eq!(c.log.key, Some((job.host, job.id)));
        c.dock_tab = DockTab::History;
        cx.notify();
    });
    cx.run_until_parked();
    // The other tab did not move the rows.
    assert_eq!(rows_in_view(cx), rows);

    wheel_to_the_end(cx);
    let (n, last) = *rows_in_view(cx).last().unwrap();
    assert_eq!(n, JOBS - 1);
    assert!(near(last.bottom(), dock.bottom() - px(8.)));

    // A higher panel keeps the end of the list at its bottom.
    b.view.update(cx, |v, cx| {
        v.dock_height = Some(px(400.));
        cx.notify();
    });
    cx.run_until_parked();
    let taller = area(cx, "dock-body");
    assert!(taller.size.height > dock.size.height);
    let (n, last) = *rows_in_view(cx).last().unwrap();
    assert_eq!(n, JOBS - 1);
    assert!(near(last.bottom(), taller.bottom() - px(8.)));

    wheel(cx, taller.center(), 1e6);
    let first = find(cx, "history-row-0".into()).unwrap();
    assert!(near(first.top(), taller.top() + px(8.)));
}

#[gpui_kit::test]
fn new_data_keeps_the_place_in_a_long_history_and_filters_start_at_the_top(
    cx: &mut TestAppContext,
) {
    // Rows of one height, so a place in the list is also a place on the screen.
    let plain = |n| HistoryJob {
        exit_code: 0,
        ..job(n)
    };
    let (b, cx) = history("history-place", (0..JOBS).map(plain).collect(), cx);
    let dock = area(cx, "dock-body");
    for _ in 0..10 {
        wheel(cx, dock.center(), -90.);
    }
    let place = rows_in_view(cx);
    assert!(place[0].0 > 5);

    // A poll without news, a finished job, then the oldest one drops out.
    b.ctrl.update(cx, |_, cx| {
        cx.emit(AppEvent::StatusUpdated);
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(rows_in_view(cx), place);
    b.ctrl.update(cx, |c, cx| {
        c.history.insert(0, plain(JOBS));
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(rows_in_view(cx), place);
    b.ctrl.update(cx, |c, cx| {
        c.history.pop();
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(rows_in_view(cx), place);
    // The row on the screen changed with the data, and so did its click.
    cx.simulate_click(place[1].1.center(), Modifiers::default());
    cx.run_until_parked();
    b.ctrl.update(cx, |c, cx| {
        let id = plain(place[1].0 - 1).id;
        assert_eq!(c.log.key.as_ref().map(|key| &key.1), Some(&id));
        c.dock_tab = DockTab::History;
        cx.notify();
    });
    cx.run_until_parked();

    for language in [Language::Ru, Language::En] {
        for theme in [ThemePreference::Dark, ThemePreference::Light] {
            b.ctrl.update(cx, |c, cx| {
                c.language = language;
                c.theme_preference = theme;
                cx.emit(AppEvent::LanguageChanged);
                cx.notify();
            });
            cx.run_until_parked();
            assert_eq!(rows_in_view(cx), place);
        }
    }

    // Another width and back.
    for width in [1300., 1160.] {
        cx.simulate_resize(size(px(width), px(800.)));
        cx.run_until_parked();
        let rows = rows_in_view(cx);
        assert_eq!((rows[0].0, rows[0].1.top()), (place[0].0, place[0].1.top()));
    }

    // A filter and its reset show the first row again.
    for id in ["history-host", "history-reset"] {
        let at = area(cx, id).center();
        cx.simulate_click(at, Modifiers::default());
        cx.run_until_parked();
        if id == "history-host" {
            cx.simulate_keystrokes("down down enter");
            cx.run_until_parked();
        }
        let first = rows_in_view(cx)[0];
        assert!(first.0 < 3);
        assert!(near(first.1.top(), dock.top() + px(8.)));
        for _ in 0..5 {
            wheel(cx, dock.center(), -90.);
        }
        assert!(rows_in_view(cx)[0].0 > 5);
    }

    // Fewer rows than the panel can show start at its top.
    b.ctrl.update(cx, |c, cx| {
        c.history.truncate(2);
        cx.notify();
    });
    cx.run_until_parked();
    let rows = rows_in_view(cx);
    assert_eq!(rows.len(), 2);
    assert!(near(rows[0].1.top(), dock.top() + px(8.)));
    b.ctrl.update(cx, |c, cx| {
        c.history.clear();
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("history-empty").is_some());
}

#[gpui_kit::test]
fn a_mouse_wheel_moves_a_long_history_by_whole_text_lines(cx: &mut TestAppContext) {
    let (_b, cx) = history("history-wheel", (0..JOBS).map(job).collect(), cx);
    let dock = area(cx, "dock-body");
    let line = cx.update(|window, _| window.line_height());
    // Shift turns the wheel sideways.
    for delta in [point(0., -3.), point(-3., 0.)] {
        let (n, before) = rows_in_view(cx)[3];
        scroll(cx, dock.center(), ScrollDelta::Lines(delta));
        let after = find(cx, format!("history-row-{n}")).unwrap();
        assert!(near(before.top() - line * 3., after.top()));
    }
}

fn wheel_in_one_frame(cx: &mut VisualTestContext, position: Point<Pixels>, steps: &[ScrollDelta]) {
    cx.update(|window, cx| {
        for &delta in steps {
            let event = ScrollEvent {
                position,
                delta,
                ..Default::default()
            };
            window.dispatch_event(event.to_platform_input(), cx);
        }
    });
    cx.run_until_parked();
}

#[gpui_kit::test]
fn wheel_events_of_one_frame_add_up(cx: &mut TestAppContext) {
    let (_b, cx) = history("history-frame", (0..JOBS).map(job).collect(), cx);
    let dock = area(cx, "dock-body");
    let line = cx.update(|window, _| window.line_height());
    // The last series turns back within the frame.
    for lines in [&[-1., -1., -1.][..], &[-3., 1., -1.]] {
        let (n, before) = rows_in_view(cx)[3];
        let steps: Vec<_> = lines
            .iter()
            .map(|&y| ScrollDelta::Lines(point(0., y)))
            .collect();
        wheel_in_one_frame(cx, dock.center(), &steps);
        let after = find(cx, format!("history-row-{n}")).unwrap();
        assert!(near(before.top() - line * 3., after.top()), "{lines:?}");
    }
}

#[gpui_kit::test]
fn the_first_steps_after_a_resize_keep_their_length(cx: &mut TestAppContext) {
    let (_b, cx) = history("history-resize", (0..JOBS).map(job).collect(), cx);
    let rows = rows_in_view(cx);
    let height = |n: usize| rows[if n % 5 == 3 { 3 } else { 0 }].1.size.height + px(2.);
    assert!(height(3) > height(0));
    for (width, step) in [(1250., -600.), (1160., 600.)] {
        let at = area(cx, "dock-body").center();
        if step > 0. {
            wheel_to_the_end(cx);
        }
        let before = rows_in_view(cx)[0];
        cx.simulate_resize(size(px(width), px(800.)));
        cx.run_until_parked();
        wheel(cx, at, step);
        let after = rows_in_view(cx)[0];
        // The heights of the passed rows give the real length of the step.
        let passed = before.0.min(after.0)..before.0.max(after.0);
        let length: Pixels = passed.map(height).sum();
        assert!((length - px(600.)).abs() < height(3), "{length:?}");
    }
}

#[gpui_kit::test]
fn a_history_starts_at_the_top_after_it_was_empty(cx: &mut TestAppContext) {
    let (b, cx) = history("history-empty", (0..60).map(job).collect(), cx);
    let at = area(cx, "dock-body").center();
    let first = rows_in_view(cx)[0];
    wheel(cx, at, -900.);
    assert!(rows_in_view(cx)[0].0 > 5);
    for jobs in [0, 60] {
        b.ctrl.update(cx, |c, cx| {
            c.history = (0..jobs).map(job).collect();
            cx.notify();
        });
        cx.run_until_parked();
    }
    assert_eq!(rows_in_view(cx)[0], first);
}

#[gpui_kit::test]
fn each_of_two_records_of_one_job_opens_its_log(cx: &mut TestAppContext) {
    let jobs = [0, 1, 0, 2].map(job).into();
    let (b, cx) = history("history-copies", jobs, cx);
    for row in [0, 2] {
        let at = find(cx, format!("history-row-{row}")).unwrap().center();
        cx.simulate_click(at, Modifiers::default());
        cx.run_until_parked();
        b.ctrl.update(cx, |c, cx| {
            let job = job(0);
            assert_eq!(c.log.key.take(), Some((job.host, job.id)), "row {row}");
            c.dock_tab = DockTab::History;
            cx.notify();
        });
        cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn opposite_steps_of_one_frame_cancel_out_at_both_ends(cx: &mut TestAppContext) {
    let (_b, cx) = history("history-opposite", (0..JOBS).map(job).collect(), cx);
    let at = area(cx, "dock-body").center();
    let steps = [20., -20.].map(|y| ScrollDelta::Pixels(point(px(0.), px(y))));
    for end in [1e6, -1e6] {
        wheel(cx, at, end);
        let place = rows_in_view(cx);
        wheel_in_one_frame(cx, at, &steps);
        assert_eq!(rows_in_view(cx), place);
        wheel_in_one_frame(cx, at, &[steps[1], steps[0]]);
        assert_eq!(rows_in_view(cx), place);
    }
}

#[gpui_kit::test]
fn a_long_step_back_over_failed_jobs_returns_to_the_start(cx: &mut TestAppContext) {
    for share in [1, 2] {
        // Every job failed, then every second one.
        let jobs = (0..72).map(|n| HistoryJob {
            exit_code: i32::from(n % share == 0),
            ..job(n)
        });
        let (_b, cx) = history(&format!("history-back-{share}"), jobs.collect(), cx);
        for width in [1160., 1250.] {
            cx.simulate_resize(size(px(width), px(800.)));
            cx.run_until_parked();
            let at = area(cx, "dock-body").center();
            let place = rows_in_view(cx);
            // The first row also has the space above the list.
            wheel(cx, at, -90.);
            let after = find(cx, "history-row-2".into()).unwrap();
            assert!(near(place[2].1.top() - px(90.), after.top()));
            wheel(cx, at, 90.);
            assert_eq!(rows_in_view(cx), place);
            wheel(cx, at, -600.);
            assert!(rows_in_view(cx)[0].0 > 9);
            wheel(cx, at, 600.);
            assert_eq!(rows_in_view(cx), place);
        }
    }
}
