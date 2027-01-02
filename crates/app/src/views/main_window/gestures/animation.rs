//! The markers on the map move 24 times a second. The rest of the window keeps its last
//! drawing for these frames, so the tests also look for a drawing that is out of date.
use super::queue::{configure, settle};
use super::*;
use crate::controller::activity::SIGNAL_TIME;
use fleet_core::{FleetJob, HistoryJob, HostState, Language, ThemePreference, cli::LaunchStep};
use std::{cell::Cell, fs, os::unix::fs::PermissionsExt, rc::Rc};

/// One frame of a 120 Hz screen.
const FRAME: Duration = Duration::from_nanos(8_333_333);

fn work(c: &mut FleetController, host: usize) {
    let host = &mut c.hosts[host];
    host.jobs = vec![FleetJob {
        id: format!("job-{}", host.name),
        project: "catalog".into(),
        label: "test".into(),
        ..Default::default()
    }];
    host.state = HostState::Busy;
}

fn frames(cx: &mut VisualTestContext, count: usize) {
    for _ in 0..count {
        cx.executor().advance_clock(FRAME);
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
        });
    }
}

impl Bench {
    fn counts(&self, cx: &mut VisualTestContext) -> (Vec<usize>, usize) {
        let view = self.view.clone();
        cx.update(|_, cx| view.read(cx).layers.draws(cx))
    }

    /// Draws of the layers and of the markers during some frames.
    fn draws(&self, cx: &mut VisualTestContext, count: usize) -> (usize, usize) {
        let before = self.counts(cx);
        frames(cx, count);
        let after = self.counts(cx);
        let layers = |counts: Vec<usize>| counts.iter().sum::<usize>();
        (layers(after.0) - layers(before.0), after.1 - before.1)
    }

    fn set(&self, cx: &mut VisualTestContext, change: impl FnOnce(&mut FleetController)) {
        self.ctrl.update(cx, |c, cx| {
            change(c);
            cx.notify();
        });
        cx.run_until_parked();
    }
}

/// An active window reads "Reduce motion" from macOS. The tests need motion on any Mac.
fn activate(cx: &mut VisualTestContext) {
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    cx.update(|_, cx| cx.set_reduce_motion(false));
}

fn running<'a>(tag: &str, cx: &'a mut TestAppContext) -> (Bench, &'a mut VisualTestContext) {
    let (bench, cx) = Bench::new(tag, cx);
    activate(cx);
    bench.set(cx, |c| work(c, 0));
    frames(cx, 60);
    (bench, cx)
}

#[gpui_kit::test]
fn only_the_markers_are_drawn_while_a_job_runs(cx: &mut TestAppContext) {
    let (bench, cx) = running("markers", cx);
    let (layers, markers) = bench.draws(cx, 240);
    assert_eq!(layers, 0, "a step of the markers draws the window again");
    assert!((46..=49).contains(&markers), "{markers} steps in 2 seconds");
}

#[gpui_kit::test]
fn the_markers_stop_and_start_with_the_same_conditions(cx: &mut TestAppContext) {
    type Change = fn(&Bench, &mut VisualTestContext);
    let (bench, cx) = running("conditions", cx);
    let conditions: [(&str, Change, Change); 7] = [
        (
            "inactive window",
            |_, cx| cx.deactivate_window(),
            |_, cx| activate(cx),
        ),
        (
            "reduced motion",
            |_, cx| cx.update(|_, cx| cx.set_reduce_motion(true)),
            |_, cx| cx.update(|_, cx| cx.set_reduce_motion(false)),
        ),
        (
            "paused updates",
            |b, cx| b.set(cx, |c| c.auto_refresh = false),
            |b, cx| b.set(cx, |c| c.auto_refresh = true),
        ),
        (
            "open dialog",
            |b, cx| b.set(cx, |c| c.active_modal = ActiveModal::Clean),
            |b, cx| b.set(cx, |c| c.active_modal = ActiveModal::None),
        ),
        (
            "error",
            |b, cx| b.set(cx, |c| c.last_error = Some("no answer".into())),
            |b, cx| b.set(cx, |c| c.last_error = None),
        ),
        (
            "no jobs",
            |b, cx| b.set(cx, |c| c.hosts[0].jobs.clear()),
            |b, cx| b.set(cx, |c| work(c, 0)),
        ),
        (
            "another screen",
            |b, cx| {
                b.view
                    .update(cx, |v, cx| v.set_dashboard(Dashboard::Machines, cx))
            },
            |b, cx| {
                b.view
                    .update(cx, |v, cx| v.set_dashboard(Dashboard::Map, cx))
            },
        ),
    ];
    for (name, stop, start) in conditions {
        stop(&bench, cx);
        // Let the colour changes of the buttons end.
        frames(cx, 60);
        assert_eq!(bench.draws(cx, 120), (0, 0), "{name}");
        start(&bench, cx);
        frames(cx, 60);
        assert!(bench.draws(cx, 120).1 >= 23, "after {name}");
    }
}

#[gpui_kit::test]
fn a_short_signal_ends_on_time_without_new_data(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("signal", cx);
    cx.update(|window, _| window.activate_window());
    let left = Duration::from_millis(200);
    bench.set(cx, |c| {
        let host = c.hosts[0].clone();
        c.map
            .accepted(&host, "job", Instant::now() + left - SIGNAL_TIME);
    });
    assert!(bench.draws(cx, 12).1 > 0);
    std::thread::sleep(left);
    frames(cx, 24);
    assert_eq!(bench.draws(cx, 120), (0, 0));
}

#[gpui_kit::test]
fn a_kept_drawing_still_takes_clicks_and_drags(cx: &mut TestAppContext) {
    let (bench, cx) = running("kept", cx);
    let selected = |cx: &mut VisualTestContext| {
        frames(cx, 30);
        bench.ctrl.read_with(cx, |c, _| c.selected_host.clone())
    };
    assert_eq!(bench.draws(cx, 60).0, 0);
    let at = bench.node(3, cx);
    cx.simulate_click(at, Modifiers::default());
    assert_eq!(selected(cx), "d");

    // Zoom around a machine, then pan. Its new place takes the click.
    cx.simulate_event(PinchEvent {
        position: at,
        delta: 0.6,
        ..Default::default()
    });
    frames(cx, 30);
    cx.simulate_event(ScrollEvent {
        position: at,
        delta: ScrollDelta::Pixels(point(px(0.), px(-40.))),
        ..Default::default()
    });
    frames(cx, 30);
    bench.set(cx, |c| c.selected_host = "a".into());
    cx.simulate_click(at - point(px(0.), px(40.)), Modifiers::default());
    assert_eq!(selected(cx), "d");

    bench.view.update(cx, |v, cx| {
        v.map_zoom = None;
        v.map_scroll.set_offset(Point::default());
        cx.notify();
    });
    frames(cx, 30);
    let (from, to) = (bench.node(0, cx), bench.node(3, cx));
    bench.drag(from, to, cx);
    bench.eventually(cx, |b| b.order() == "bcdaef");
}

/// Each line changes one thing that a layer reads. Every layer must draw the new state
/// before the next step of the markers.
#[gpui_kit::test]
fn each_change_draws_every_layer_again(cx: &mut TestAppContext) {
    type Change = fn(&Bench, &mut VisualTestContext);
    let changes: &[(&str, Change)] = &[
        ("load of a worker", |b, cx| {
            b.set(cx, |c| c.hosts[0].cpu_pct = Some(73.))
        }),
        ("another job", |b, cx| b.set(cx, |c| work(c, 1))),
        ("finished job", |b, cx| {
            b.set(cx, |c| {
                c.hosts[1].jobs.clear();
                c.history.push(HistoryJob::default());
            })
        }),
        ("offline worker", |b, cx| {
            b.set(cx, |c| c.hosts[3].reachable = false)
        }),
        ("selection", |b, cx| {
            b.set(cx, |c| c.selected_host = "e".into())
        }),
        ("language", |b, cx| b.set(cx, |c| c.language = Language::Ru)),
        ("theme", |b, cx| {
            b.set(cx, |c| c.theme_preference = ThemePreference::Dark)
        }),
        ("stage of a launch", |b, cx| {
            let stage = b.ctrl.update(cx, |c, cx| c.watch_launch(cx));
            cx.run_until_parked();
            stage.send_replace(LaunchStep::Selecting);
        }),
        ("command folder", |b, cx| {
            let input = b.view.read_with(cx, |v, _| v.run_form.cwd_input.clone());
            cx.update(|w, cx| input.update(cx, |i, cx| i.set_value("~/catalog", w, cx)));
        }),
        ("locks", |b, cx| {
            let input = b.view.read_with(cx, |v, _| v.run_form.locks_input.clone());
            cx.update(|w, cx| input.update(cx, |i, cx| i.set_value("compiler", w, cx)));
        }),
        ("zoom", |b, cx| {
            b.view
                .update_in(cx, |v, w, cx| v.zoom_map(1.4, None, w, cx))
        }),
        ("pan", |b, cx| {
            let position = b.node(0, cx);
            cx.simulate_event(ScrollEvent {
                position,
                delta: ScrollDelta::Pixels(point(px(-30.), px(-50.))),
                ..Default::default()
            });
        }),
        ("size of the window", |_, cx| {
            cx.simulate_resize(size(px(1000.), px(700.)))
        }),
        ("inactive window", |_, cx| cx.deactivate_window()),
        ("error", |b, cx| {
            b.set(cx, |c| c.last_error = Some("no answer".into()))
        }),
    ];
    let (bench, cx) = running("changes", cx);
    for (name, change) in changes {
        frames(cx, 60);
        let before = bench.counts(cx).0;
        change(&bench, cx);
        cx.run_until_parked();
        let after = bench.counts(cx).0;
        let kept = before.iter().zip(&after).any(|(old, new)| old == new);
        assert!(!kept, "{name}: {before:?} -> {after:?}");
    }
}

/// Each worker stays silent until [`fail`] names it. Then its connection fails.
fn silent_workers(bench: &Bench, cx: &mut VisualTestContext) {
    let fleet = bench.dir.join("fleet");
    fs::write(&fleet, "#!/bin/sh\nexit 1\n").unwrap();
    configure(bench, cx, fleet);
    // The last two arguments are the worker and the probe. The script also ends with the bench.
    let ssh = bench.dir.join("missing-ssh");
    let script = r#"#!/bin/sh
shift $(($# - 2))
while [ -e "$0" ] && [ ! -e "$0-$1" ]; do sleep 0.02; done
exit 255
"#;
    fs::write(&ssh, script).unwrap();
    fs::set_permissions(&ssh, fs::Permissions::from_mode(0o700)).unwrap();
    bench.set(cx, |c| c.auto_refresh = true);
}

fn fail(bench: &Bench, workers: &[&str]) {
    for name in workers {
        fs::write(bench.dir.join(format!("missing-ssh-{name}")), "").unwrap();
    }
}

fn poll_in_background(bench: &Bench, cx: &mut VisualTestContext) {
    bench.ctrl.update(cx, |c, cx| {
        c.refresh_status_opts(true, Vec::new(), false, cx)
    });
}

#[gpui_kit::test]
fn the_map_shows_a_lost_worker_while_the_others_are_silent(cx: &mut TestAppContext) {
    let (bench, cx) = running("lost", cx);
    silent_workers(&bench, cx);
    let drawn_again = |before: &[usize], cx: &mut VisualTestContext| {
        let after = bench.counts(cx).0;
        before.iter().zip(&after).all(|(old, new)| old < new)
    };
    frames(cx, 60);
    let before = bench.counts(cx).0;
    poll_in_background(&bench, cx);
    cx.run_until_parked();
    assert!(drawn_again(&before, cx), "the start of a poll is not shown");

    frames(cx, 60);
    let (layers, markers) = bench.draws(cx, 60);
    assert!(layers == 0 && markers > 0, "{layers} {markers}");
    assert!(cx.debug_bounds("map-job-0").is_some());
    let before = bench.counts(cx).0;
    fail(&bench, &["a"]);
    settle(&bench, cx, |c| !c.hosts[0].reachable);
    assert!(bench.ctrl.read_with(cx, |c, _| c.is_polling));
    assert!(drawn_again(&before, cx), "the lost worker is not shown");
    assert!(cx.debug_bounds("map-job-0").is_none());
    frames(cx, 60);
    assert_eq!(bench.draws(cx, 120), (0, 0), "its marker still moves");

    fail(&bench, &["b", "c", "d", "e", "f"]);
    settle(&bench, cx, |c| !c.is_polling);
    let offline = |c: &FleetController, _: &_| c.hosts.iter().all(|host| !host.reachable);
    assert!(bench.ctrl.read_with(cx, offline));
}

#[gpui_kit::test]
fn the_answers_of_one_frame_share_a_notification(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("answers", cx);
    silent_workers(&bench, cx);
    fail(&bench, &["a", "b", "c", "d", "e", "f"]);
    let count = Rc::new(Cell::new(0));
    let seen = count.clone();
    let _watch = cx.update(|_, cx| cx.observe(&bench.ctrl, move |_, _| seen.set(seen.get() + 1)));
    poll_in_background(&bench, cx);
    assert_eq!(count.get(), 1, "the start of the poll");
    // The window takes no answers here, so they wait for it together.
    let end = Instant::now() + Duration::from_secs(8);
    while !bench.ctrl.read_with(cx, |c, _| c.all_answered()) {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    }
    settle(&bench, cx, |c| !c.is_polling);
    assert_eq!(count.get(), 3, "the start, six answers and the end");

    // The invitation to add the first worker must not blink at each poll.
    bench.set(cx, |c| {
        c.hosts.clear();
        c.show_demo_onboarding();
    });
    count.set(0);
    poll_in_background(&bench, cx);
    assert_eq!(count.get(), 0);
}
