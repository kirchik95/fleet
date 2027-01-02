use super::*;
use crate::controller::DockTab;
use fleet_core::{HistoryJob, Language, ThemePreference};

fn click(cx: &mut VisualTestContext, id: &'static str) {
    let position = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("missing {id}"))
        .center();
    cx.simulate_click(position, Modifiers::default());
    cx.run_until_parked();
}

fn choose(cx: &mut VisualTestContext, id: &'static str, keys: &str) {
    click(cx, id);
    cx.simulate_keystrokes(keys);
    cx.run_until_parked();
}

#[gpui_kit::test]
fn history_filters_keep_machine_search_and_open_the_exact_job_after_a_refresh(
    cx: &mut TestAppContext,
) {
    let (b, cx) = Bench::new("history-filters", cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    b.view.update_in(cx, |v, w, cx| {
        v.dashboard = Dashboard::Machines;
        v.machine_search
            .update(cx, |input, cx| input.set_value("a", w, cx));
        cx.notify();
    });
    b.ctrl.update(cx, |c, cx| {
        c.dock_tab = DockTab::History;
        let target = HistoryJob {
            project: "catalog".into(),
            host: "b".into(),
            id: "shared".into(),
            caller: "codex".into(),
            label: "build".into(),
            ..Default::default()
        };
        c.history = vec![
            HistoryJob {
                host: "a".into(),
                ..target.clone()
            },
            target.clone(),
            HistoryJob {
                project: "search".into(),
                id: "other-project".into(),
                ..target.clone()
            },
            HistoryJob {
                caller: "user".into(),
                id: "manual".into(),
                ..target.clone()
            },
            HistoryJob {
                exit_code: 1,
                id: "failed".into(),
                ..target
            },
        ];
        cx.notify();
    });
    cx.run_until_parked();
    // The first item clears just that menu. Other values use the full snapshot.
    choose(cx, "history-project", "down down enter");
    assert!(cx.debug_bounds("history-row-2").is_none());
    choose(cx, "history-host", "up enter");
    assert!(cx.debug_bounds("history-row-0").is_none());
    choose(cx, "history-agent", "down down enter");
    assert!(cx.debug_bounds("history-row-3").is_none());
    choose(cx, "history-result", "down down enter");
    assert!(cx.debug_bounds("history-row-4").is_none());
    assert!(cx.debug_bounds("history-row-1").is_some());

    cx.simulate_resize(size(px(920.), px(620.)));
    for language in [Language::En, Language::Ru] {
        for theme in [ThemePreference::Light, ThemePreference::Dark] {
            b.ctrl.update(cx, |c, cx| {
                c.language = language;
                c.theme_preference = theme;
                cx.emit(AppEvent::LanguageChanged);
                cx.notify();
            });
            cx.run_until_parked();
            let reset = cx.debug_bounds("history-reset").unwrap();
            assert!(reset.right() < px(920.) && reset.bottom() < px(620.));
            assert!(cx.debug_bounds("history-row-1").is_some());
        }
    }

    b.ctrl.update(cx, |c, cx| {
        c.hosts[1].display_name = "Studio".into();
        c.history.rotate_right(1);
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("history-row-1").is_none());
    click(cx, "history-row-2");
    b.ctrl.update(cx, |c, cx| {
        assert_eq!(c.history.len(), 5);
        assert_eq!(c.dock_tab, DockTab::LiveLog);
        assert_eq!(c.log.key, Some(("b".into(), "shared".into())));
        assert!(c.log.pinned);
        c.dock_tab = DockTab::History;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("history-row-1").is_none());
    choose(cx, "history-result", "up enter"); // No stopped jobs.
    assert!(cx.debug_bounds("history-empty").is_some());
    choose(cx, "history-result", "down enter"); // All results, still on b.
    assert!(cx.debug_bounds("history-empty").is_none());
    assert!(cx.debug_bounds("history-row-1").is_none());
    assert!(cx.debug_bounds("history-row-0").is_some());
    click(cx, "history-reset");
    assert!(cx.debug_bounds("history-reset").is_none());
    assert!(cx.debug_bounds("history-row-1").is_some());
    b.view.read_with(cx, |v, cx| {
        assert_eq!(v.machine_search.read(cx).value().as_ref(), "a");
        assert_eq!(v.controller.read(cx).selected_host, "b");
    });
}

/// Press "Run again" of `j-5`, poll the workers, release the button. Return the command that ran.
fn rerun_during_a_poll(
    tag: &str,
    newest: Option<serde_json::Value>,
    cx: &mut TestAppContext,
) -> Option<String> {
    use std::os::unix::fs::PermissionsExt;
    let (b, cx) = Bench::new(tag, cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    let script = b.dir.join("fleet");
    let recorded = b.dir.join("requests");
    std::fs::write(
        &script,
        r#"#!/bin/sh
cd "${0%/*}" || exit 1
[ "$1" = run ] || exit 2
if [ -f requests ]; then id=j-5; else id=j-4; fi
printf '%s\n' "$*" >> requests
printf '{"ok":true,"host":"a","job_id":"%s"}\n' "$id"
"#,
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let wait = |cx: &mut VisualTestContext| {
        let until = Instant::now() + Duration::from_secs(20);
        while b.ctrl.read_with(cx, |c, _| c.busy_action || c.is_polling) {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
            cx.run_until_parked();
        }
    };
    let mut jobs: Vec<_> = (0..11)
        .map(|n| serde_json::json!({"host": "a", "label": format!("job {n}"), "id": format!("j-{n}"), "started_at": 1000 - 10 * n}))
        .collect();
    let poll = |jobs: &[serde_json::Value], cx: &mut VisualTestContext| {
        let state = serde_json::json!({"jobs": jobs, "containers": {}});
        std::fs::write(b.dir.join("simulation.json"), state.to_string()).unwrap();
        b.ctrl.update(cx, |c, cx| c.refresh_status(cx));
        wait(cx);
        cx.run_until_parked();
    };
    // Only a job that this window started can run again.
    poll(&[], cx);
    let idle = b.ctrl.read_with(cx, |c, _| c.hosts.clone());
    for n in [4, 5] {
        let request = RunTaskRequest {
            host: "a".into(),
            cmd: format!("echo job-{n}"),
            label: format!("job {n}"),
            cwd: "~/work".into(),
            groups: vec![],
            bg: false,
            exclusive: false,
            locks: vec![],
            sync_local_dir: None,
            capture_changes: false,
            queue_priority: None,
            prefer_measured: false,
            forecast_choice: false,
        };
        b.ctrl.update(cx, |c, cx| {
            c.hosts = idle.clone();
            c.submit_run_task(request, None, cx);
        });
        wait(cx);
    }
    poll(&jobs, cx);
    b.ctrl.update(cx, |c, cx| {
        c.dock_tab = DockTab::History;
        c.toast = None;
        cx.notify();
    });
    b.view
        .update(cx, |v, cx| v.set_dashboard(Dashboard::Machines, cx));
    cx.run_until_parked();
    let first = cx.debug_bounds("history-row-0").unwrap().center();
    cx.simulate_event(ScrollEvent {
        position: first,
        delta: ScrollDelta::Pixels(point(px(0.), px(-127.))),
        ..Default::default()
    });
    cx.run_until_parked();
    // Below the center, the button of the next newer job comes here in a plain scroll area too.
    let at = cx.debug_bounds("history-rerun-5").unwrap().center() + point(px(0.), px(6.));
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
    let moved = newest.is_some();
    jobs.extend(newest);
    poll(&jobs, cx);
    b.ctrl.read_with(cx, |c, _| {
        assert_eq!(c.history[5 + usize::from(moved)].id, "j-5");
        assert_eq!(c.history.len(), jobs.len());
    });
    if moved {
        // The pointer is now over the button of another job.
        assert!(cx.debug_bounds("history-rerun-5").unwrap().contains(&at));
    }
    let log = b.ctrl.read_with(cx, |c, _| c.log.key.clone());
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    wait(cx);
    let requests = std::fs::read_to_string(recorded).unwrap();
    let again = requests.lines().nth(2).map(str::to_owned);
    if again.is_none() {
        b.ctrl.read_with(cx, |c, _| assert_eq!(c.log.key, log));
    }
    again
}

#[gpui_kit::test]
fn a_poll_without_news_keeps_a_click_on_run_again(cx: &mut TestAppContext) {
    let command = rerun_during_a_poll("click-same", None, cx).unwrap();
    assert!(command.contains("echo job-5"), "{command}");
}

#[gpui_kit::test]
fn a_new_job_during_a_click_does_not_run_another_job_again(cx: &mut TestAppContext) {
    let newest =
        serde_json::json!({"host": "a", "label": "newest", "id": "j-11", "started_at": 1010});
    assert_eq!(rerun_during_a_poll("click-new", Some(newest), cx), None);
}

#[gpui_kit::test]
fn a_taller_job_during_a_click_does_not_run_another_job_again(cx: &mut TestAppContext) {
    // A stopped job has a second line.
    let newest = serde_json::json!({"host": "a", "label": "newest", "id": "j-11", "started_at": 1010, "stopped_at": 1040});
    assert_eq!(rerun_during_a_poll("click-tall", Some(newest), cx), None);
}
