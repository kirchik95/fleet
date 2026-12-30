//! A long history and a long sidebar scroll like a short one, but build only the rows in view.
use super::*;
use crate::controller::DockTab;
use fleet_core::{HistoryJob, Language, ThemePreference};
use gpui_kit::Bounds;

const JOBS: usize = 600;
const MACHINES: usize = 60;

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

/// The first event after a resize may stop early, because the list knows only the rows near it.
pub(super) fn wheel_to_the_end(cx: &mut VisualTestContext, name: &'static str) {
    let at = area(cx, name).center();
    for _ in 0..3 {
        wheel(cx, at, -1e6);
    }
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
    let (_b, cx) = history("history-cost", (0..JOBS).map(job).collect(), cx);
    let built = |cx: &mut VisualTestContext| {
        (0..JOBS)
            .filter(|n| find(cx, format!("history-row-{n}")).is_some())
            .count()
    };
    for _ in 0..2 {
        let count = built(cx);
        assert!((1..20).contains(&count), "{count} of {JOBS} rows");
        wheel_to_the_end(cx, "dock-body");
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

    wheel_to_the_end(cx, "dock-body");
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

    for _ in 0..3 {
        wheel(cx, taller.center(), 1e6);
    }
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

fn sidebar<'a>(
    tag: &str,
    count: usize,
    cx: &'a mut TestAppContext,
) -> (Bench, &'a mut VisualTestContext) {
    let names: Vec<_> = (0..count).map(|n| format!("m{n:02}")).collect();
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    let (b, cx) = Bench::with_machines(tag, &names, cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    b.view
        .update(cx, |v, cx| v.set_dashboard(Dashboard::Machines, cx));
    cx.run_until_parked();
    (b, cx)
}

fn card(cx: &mut VisualTestContext, n: usize) -> Option<Bounds<Pixels>> {
    find(cx, format!("host-card-m{n:02}"))
}

#[gpui_kit::test]
fn a_long_sidebar_builds_only_the_cards_in_view(cx: &mut TestAppContext) {
    let (_b, cx) = sidebar("sidebar-cost", MACHINES, cx);
    let count = (0..MACHINES).filter(|&n| card(cx, n).is_some()).count();
    assert!((1..20).contains(&count), "{count} of {MACHINES} cards");
}

#[gpui_kit::test]
fn a_long_sidebar_scrolls_selects_and_reorders_machines(cx: &mut TestAppContext) {
    let (b, cx) = sidebar("sidebar-long", MACHINES, cx);
    let button = area(cx, "add-machine");
    let first = card(cx, 0).unwrap();
    let at = first.center();
    wheel(cx, at, -150.);
    let second = card(cx, 1).unwrap();
    assert!(near(second.top(), first.bottom() + px(4.) - px(150.)));
    for _ in 0..3 {
        wheel(cx, at, -1e6);
    }
    // The button stays below the cards, and nothing covers the last one.
    assert_eq!(area(cx, "add-machine"), button);
    let last = card(cx, MACHINES - 1).unwrap();
    assert!(near(last.bottom(), button.top() - px(5.)));
    let previous = card(cx, MACHINES - 2).unwrap();
    assert!(near(previous.bottom() + px(4.), last.top()));
    assert_eq!(last.size, first.size);

    cx.simulate_click(last.center(), Modifiers::default());
    cx.run_until_parked();
    b.ctrl
        .read_with(cx, |c, _| assert_eq!(c.selected_host, "m59"));
    // The choice and the next poll leave the cards in place.
    b.ctrl.update(cx, |_, cx| {
        cx.emit(AppEvent::StatusUpdated);
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(card(cx, MACHINES - 1), Some(last));

    b.drag(last.center(), previous.center(), cx);
    b.eventually(cx, |b| b.order().ends_with("m57m59m58"));
    assert_eq!(card(cx, 59), Some(previous));
    assert_eq!(card(cx, 58), Some(last));

    // A search leaves a short list. It takes its own height again.
    b.view.update_in(cx, |v, window, cx| {
        v.machine_search
            .update(cx, |input, cx| input.set_value("m5", window, cx));
        v.machine_filter = super::super::filters::MachineFilter::All;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(card(cx, 49).is_none());
    for _ in 0..3 {
        wheel(cx, at, 1e6);
    }
    assert_eq!(card(cx, 50).map(|c| c.top()), Some(first.top()));
    b.view.update_in(cx, |v, window, cx| {
        v.machine_search
            .update(cx, |input, cx| input.set_value("m58", window, cx));
    });
    cx.run_until_parked();
    let only = card(cx, 58).unwrap();
    assert!(near(only.top(), first.top()));
    assert!(near(area(cx, "add-machine").top(), only.bottom() + px(5.)));
}

#[gpui_kit::test]
fn a_short_sidebar_takes_only_the_height_of_its_cards(cx: &mut TestAppContext) {
    let (_b, cx) = sidebar("sidebar-short", 3, cx);
    let last = card(cx, 2).unwrap();
    assert!(near(area(cx, "add-machine").top(), last.bottom() + px(5.)));
}
