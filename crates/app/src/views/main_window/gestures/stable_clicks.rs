//! A poll between a press and a release must not hand the action to another record.
use super::*;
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
    let right_click = |at: Point<Pixels>, cx: &mut VisualTestContext| {
        cx.simulate_mouse_move(at, None, Modifiers::default());
        cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
        cx.run_until_parked();
    };
    let mut workers = b.saved();
    workers[5]["ssh"] = "demo-slow".into();
    std::fs::write(b.dir.join("hosts.json"), workers.to_string()).unwrap();
    for (button, gesture) in [(before, "right click"), (after, "drag")] {
        let at = press(button, cx);
        b.ctrl.update(cx, |c, cx| c.refresh_status(cx));
        cx.run_until_parked();
        let shown = cx.debug_bounds(button).unwrap();
        assert_eq!(shown.contains(&left(at, away)), away == 0.);
        cx.simulate_mouse_move(left(at, away), MouseButton::Left, Modifiers::default());
        b.ctrl.read_with(cx, |c, _| assert!(c.is_polling));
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
    // The right button cannot end a press of the left one.
    let at = press(after, cx);
    right_click(at, cx);
    release(left(at, 270.), cx);
    wait(b, cx);
    assert_eq!(commands(b), None, "both buttons");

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

#[gpui_kit::test]
fn a_removal_released_during_a_poll_does_not_wait_for_the_next_release(cx: &mut TestAppContext) {
    let (b, cx) = containers("container-remove", cx);
    let id = b.ctrl.update(cx, |c, cx| {
        let item = c.cleanup.audit.stale_containers[0].clone();
        c.active_modal = ActiveModal::Clean;
        c.toggle_clean_item(&item.key(), cx);
        c.request_delete_selected_stale_containers(cx);
        assert!(c.cleanup.confirm_delete);
        item.id
    });
    cx.run_until_parked();
    let button = "clean-apply-btn";
    let command = release_during_a_poll(&b, (button, button), 270., cx);
    assert_eq!(
        command,
        format!("container remove demo-a {id} --json --confirm\n")
    );
}

/// Press "Stop" of a job, turn the button off, release the mouse outside and turn it on again.
/// A drag to the button must not open the dialog. A plain click opens it.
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
    b.ctrl.read_with(cx, |c, _| {
        assert_eq!(c.active_modal, ActiveModal::None, "{button}");
    });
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
