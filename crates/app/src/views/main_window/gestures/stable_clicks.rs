//! A poll between a press and a release must not hand the action to another record.
use super::*;
use fleet_core::DockerContainer;
use fleet_core::monitor::timestamp;
use serde_json::json;

fn poll(b: &Bench, jobs: serde_json::Value, cx: &mut VisualTestContext) {
    let state = json!({"jobs": jobs, "containers": {}});
    std::fs::write(b.dir.join("simulation.json"), state.to_string()).unwrap();
    b.ctrl.update(cx, |c, cx| c.refresh_status(cx));
    wait(b, cx);
}

fn wait(b: &Bench, cx: &mut VisualTestContext) {
    let until = Instant::now() + Duration::from_secs(20);
    while b.ctrl.read_with(cx, |c, _| c.busy_action || c.is_polling) {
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

/// Press "Stop" of the first temporary container, poll the worker, release the button.
/// Return the ID of the pressed container and the command that ran.
fn stop_container_during_a_poll(
    tag: &str,
    ends: bool,
    cx: &mut TestAppContext,
) -> (String, Option<String>) {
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
    b.view
        .update(cx, |v, cx| v.set_dashboard(Dashboard::Machines, cx));
    poll(&b, json!([]), cx);
    let pressed = b.ctrl.update(cx, |c, cx| {
        let list = &mut c.hosts[0].containers;
        if ends {
            // The next poll does not report this container.
            let newest = DockerContainer {
                id: "0".repeat(64),
                name: "demo-job".into(),
                status: "Up 2 minutes".into(),
                ..Default::default()
            };
            list.insert(0, newest);
        }
        cx.notify();
        let mut temporary = list.iter().filter(|c| !c.stale && !c.protected);
        temporary.next().unwrap().id.clone()
    });
    cx.run_until_parked();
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
    let command = std::fs::read_to_string(b.dir.join("requests")).ok();
    (pressed, command)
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
