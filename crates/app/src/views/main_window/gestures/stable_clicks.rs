//! A poll between a press and a release must not hand the action to another record.
use super::*;
use crate::controller::DockTab;
use fleet_core::monitor::timestamp;
use fleet_core::{DockerContainer, HistoryJob};
use serde_json::json;

fn poll(b: &Bench, jobs: serde_json::Value, cx: &mut VisualTestContext) {
    let state = json!({"jobs": jobs, "containers": {}});
    std::fs::write(b.dir.join("simulation.json"), state.to_string()).unwrap();
    b.ctrl.update(cx, |c, cx| c.refresh_status(cx));
    wait(b, cx);
}

fn wait(b: &Bench, cx: &mut VisualTestContext) {
    let until = Instant::now() + Duration::from_secs(20);
    while b.ctrl.read_with(cx, |c, _| {
        c.busy_action || c.is_polling || c.cleanup.deleting
    }) {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(10));
        cx.run_until_parked();
    }
    cx.run_until_parked();
}

fn press(selector: &'static str, cx: &mut VisualTestContext) -> Point<Pixels> {
    let at = cx.debug_bounds(selector).unwrap().center();
    cx.simulate_mouse_move(at, None, Modifiers::default());
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
    at
}

fn release(at: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
}

/// The worker `a` has containers. A fake CLI records the commands.
fn containers<'a>(tag: &str, cx: &'a mut TestAppContext) -> (Bench, &'a mut VisualTestContext) {
    use std::os::unix::fs::PermissionsExt;
    let (b, cx) = Bench::new(tag, cx);
    let script = b.dir.join("fleet");
    std::fs::write(
        &script,
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"${0%/*}/requests\"\nprintf '{\"ok\":true}\\n'\n",
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut workers = b.saved();
    workers[0]["ssh"] = "demo-a".into();
    workers[0]["docker"] = "docker".into();
    std::fs::write(b.dir.join("hosts.json"), workers.to_string()).unwrap();
    cx.update(|_, cx| cx.set_reduce_motion(true));
    b.view
        .update(cx, |v, cx| v.set_dashboard(Dashboard::Machines, cx));
    poll(&b, json!([]), cx);
    (b, cx)
}

/// A place without buttons.
const OUTSIDE: Point<Pixels> = Point {
    x: px(2.),
    y: px(2.),
};

fn right_click(at: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_move(at, None, Modifiers::default());
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
}

/// Poll with a slow worker, so that the next events reach the container buttons while they are off.
fn start_slow_poll(b: &Bench, cx: &mut VisualTestContext) {
    let mut workers = b.saved();
    workers[5]["ssh"] = "demo-slow".into();
    std::fs::write(b.dir.join("hosts.json"), workers.to_string()).unwrap();
    b.ctrl.update(cx, |c, cx| c.refresh_status(cx));
    cx.run_until_parked();
    b.ctrl.read_with(cx, |c, _| {
        assert!(c.is_polling && !c.can_change_containers())
    });
}

fn commands(b: &Bench) -> Option<String> {
    std::fs::read_to_string(b.dir.join("requests")).ok()
}

/// Add a container above the others. The next poll does not report it.
fn add_ending_container(b: &Bench, cx: &mut VisualTestContext) {
    b.ctrl.update(cx, |c, cx| {
        let newest = DockerContainer {
            id: "0".repeat(64),
            name: "demo-job".into(),
            status: "Up 2 minutes".into(),
            ..Default::default()
        };
        c.hosts[0].containers.insert(0, newest);
        cx.notify();
    });
    cx.run_until_parked();
}

fn temporary(b: &Bench, n: usize, cx: &mut VisualTestContext) -> String {
    b.ctrl.read_with(cx, |c, _| {
        let list = c.hosts[0].containers.iter();
        let mut temporary = list.filter(|c| !c.stale && !c.protected);
        temporary.nth(n).unwrap().id.clone()
    })
}

/// Press "Stop" of the first temporary container, poll the worker, release the button.
/// Return the ID of the pressed container and the command that ran.
fn stop_container_during_a_poll(
    tag: &str,
    ends: bool,
    cx: &mut TestAppContext,
) -> (String, Option<String>) {
    let (b, cx) = containers(tag, cx);
    if ends {
        add_ending_container(&b, cx);
    }
    let pressed = temporary(&b, 0, cx);
    let at = press("stop-temp-container-0", cx);
    poll(&b, json!([]), cx);
    b.ctrl.read_with(cx, |c, _| {
        assert!(c.can_change_containers());
        let left = c.hosts[0].containers.iter().any(|c| c.id == pressed);
        assert_eq!(left, !ends);
    });
    // The pointer is over an active button: of the same container, or of the next one.
    let button = cx.debug_bounds("stop-temp-container-0").unwrap();
    assert!(button.contains(&at));
    release(at, cx);
    wait(&b, cx);
    (pressed, commands(&b))
}

#[gpui_kit::test]
fn a_poll_without_news_keeps_a_click_on_stop_of_a_container(cx: &mut TestAppContext) {
    let (id, command) = stop_container_during_a_poll("container-same", false, cx);
    assert_eq!(
        command.unwrap(),
        format!("container stop demo-a {id} --json\n")
    );
}

#[gpui_kit::test]
fn a_container_that_ends_during_a_click_does_not_stop_the_next_one(cx: &mut TestAppContext) {
    let (_, command) = stop_container_during_a_poll("container-ends", true, cx);
    assert_eq!(command, None);
}

/// Press a button and release the mouse during a poll, `away` from the button. Then end a right
/// click or a drag on the button. Nothing may run before the plain click at the end.
fn release_during_a_poll(
    b: &Bench,
    (before, after): (&'static str, &'static str),
    away: f32,
    cx: &mut VisualTestContext,
) -> String {
    let left = |at: Point<Pixels>, x: f32| at - point(px(x), px(0.));
    for (button, gesture) in [(before, "right click"), (after, "drag")] {
        let at = press(button, cx);
        start_slow_poll(b, cx);
        let shown = cx.debug_bounds(button).unwrap();
        assert_eq!(shown.contains(&left(at, away)), away == 0.);
        cx.simulate_mouse_move(left(at, away), MouseButton::Left, Modifiers::default());
        release(left(at, away), cx);
        wait(b, cx);
        assert_eq!(commands(b), None);
        b.ctrl
            .read_with(cx, |c, _| assert!(c.can_change_containers()));

        let at = cx.debug_bounds(after).unwrap().center();
        if gesture == "drag" {
            b.drag(left(at, 270.), at, cx);
        } else {
            right_click(at, cx);
        }
        wait(b, cx);
        assert_eq!(commands(b), None, "{gesture}");
    }
    right_button_runs_nothing(b, after, cx);

    let at = cx.debug_bounds(after).unwrap().center();
    cx.simulate_click(at, Modifiers::default());
    wait(b, cx);
    commands(b).unwrap()
}

#[gpui_kit::test]
fn a_stop_released_during_a_poll_does_not_wait_for_the_next_release(cx: &mut TestAppContext) {
    let (b, cx) = containers("container-release", cx);
    let id = temporary(&b, 0, cx);
    let button = "stop-temp-container-0";
    let command = release_during_a_poll(&b, (button, button), 0., cx);
    assert_eq!(command, format!("container stop demo-a {id} --json\n"));
}

#[gpui_kit::test]
fn a_stop_released_outside_a_moving_row_does_not_wait_for_the_next_release(
    cx: &mut TestAppContext,
) {
    let (b, cx) = containers("container-outside", cx);
    add_ending_container(&b, cx);
    let id = temporary(&b, 1, cx);
    let buttons = ("stop-temp-container-1", "stop-temp-container-0");
    let command = release_during_a_poll(&b, buttons, 150., cx);
    assert_eq!(command, format!("container stop demo-a {id} --json\n"));
}

/// Open the confirmation for the first stale container and return the ID.
fn ask_to_remove(b: &Bench, cx: &mut VisualTestContext) -> String {
    let id = b.ctrl.update(cx, |c, cx| {
        let item = c.cleanup.audit.stale_containers[0].clone();
        c.active_modal = ActiveModal::Clean;
        c.toggle_clean_item(&item.key(), cx);
        c.request_delete_selected_stale_containers(cx);
        assert!(c.cleanup.confirm_delete);
        item.id
    });
    cx.run_until_parked();
    id
}

#[gpui_kit::test]
fn a_removal_released_during_a_poll_does_not_wait_for_the_next_release(cx: &mut TestAppContext) {
    let (b, cx) = containers("container-remove", cx);
    let id = ask_to_remove(&b, cx);
    let button = "clean-apply-btn";
    let command = release_during_a_poll(&b, (button, button), 270., cx);
    assert_eq!(
        command,
        format!("container remove demo-a {id} --json --confirm\n")
    );
}

/// Press a button during a poll and release it in the same place after the poll.
/// Nothing may run before the plain click at the end.
fn press_during_a_poll(b: &Bench, button: &'static str, cx: &mut VisualTestContext) -> String {
    let shown = cx.debug_bounds(button).unwrap();
    let edge = point(shown.left() + px(0.5), shown.center().y);
    for at in [shown.center(), edge] {
        start_slow_poll(b, cx);
        cx.simulate_mouse_move(at, None, Modifiers::default());
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
        wait(b, cx);
        b.ctrl
            .read_with(cx, |c, _| assert!(c.can_change_containers()));
        assert!(cx.debug_bounds(button).unwrap().contains(&at));
        release(at, cx);
        wait(b, cx);
        assert_eq!(commands(b), None, "{at:?}");
    }
    cx.simulate_click(shown.center(), Modifiers::default());
    wait(b, cx);
    commands(b).unwrap()
}

#[gpui_kit::test]
fn a_press_on_a_container_button_that_is_off_does_nothing(cx: &mut TestAppContext) {
    let (b, view) = containers("container-off", cx);
    let id = temporary(&b, 0, view);
    let command = press_during_a_poll(&b, "stop-temp-container-0", view);
    assert_eq!(command, format!("container stop demo-a {id} --json\n"));

    let (b, view) = containers("removal-off", cx);
    let id = ask_to_remove(&b, view);
    let command = press_during_a_poll(&b, "clean-apply-btn", view);
    assert_eq!(
        command,
        format!("container remove demo-a {id} --json --confirm\n")
    );
}

#[gpui_kit::test]
fn a_press_before_the_connection_returns_does_not_confirm_a_stop(cx: &mut TestAppContext) {
    let (b, cx) = containers("confirm-off", cx);
    let now = timestamp();
    let job = json!({"host": "a", "id": "j-1", "label": "tests", "cmd": "make test", "started_at": now - 60, "stopped_at": now + 3600});
    let connect = |ssh: &str, cx: &mut VisualTestContext| {
        let mut workers = b.saved();
        workers[0]["ssh"] = ssh.into();
        std::fs::write(b.dir.join("hosts.json"), workers.to_string()).unwrap();
        poll(&b, json!([job]), cx);
        b.ctrl
            .read_with(cx, |c, _| assert_eq!(c.hosts[0].reachable, ssh == "demo-a"));
    };
    connect("demo-a", cx);
    b.ctrl.update(cx, |c, cx| {
        c.active_modal = ActiveModal::StopJob {
            host: "a".into(),
            job_id: "j-1".into(),
        };
        cx.notify();
    });
    cx.run_until_parked();
    for other_button in [false, true] {
        connect("demo-offline", cx);
        let at = press("confirm-stop", cx);
        connect("demo-a", cx);
        if other_button {
            right_click(at, cx);
        }
        release(at, cx);
        wait(&b, cx);
        assert_eq!(commands(&b), None, "{other_button}");
    }
    right_button_runs_nothing(&b, "confirm-stop", cx);
    let at = press("confirm-stop", cx);
    release(at, cx);
    wait(&b, cx);
    assert_eq!(commands(&b).unwrap(), "kill a j-1 --json\n");
}

/// Click the right button while the left one is down, then release the left one outside or here.
/// Then release the left button with Control and end a drag on the button.
fn right_button_runs_nothing(b: &Bench, button: &'static str, cx: &mut VisualTestContext) {
    let shown = |cx: &mut VisualTestContext| {
        b.ctrl
            .read_with(cx, |c, _| (c.active_modal.clone(), c.log.key.clone()))
    };
    let before = shown(cx);
    for outside in [true, false] {
        let at = press(button, cx);
        right_click(at, cx);
        release(if outside { OUTSIDE } else { at }, cx);
    }
    let at = press(button, cx);
    release_with_control(at, cx);
    // A drag from the area around a dialog closes the dialog.
    let start = match before.0 {
        ActiveModal::None => OUTSIDE,
        _ => at - point(px(270.), px(0.)),
    };
    b.drag(start, at, cx);
    wait(b, cx);
    assert_eq!(commands(b), None, "{button}");
    assert_eq!(shown(cx), before, "{button}");
}

/// GPUI on macOS turns a release of the left button with Control into one of the right button.
fn release_with_control(at: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
}

/// "Cancel" is on the left of the button that confirms.
fn cancel_of(button: &'static str, cx: &mut VisualTestContext) -> Point<Pixels> {
    let shown = cx.debug_bounds(button).unwrap();
    point(shown.left() - px(30.), shown.center().y)
}

/// Press the button that confirms, end the press in different ways, then end a drag on the button.
/// Nothing may run before the plain click at the end.
fn cancel_a_press_then_drag(b: &Bench, button: &'static str, cx: &mut VisualTestContext) -> String {
    let cancel = cancel_of(button, cx);
    let beyond = point(px(-20.), px(-20.));
    for control in [true, false] {
        for end in [cancel, beyond] {
            let at = press(button, cx);
            cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::default());
            if control {
                release_with_control(end, cx);
            } else {
                release(end, cx);
            }
            b.drag(at - point(px(270.), px(0.)), at, cx);
            wait(b, cx);
            assert_eq!(commands(b), None, "{end:?}, Control: {control}");
        }
    }
    // The left button goes down with Control and up without it.
    let at = cx.debug_bounds(button).unwrap().center();
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
    release(at, cx);
    right_button_runs_nothing(b, button, cx);

    cx.simulate_click(at, Modifiers::default());
    wait(b, cx);
    commands(b).unwrap()
}

#[gpui_kit::test]
fn a_cancelled_press_with_control_does_not_stop_a_job_later(cx: &mut TestAppContext) {
    let (b, cx) = containers("control-stop", cx);
    let now = timestamp();
    poll(
        &b,
        json!([{"host": "a", "id": "j-1", "label": "tests", "cmd": "make test", "started_at": now - 60, "stopped_at": now + 3600}]),
        cx,
    );
    let ask = |cx: &mut VisualTestContext| {
        b.ctrl.update(cx, |c, cx| {
            c.active_modal = ActiveModal::StopJob {
                host: "a".into(),
                job_id: "j-1".into(),
            };
            cx.notify();
        });
        cx.run_until_parked();
    };
    ask(cx);
    let cancel = cancel_of("confirm-stop", cx);
    cx.simulate_click(cancel, Modifiers::default());
    b.ctrl
        .read_with(cx, |c, _| assert_eq!(c.active_modal, ActiveModal::None));
    ask(cx);
    let command = cancel_a_press_then_drag(&b, "confirm-stop", cx);
    assert_eq!(command, "kill a j-1 --json\n");
}

#[gpui_kit::test]
fn a_cancelled_press_with_control_does_not_remove_a_container_later(cx: &mut TestAppContext) {
    let (b, cx) = containers("control-remove", cx);
    let id = ask_to_remove(&b, cx);
    let cancel = cancel_of("clean-apply-btn", cx);
    cx.simulate_click(cancel, Modifiers::default());
    b.ctrl.update(cx, |c, cx| {
        assert!(!c.cleanup.confirm_delete);
        c.request_delete_selected_stale_containers(cx);
        assert!(c.cleanup.confirm_delete);
    });
    cx.run_until_parked();
    let command = cancel_a_press_then_drag(&b, "clean-apply-btn", cx);
    assert_eq!(
        command,
        format!("container remove demo-a {id} --json --confirm\n")
    );
}

#[gpui_kit::test]
fn enter_and_space_click_a_focused_button(cx: &mut TestAppContext) {
    use crate::{theme::FleetTheme, views::design};
    use gpui_kit::*;
    struct Form(FocusHandle, usize);
    impl Render for Form {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            design::button("form", design::Action::Danger, &FleetTheme::light())
                .track_focus(&self.0)
                .on_click(cx.listener(|form, _, _, _| form.1 += 1))
        }
    }
    cx.update(gpui_kit::init);
    let (form, cx) = cx.add_window_view(|window, cx| {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Form(focus, 0)
    });
    for key in ["enter", "space"] {
        let keystroke = Keystroke::parse(key).unwrap();
        cx.simulate_event(KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.simulate_event(KeyUpEvent { keystroke });
    }
    form.read_with(cx, |form, _| assert_eq!(form.1, 2));
}

#[gpui_kit::test]
fn the_right_button_repeats_removes_and_cancels_nothing(cx: &mut TestAppContext) {
    let (b, cx) = containers("right-button", cx);
    let click = |button: &'static str, cx: &mut VisualTestContext| {
        right_button_runs_nothing(&b, button, cx);
        let at = press(button, cx);
        release(at, cx);
    };
    finished_job(&b, cx);
    click("history-rerun-0", cx);
    b.eventually(cx, |b| commands(b).is_some());
    wait(&b, cx);
    let command = commands(&b).unwrap();
    assert!(command.starts_with("run "), "{command}");
    std::fs::remove_file(b.dir.join("requests")).unwrap();

    b.ctrl
        .update(cx, |c, cx| c.open_hosts_modal(HostsTab::List, cx));
    let until = Instant::now() + Duration::from_secs(5);
    while b.ctrl.read_with(cx, |c, _| c.editor.configs.len() < 6) {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(10));
        cx.run_until_parked();
    }
    b.ctrl
        .update(cx, |c, cx| c.request_remove_host("b".into(), cx));
    cx.run_until_parked();
    right_button_runs_nothing(&b, "host-confirm-del", cx);
    assert_eq!(b.order(), "abcdef");
    click("host-confirm-del", cx);
    b.eventually(cx, |b| b.order() == "acdef");
    wait(&b, cx);

    // The buttons of these settings, also "Remove" for a cache, share one function.
    let tab = b.ctrl.update(cx, |c, cx| {
        c.editor.tab = HostsTab::Statistics;
        cx.notify();
        c.stats.tab
    });
    cx.run_until_parked();
    right_button_runs_nothing(&b, "stats-performance", cx);
    b.ctrl.read_with(cx, |c, _| assert!(c.stats.tab == tab));
    click("stats-performance", cx);
    b.ctrl.read_with(cx, |c, _| assert!(c.stats.tab != tab));

    // The simulator cannot cancel a queued job.
    queue::configure(&b, cx, b.dir.join("fleet"));
    b.ctrl.update(cx, |c, cx| {
        c.close_modal(cx);
        let waiting = json!({"id": "q-aabbccdd00112233", "host": "a", "label": "build", "project": "catalog", "status": "waiting", "priority": "normal", "queued_at": timestamp(), "timeout_s": 600});
        c.queue = vec![serde_json::from_value(waiting).unwrap()];
        c.dock_tab = DockTab::Queue;
        cx.notify();
    });
    cx.run_until_parked();
    click("cancel-q-aabbccdd00112233", cx);
    b.eventually(cx, |b| commands(b).is_some());
    let command = commands(&b).unwrap();
    assert!(command.starts_with("queue cancel q-aabb"), "{command}");
}

/// Show one finished job that this window can run again.
fn finished_job(b: &Bench, cx: &mut VisualTestContext) {
    b.ctrl.update(cx, |c, cx| {
        let job = HistoryJob {
            host: "a".into(),
            id: "j-1".into(),
            ..Default::default()
        };
        c.hosts[0].history = vec![job.clone()];
        c.history = vec![job];
        c.show_rerun_example(false);
        c.toast = None;
        c.dock_tab = DockTab::History;
        assert!(c.rerun_button("a", "j-1").unwrap().enabled);
        cx.notify();
    });
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_button_that_is_off_closes_a_menu_but_does_not_click_its_row(cx: &mut TestAppContext) {
    let (b, cx) = containers("rerun-off", cx);
    finished_job(&b, cx);
    b.ctrl.update(cx, |c, cx| {
        c.busy_action = true;
        cx.notify();
    });
    cx.run_until_parked();
    for press_the_button in [true, false] {
        let filter = cx.debug_bounds("history-project").unwrap().center();
        cx.simulate_click(filter, Modifiers::default());
        cx.run_until_parked();
        if press_the_button {
            let at = press("history-rerun-0", cx);
            release(at, cx);
        }
        // These keys choose a project only in an open menu.
        cx.simulate_keystrokes("down down enter");
        cx.run_until_parked();
        let chosen = cx.debug_bounds("history-reset").is_some();
        assert_eq!(chosen, !press_the_button);
        b.ctrl.read_with(cx, |c, _| {
            assert_eq!(c.dock_tab, DockTab::History);
            assert_eq!(c.log.key, None);
        });
    }
    let at = press("history-row-0", cx);
    release(at, cx);
    b.ctrl.read_with(cx, |c, _| {
        assert_eq!(c.log.key, Some(("a".into(), "j-1".into())));
    });
}

/// Press "Stop" of a job, turn the button off, release the mouse outside and turn it on again.
/// A drag to the button must not open the dialog. Neither may a press from before the button is on,
/// nor the right mouse button. A plain click opens it.
fn release_while_off(b: &Bench, button: &'static str, cx: &mut VisualTestContext) {
    let set_busy = |busy: bool, cx: &mut VisualTestContext| {
        b.ctrl.update(cx, |c, cx| {
            c.busy_action = busy;
            cx.notify();
        });
        cx.run_until_parked();
    };
    let at = press(button, cx);
    let outside = at - point(px(0.), px(60.));
    set_busy(true, cx);
    cx.simulate_mouse_move(outside, MouseButton::Left, Modifiers::default());
    release(outside, cx);
    set_busy(false, cx);
    b.drag(outside, at, cx);
    set_busy(true, cx);
    press(button, cx);
    set_busy(false, cx);
    release(at, cx);
    b.ctrl.read_with(cx, |c, _| {
        assert_eq!(c.active_modal, ActiveModal::None, "{button}");
    });
    right_button_runs_nothing(b, button, cx);
    cx.simulate_click(at, Modifiers::default());
    cx.run_until_parked();
    b.ctrl.update(cx, |c, cx| {
        let pressed = ActiveModal::StopJob {
            host: "a".into(),
            job_id: "j-1".into(),
        };
        assert_eq!(c.active_modal, pressed, "{button}");
        c.active_modal = ActiveModal::None;
        cx.notify();
    });
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_stop_button_that_was_off_forgets_the_press(cx: &mut TestAppContext) {
    use crate::views::{MENU_HEIGHT, MenuBarPopoverView};
    let (b, main) = Bench::new("stop-off", cx);
    let now = timestamp();
    let job = json!({"host": "a", "id": "j-1", "label": "tests", "cmd": "make test", "started_at": now - 60, "stopped_at": now + 3600});
    poll(&b, json!([job]), main);
    release_while_off(&b, "map-stop-0", main);
    b.view
        .update(main, |v, cx| v.set_dashboard(Dashboard::Machines, cx));
    main.run_until_parked();
    release_while_off(&b, "active-job-kill-btn", main);
    let ctrl = b.ctrl.clone();
    let (_, menu) = cx.add_window_view(|window, cx| MenuBarPopoverView::new(ctrl, window, cx));
    menu.simulate_resize(size(px(386.), px(MENU_HEIGHT)));
    menu.run_until_parked();
    release_while_off(&b, "pop-kill-btn-0", menu);
}

#[gpui_kit::test]
fn each_of_two_records_of_one_job_opens_its_log_on_the_map(cx: &mut TestAppContext) {
    let (b, cx) = Bench::new("map-copies", cx);
    for row in ["map-history-0", "map-history-1", "map-history-2"] {
        b.ctrl.update(cx, |c, cx| {
            let job = |id: &str| HistoryJob {
                host: "a".into(),
                id: id.into(),
                ..Default::default()
            };
            c.history = ["j-0", "j-0", "j-1"].map(job).into();
            c.log.key = None;
            cx.notify();
        });
        b.view
            .update(cx, |v, cx| v.set_dashboard(Dashboard::Map, cx));
        cx.run_until_parked();
        let at = cx.debug_bounds(row).unwrap().center();
        cx.simulate_click(at, Modifiers::default());
        cx.run_until_parked();
        let id = if row == "map-history-2" { "j-1" } else { "j-0" };
        let opened = b.ctrl.read_with(cx, |c, _| c.log.key.clone());
        assert_eq!(opened, Some(("a".into(), id.into())), "{row}");
    }
}

/// Press "Stop" of the job `j-1`, poll the workers, release the button. Return the open dialog.
/// The job `j-2` runs on `second` and takes the place of `j-1` when that one ends.
fn stop_job_during_a_poll(
    tag: &str,
    (dashboard, second, selector): (Dashboard, &str, &'static str),
    ends: bool,
    cx: &mut TestAppContext,
) -> ActiveModal {
    let (b, cx) = Bench::new(tag, cx);
    b.view.update(cx, |v, cx| v.set_dashboard(dashboard, cx));
    let now = timestamp();
    let job = |host: &str, id: &str, end: i64| json!({"host": host, "id": id, "label": "tests", "cmd": "make test", "started_at": now - 60, "stopped_at": end});
    let next = job(second, "j-2", now + 3600);
    poll(&b, json!([job("a", "j-1", now + 3600), next]), cx);
    let at = press(selector, cx);
    let end = now + if ends { -1 } else { 3600 };
    poll(&b, json!([job("a", "j-1", end), next]), cx);
    b.ctrl.read_with(cx, |c, _| {
        let first = c.all_active_jobs()[0].1.id.clone();
        assert_eq!(first, if ends { "j-2" } else { "j-1" });
        assert_eq!(c.active_modal, ActiveModal::None);
    });
    // The pointer is over the button of the first running job.
    assert!(cx.debug_bounds(selector).unwrap().contains(&at));
    release(at, cx);
    b.ctrl.read_with(cx, |c, _| c.active_modal.clone())
}

fn check_stop(tag: &str, place: (Dashboard, &str, &'static str), cx: &mut TestAppContext) {
    let same = stop_job_during_a_poll(&format!("{tag}-same"), place, false, cx);
    let pressed = ActiveModal::StopJob {
        host: "a".into(),
        job_id: "j-1".into(),
    };
    assert_eq!(same, pressed);
    let ended = stop_job_during_a_poll(&format!("{tag}-ends"), place, true, cx);
    assert_eq!(ended, ActiveModal::None);
}

#[gpui_kit::test]
fn a_click_on_stop_of_the_current_job_never_moves_to_the_next_job(cx: &mut TestAppContext) {
    let place = (Dashboard::Machines, "a", "active-job-kill-btn");
    check_stop("current", place, cx);
}

#[gpui_kit::test]
fn a_click_on_stop_on_the_map_never_moves_to_the_next_job(cx: &mut TestAppContext) {
    check_stop("map", (Dashboard::Map, "b", "map-stop-0"), cx);
}

/// The button that checks a repeated job becomes "Run again" when the poll brings its result.
fn release_on_changed_rerun(tag: &str, control: bool, cx: &mut TestAppContext) {
    let (b, cx) = containers(tag, cx);
    let job = |id: &str| json!({"host": "a", "id": id, "label": "build", "cmd": "cargo build", "started_at": 1000, "stopped_at": 1010});
    poll(&b, json!([job("j-1")]), cx);
    b.ctrl.update(cx, |c, cx| {
        c.language = fleet_core::Language::En;
        c.selected_host = "b".into();
        c.dock_tab = DockTab::History;
        c.show_rerun_example(true);
        let confirming = c.rerun_button("a", "j-1").unwrap();
        c.rerun("a", "j-1", &confirming, true, cx);
        cx.notify();
    });
    cx.run_until_parked();
    let label = |cx: &mut VisualTestContext| {
        b.ctrl
            .read_with(cx, |c, _| c.rerun_button("a", "j-1").unwrap().label)
    };
    assert_eq!(label(cx), "Check status…");
    let at = press("history-rerun-0", cx);
    // The result of the repeated job arrives. It is older, so the row keeps its place.
    let mut older = job("104458-build-287dcf04");
    older["started_at"] = 900.into();
    older["stopped_at"] = 910.into();
    poll(&b, json!([job("j-1"), older]), cx);
    assert_eq!(label(cx), "Run again");
    assert!(cx.debug_bounds("history-rerun-0").unwrap().contains(&at));
    if control {
        release_with_control(at, cx);
    } else {
        release(at, cx);
    }
    wait(&b, cx);
    assert_eq!(commands(&b), None);
    // The row under the button does not open its log.
    b.ctrl.read_with(cx, |c, _| {
        assert!(c.dock_tab == DockTab::History);
        assert_eq!(c.selected_host, "b");
    });

    let at = press("history-rerun-0", cx);
    release(at, cx);
    b.eventually(cx, |b| commands(b).is_some());
    assert!(commands(&b).unwrap().starts_with("run "));
}

#[gpui_kit::test]
fn a_click_on_check_status_never_runs_the_job_again(cx: &mut TestAppContext) {
    release_on_changed_rerun("check", false, cx);
}

#[gpui_kit::test]
fn a_release_with_control_on_a_changed_button_does_nothing(cx: &mut TestAppContext) {
    release_on_changed_rerun("check-control", true, cx);
}

/// The menu bar opens the dialog for another job while the button of this one is down.
#[gpui_kit::test]
fn a_confirmation_never_moves_to_the_job_of_a_new_dialog(cx: &mut TestAppContext) {
    let (b, cx) = containers("replaced-dialog", cx);
    let now = timestamp();
    let job = |id: &str| json!({"host": "a", "id": id, "label": "tests", "cmd": "make test", "started_at": now - 60, "stopped_at": now + 3600});
    poll(&b, json!([job("j-1"), job("j-2")]), cx);
    let ask = |id: &str, cx: &mut VisualTestContext| {
        b.ctrl.update(cx, |c, cx| {
            crate::views::controls::stop_job_if_current(c, "a", id, cx);
            assert!(matches!(&c.active_modal, ActiveModal::StopJob { job_id, .. } if job_id == id));
        });
        cx.run_until_parked();
    };
    ask("j-1", cx);
    let at = press("confirm-stop", cx);
    ask("j-2", cx);
    assert!(cx.debug_bounds("confirm-stop").unwrap().contains(&at));
    release(at, cx);
    wait(&b, cx);
    assert_eq!(commands(&b), None);

    let at = press("confirm-stop", cx);
    release(at, cx);
    wait(&b, cx);
    assert_eq!(commands(&b).as_deref(), Some("kill a j-2 --json\n"));
}

/// Both clicks can arrive before the window draws the question.
#[gpui_kit::test]
fn a_double_click_on_the_trash_only_asks(cx: &mut TestAppContext) {
    use gpui_kit::{InputEvent, MouseDownEvent, MouseUpEvent};
    let (b, cx) = Bench::new("trash", cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    b.ctrl
        .update(cx, |c, cx| c.open_hosts_modal(HostsTab::List, cx));
    queue::settle(&b, cx, |c| c.editor.configs.len() == 6);
    let position = cx.debug_bounds("host-del-btn-1").unwrap().center();
    let (button, modifiers) = (MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(position, None, modifiers);
    cx.update(|window, cx| {
        for click_count in [1, 2] {
            let down = MouseDownEvent {
                position,
                button,
                modifiers,
                click_count,
                first_mouse: false,
            };
            let up = MouseUpEvent {
                position,
                button,
                modifiers,
                click_count,
            };
            window.dispatch_event(down.to_platform_input(), cx);
            window.dispatch_event(up.to_platform_input(), cx);
        }
    });
    queue::settle(&b, cx, |c| !c.editor.saving);
    assert_eq!(b.order(), "abcdef");
    b.ctrl.read_with(cx, |c, _| {
        assert_eq!(c.editor.confirm_delete.as_deref(), Some("b"))
    });
    let at = press("host-confirm-del", cx);
    release(at, cx);
    b.eventually(cx, |b| b.order() == "acdef");
    wait(&b, cx);
}

/// A client that can start and stop monitoring with the fake CLI.
fn with_daemon(b: &Bench) -> FleetClient {
    let (catalog, ssh) = (b.dir.join("hosts.json"), b.dir.join("missing-ssh"));
    FleetClient::configured(
        Monitor::read_only(catalog.clone(), ssh, None).with_daemon(&b.dir),
        b.dir.join("fleet"),
        "/usr/bin:/bin".into(),
        vec![
            ("HOME".into(), b.dir.display().to_string()),
            ("FLEET_CONFIG".into(), catalog.display().to_string()),
            ("FLEET_STATE_DIR".into(), b.dir.display().to_string()),
        ],
    )
}

/// On macOS a release with Control is a release of the right button.
#[gpui_kit::test]
fn a_release_with_control_does_not_turn_monitoring_off(cx: &mut TestAppContext) {
    use fleet_core::monitor::daemon::Status;
    let (b, cx) = containers("monitoring", cx);
    b.ctrl.update(cx, |c, cx| {
        c.client = with_daemon(&b);
        c.active_modal = ActiveModal::ManageHosts;
        c.editor.tab = HostsTab::Monitoring;
        c.daemon.known = true;
        c.daemon.status = Some(Status {
            pid: 1,
            version: "test".into(),
            workers: vec![],
            catalog_error: None,
        });
        cx.notify();
    });
    cx.run_until_parked();
    let at = press("settings-daemon", cx);
    release_with_control(at, cx);
    queue::settle(&b, cx, |c| !c.daemon.changing);
    assert_eq!(commands(&b), None);

    let at = press("settings-daemon", cx);
    release(at, cx);
    b.eventually(cx, |b| commands(b).is_some());
    assert!(commands(&b).unwrap().starts_with("daemon stop"));
}

/// Load the saved list of workers again, as after a change by another program.
fn reload(b: &Bench, workers: &serde_json::Value, cx: &mut VisualTestContext) {
    let catalog = b.dir.join("hosts.json");
    std::fs::write(&catalog, workers.to_string()).unwrap();
    b.ctrl.update(cx, |c, cx| {
        c.editor.configs = fleet_core::load_host_configs_from(&catalog).unwrap();
        cx.notify();
    });
    cx.run_until_parked();
}

/// Wait until the controller writes the list.
fn saved(b: &Bench, cx: &mut VisualTestContext) {
    queue::settle(b, cx, |c| {
        !c.editor.saving && !c.editor.ordering && !c.health.busy
    });
}

/// The list of workers can load again with another order while the button is down.
#[gpui_kit::test]
fn a_click_in_the_list_of_workers_never_moves_to_another_worker(cx: &mut TestAppContext) {
    let (b, cx) = containers("workers", cx);
    queue::configure(&b, cx, b.dir.join("fleet"));
    b.ctrl
        .update(cx, |c, cx| c.open_hosts_modal(HostsTab::List, cx));
    queue::settle(&b, cx, |c| c.editor.configs.len() == 6);
    let swapped = |b: &Bench| {
        let mut workers = b.saved();
        workers.as_array_mut().unwrap().swap(1, 2);
        workers
    };
    for button in ["home-1", "host-down-1", "host-del-btn-1", "diagnose-1"] {
        let at = press(button, cx);
        let workers = swapped(&b);
        reload(&b, &workers, cx);
        assert!(cx.debug_bounds(button).unwrap().contains(&at));
        release(at, cx);
        saved(&b, cx);
        assert_eq!(b.saved(), workers, "{button}");
        assert_eq!(commands(&b), None, "{button}");
        b.ctrl
            .read_with(cx, |c, _| assert_eq!(c.editor.confirm_delete, None));
    }

    // A drag moves the row that was pressed, not the one that came under the pointer.
    let sorted = b.saved();
    assert_eq!(b.order(), "abcdef");
    let at = press("home-1", cx);
    let workers = swapped(&b);
    reload(&b, &workers, cx);
    let end = cx.debug_bounds("home-0").unwrap().center();
    for step in 1..=4 {
        let point = at + (end - at) * (step as f32 / 4.);
        cx.simulate_mouse_move(point, MouseButton::Left, Modifiers::default());
    }
    release(end, cx);
    saved(&b, cx);
    assert_eq!(b.order(), "bacdef");
    reload(&b, &sorted, cx);

    let click = |button, cx: &mut VisualTestContext| {
        let at = press(button, cx);
        release(at, cx);
        saved(&b, cx);
    };
    click("home-1", cx);
    assert_eq!(b.saved()[1]["capabilities"], json!(["group:home"]));
    click("host-down-1", cx);
    assert_eq!(b.order(), "acbdef");
    let at = press("host-down-1", cx);
    release_with_control(at, cx);
    saved(&b, cx);
    assert_eq!(b.order(), "acbdef");
    click("diagnose-1", cx);
    assert!(commands(&b).unwrap().starts_with("diagnose c "));
    b.ctrl
        .update(cx, |c, cx| c.open_hosts_modal(HostsTab::List, cx));
    cx.run_until_parked();
    click("host-del-btn-1", cx);
    b.ctrl.read_with(cx, |c, _| {
        assert_eq!(c.editor.confirm_delete.as_deref(), Some("c"))
    });
}

/// Another program can add a worker to a group, or monitoring can stop, during a click.
#[gpui_kit::test]
fn a_click_never_reverses_a_change_that_came_during_it(cx: &mut TestAppContext) {
    use fleet_core::monitor::daemon::Status;
    let (b, cx) = containers("reversed", cx);
    queue::configure(&b, cx, b.dir.join("fleet"));
    b.ctrl
        .update(cx, |c, cx| c.open_hosts_modal(HostsTab::List, cx));
    queue::settle(&b, cx, |c| c.editor.configs.len() == 6);
    let at = press("home-1", cx);
    let mut workers = b.saved();
    workers[1]["capabilities"] = json!(["group:home"]);
    reload(&b, &workers, cx);
    release(at, cx);
    saved(&b, cx);
    assert_eq!(b.saved(), workers);

    b.ctrl.update(cx, |c, cx| {
        c.client = with_daemon(&b);
        c.editor.tab = HostsTab::Monitoring;
        c.daemon.known = true;
        c.daemon.status = Some(Status {
            pid: 1,
            version: "test".into(),
            workers: vec![],
            catalog_error: None,
        });
        cx.notify();
    });
    cx.run_until_parked();
    let at = press("settings-daemon", cx);
    b.ctrl.update(cx, |c, cx| {
        c.daemon.status = None;
        cx.notify();
    });
    cx.run_until_parked();
    release(at, cx);
    queue::settle(&b, cx, |c| !c.daemon.changing);
    assert_eq!(commands(&b), None);

    let at = press("settings-daemon", cx);
    release(at, cx);
    b.eventually(cx, |b| commands(b).is_some());
    assert!(commands(&b).unwrap().starts_with("daemon start"));
}

/// On macOS a release with Control is a release of the right button.
#[gpui_kit::test]
fn a_release_with_control_changes_no_switch(cx: &mut TestAppContext) {
    let (b, cx) = Bench::new("switches", cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    b.ctrl
        .update(cx, |c, cx| c.open_hosts_modal(HostsTab::List, cx));
    queue::settle(&b, cx, |c| c.editor.configs.len() == 6);
    let state = |cx: &mut VisualTestContext| {
        let home = b.saved()[1]["capabilities"] == json!(["group:home"]);
        b.ctrl.read_with(cx, |c, _| [home, c.rex, c.mcp])
    };
    for (n, tab, switch) in [
        (0, HostsTab::List, "home-1"),
        (1, HostsTab::Integrations, "settings-rex"),
        (2, HostsTab::Integrations, "settings-mcp"),
    ] {
        b.ctrl.update(cx, |c, cx| {
            c.editor.tab = tab;
            cx.notify();
        });
        cx.run_until_parked();
        let mut expected = state(cx);
        let at = press(switch, cx);
        release_with_control(at, cx);
        queue::settle(&b, cx, |c| !c.editor.saving);
        assert_eq!(state(cx), expected, "{switch}");

        expected[n] = !expected[n];
        let at = press(switch, cx);
        release(at, cx);
        queue::settle(&b, cx, |c| !c.editor.saving);
        assert_eq!(state(cx), expected, "{switch}");
    }
}
