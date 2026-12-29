use super::*;
use crate::controller::DockTab;
use fleet_core::{Language, ThemePreference};
use std::fs;
use std::os::unix::fs::PermissionsExt;

pub(super) fn configure(bench: &Bench, cx: &mut VisualTestContext, script: PathBuf) {
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let catalog = bench.dir.join("hosts.json");
    let ssh = bench.dir.join("missing-ssh");
    bench.ctrl.update(cx, |c, _| {
        c.client = FleetClient::configured(
            Monitor::read_only(catalog.clone(), ssh.clone(), None),
            script,
            "/usr/bin:/bin".into(),
            vec![
                ("HOME".into(), bench.dir.display().to_string()),
                ("FLEET_CONFIG".into(), catalog.display().to_string()),
                ("FLEET_STATE_DIR".into(), bench.dir.display().to_string()),
                ("FLEET_SSH".into(), ssh.display().to_string()),
                (
                    "FLEET_RSYNC".into(),
                    bench.dir.join("missing-rsync").display().to_string(),
                ),
            ],
        );
        c.auto_refresh = false;
        c.updates.auto = false;
    });
}

pub(super) fn settle(
    bench: &Bench,
    cx: &mut VisualTestContext,
    ready: impl Fn(&FleetController) -> bool,
) {
    let end = Instant::now() + Duration::from_secs(8);
    loop {
        cx.run_until_parked();
        if bench
            .ctrl
            .read_with(cx, |c, _| !c.queue_state.loading && ready(c))
        {
            return;
        }
        assert!(Instant::now() < end, "queue did not settle");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[gpui_kit::test]
fn quitting_checks_only_this_apps_pending_launches_even_without_a_main_window(
    cx: &mut TestAppContext,
) {
    use std::{cell::RefCell, rc::Rc};

    let (b, cx) = Bench::new("quit-queue", cx);
    let answers = Rc::new(RefCell::new(Vec::new()));
    let collect = || {
        let results = answers.clone();
        move |_: &mut FleetController, confirmed, _: &mut gpui_kit::Context<FleetController>| {
            results.borrow_mut().push(confirmed);
        }
    };
    b.ctrl.update(cx, |c, cx| {
        c.hosts[0].jobs.push(Default::default());
        c.queue.push(fleet_core::QueueEntry {
            id: "q-aabbccdd00112233".into(),
            host: "a".into(),
            status: "waiting".into(),
            project: "catalog".into(),
            label: "terminal".into(),
            priority: "normal".into(),
            queued_at: 0,
            timeout_s: 600,
        });
        c.busy_action = true; // For example, stopping a job is not a launch.
        c.confirm_quit(|_, _, _| panic!("unrelated work"), cx, collect());
        c.busy_action = false;
        c.queue_state.pending = 2;
        c.set_main_window_open(false, cx);
        c.language = Language::Ru;
        c.theme_preference = ThemePreference::Dark;
        c.confirm_quit(
            |lang, theme, pending| {
                assert_eq!(
                    (lang, theme, pending.queued, pending.direct),
                    (Language::Ru, ThemePreference::Dark, 2, false)
                );
                false
            },
            cx,
            collect(),
        );
        c.confirm_quit(|_, _, _| panic!("duplicate prompt"), cx, collect());
        c.quit_for_update(|| panic!("must not confirm the update"), cx);
        assert!(!c.updates.applying);
        assert!(
            c.updates
                .error
                .as_deref()
                .unwrap()
                .contains("диалог выхода")
        );
    });
    assert_eq!(*answers.borrow(), [true, false]);
    cx.run_until_parked();
    assert_eq!(*answers.borrow(), [true, false, false]);
    b.ctrl.update(cx, |c, cx| {
        assert_eq!(c.queue_state.pending, 2);
        assert_eq!(c.queue[0].label, "terminal");
        assert_eq!(c.hosts[0].jobs.len(), 1);
        c.queue.clear(); // A missing snapshot must not suppress the prompt.
        c.language = Language::En;
        c.theme_preference = ThemePreference::Light;
        c.confirm_quit(
            |lang, theme, pending| {
                assert_eq!(
                    (lang, theme, pending.queued, pending.direct),
                    (Language::En, ThemePreference::Light, 2, false)
                );
                true
            },
            cx,
            collect(),
        );
    });
    cx.run_until_parked();
    assert_eq!(*answers.borrow(), [true, false, false, true]);
}

#[gpui_kit::test]
fn quitting_during_a_direct_copy_asks_before_the_command_is_sent(cx: &mut TestAppContext) {
    let (b, cx) = Bench::new("quit-sync", cx);
    let script = b.dir.join("fleet");
    fs::write(
        &script,
        r#"#!/bin/sh
cd "$HOME" || exit 1
echo "$1" >> calls
while [ -f hosts.json ] && [ ! -f release ]; do sleep 0.02; done
echo '{"ok":false,"error":"sync failed"}'
exit 1
"#,
    )
    .unwrap();
    configure(&b, cx, script);
    b.ctrl.update(cx, |c, cx| {
        let mut req = queue_request();
        req.queue_priority = None;
        req.sync_local_dir = Some(b.dir.display().to_string());
        req.cwd = "~/catalog".into();
        c.submit_run_task(req, None, cx);
    });
    settle(&b, cx, |c| {
        c.map.launching() && b.dir.join("calls").exists()
    });
    b.ctrl.update(cx, |c, cx| {
        c.confirm_quit(
            |_, _, pending| {
                assert!(pending.direct);
                assert_eq!(pending.queued, 0);
                false
            },
            cx,
            |_, confirmed, _| assert!(!confirmed),
        );
    });
    cx.run_until_parked();
    fs::write(b.dir.join("release"), "").unwrap();
    settle(&b, cx, |c| !c.map.launching());
    assert_eq!(fs::read_to_string(b.dir.join("calls")).unwrap(), "sync\n");
    b.ctrl.update(cx, |c, cx| {
        c.confirm_quit(
            |_, _, _| panic!("the launch has finished"),
            cx,
            |_, confirmed, _| assert!(confirmed),
        );
    });
}

#[gpui_kit::test]
fn a_busy_worker_accepts_a_ticket_and_cancellation_does_not_close_a_new_sheet(
    cx: &mut TestAppContext,
) {
    let (bench, cx) = Bench::new("queue-click", cx);
    let script = bench.dir.join("fleet");
    let ticket = "q-aabbccdd00112233";
    fs::create_dir(bench.dir.join("queue")).unwrap();
    fs::write(bench.dir.join("queue").join(format!("{ticket}.json")), "").unwrap();
    fs::write(&script, r#"#!/bin/sh
cd "$HOME" || exit 1
case "$1 $2" in
  'queue --json')
    echo '{"ok":true,"queue":[{"id":"q-aabbccdd00112233","host":"a","label":"build","project":"catalog","status":"waiting","priority":"high","queued_at":123,"timeout_s":600}]}'
    ;;
  'queue cancel')
    [ "$3" = q-aabbccdd00112233 ] || exit 2
    mv "queue/$3.json" cancelled || exit 2
    echo '{"ok":true,"id":"q-aabbccdd00112233","status":"cancelled"}'
    ;;
  'run --host')
    [ "$FLEET_APP_QUEUE_PARENT" = "$PPID" ] || exit 3
    printf '%s\n' "$@" > request
    while [ ! -e cancelled ] && [ -d queue ]; do sleep 0.02; done
    echo '{"ok":false,"stage":"queue","status":"cancelled","queue_id":"q-aabbccdd00112233"}'
    exit 130
    ;;
  *) exit 2 ;;
esac
"#).unwrap();
    configure(&bench, cx, script);
    bench.ctrl.update(cx, |c, cx| {
        c.hosts[0].starting_jobs = c.hosts[0].effective_max_jobs();
        c.hosts[0].state = fleet_core::HostState::Busy;
        c.open_run_task_modal(Some("a".into()), cx);
    });
    cx.run_until_parked();
    bench.view.update_in(cx, |v, w, cx| {
        v.run_form
            .cmd_input
            .update(cx, |input, cx| input.set_value("cargo test", w, cx));
        assert!(!v.run_form.can_submit(v.controller.read(cx), cx));
    });
    for lang in [Language::En, Language::Ru] {
        for theme in [ThemePreference::Light, ThemePreference::Dark] {
            bench.ctrl.update(cx, |c, cx| {
                c.theme_preference = theme;
                c.language = lang;
                cx.notify();
            });
            cx.run_until_parked();
            let option = cx.debug_bounds("run-priority-3").unwrap();
            assert!(option.right() < px(1160.));
        }
    }
    let priority = cx.debug_bounds("run-priority-3").unwrap().center();
    cx.simulate_click(priority, Modifiers::default());
    cx.run_until_parked();
    bench.view.update_in(cx, |v, w, cx| {
        assert!(v.run_form.can_submit(v.controller.read(cx), cx));
        v.submit_run_form(w, cx);
    });
    settle(&bench, cx, |c| {
        bench.dir.join("request").exists() && !c.queue.is_empty()
    });
    bench.ctrl.read_with(cx, |c, _| {
        assert_eq!(c.dock_tab, DockTab::Queue);
        assert!(c.active_modal == ActiveModal::None);
        assert!(!c.busy_action);
    });
    let cancel = cx
        .debug_bounds("cancel-q-aabbccdd00112233")
        .unwrap()
        .center();
    cx.simulate_click(cancel, Modifiers::default());
    bench
        .ctrl
        .update(cx, |c, cx| c.open_run_task_modal(None, cx));
    settle(&bench, cx, |c| {
        c.queue_state.pending == 0 && c.queue_state.cancelling.is_none()
    });
    assert!(
        fs::read_to_string(bench.dir.join("request"))
            .unwrap()
            .contains("--queue\n--priority\nhigh\n")
    );
    bench.ctrl.read_with(cx, |c, _| {
        assert!(c.queue.is_empty());
        assert!(c.queue_state.failures.is_empty());
        assert!(!c.toast.as_ref().unwrap().is_error);
        assert!(c.active_modal == ActiveModal::RunTask);
    });
    bench
        .view
        .read_with(cx, |v, _| assert_eq!(v.run_form.queue_priority, None));
}

fn queue_request() -> RunTaskRequest {
    RunTaskRequest {
        host: "a".into(),
        groups: vec![],
        cmd: "echo test".into(),
        label: "build".into(),
        cwd: String::new(),
        bg: false,
        exclusive: false,
        locks: vec![],
        sync_local_dir: None,
        capture_changes: false,
        queue_priority: Some("high".into()),
        prefer_measured: false,
        forecast_choice: false,
    }
}

#[gpui_kit::test]
fn an_expiry_survives_a_late_cancel_reply_and_a_new_draft(cx: &mut TestAppContext) {
    let (b, cx) = Bench::new("queue-late-cancel", cx);
    let script = b.dir.join("fleet");
    fs::create_dir(b.dir.join("queue")).unwrap();
    fs::write(b.dir.join("queue/q-aabbccdd00112233.json"), "").unwrap();
    // The local client first sees the timeout. Let the cancellation fail only
    // after the UI has handled it and the operator has opened another form.
    fs::write(&script, r#"#!/bin/sh
cd "$HOME" || exit 1
await_file() {
  count=0
  until [ -e "$1" ]; do
    count=$((count+1))
    [ "$count" -lt 600 ] && [ -d queue ] || exit 22
    sleep 0.02
  done
}
case "$1 $2" in
  'queue --json')
    echo '{"ok":true,"queue":[{"id":"q-aabbccdd00112233","host":"a","label":"build","project":"catalog","status":"waiting","priority":"high","queued_at":123,"timeout_s":600}]}'
    ;;
  'run --host')
    echo run >> requests
    await_file expire
    mv queue/q-aabbccdd00112233.json expired || exit 3
    echo '{"ok":false,"stage":"queue","status":"busy","queue_status":"timeout","queue_id":"q-aabbccdd00112233","last_refusal":"slots full"}'
    exit 75
    ;;
  'queue cancel')
    [ "$3" = q-aabbccdd00112233 ] || exit 5
    touch cancel_started
    await_file finish_cancel
    echo '{"ok":false,"error":"No such local queue entry"}'
    exit 1
    ;;
  *) exit 2 ;;
esac
"#).unwrap();
    configure(&b, cx, script);
    b.ctrl.update(cx, |c, cx| {
        c.set_main_window_open(true, cx);
        c.submit_run_task(queue_request(), None, cx);
    });
    settle(&b, cx, |c| {
        c.queue.len() == 1 && b.dir.join("requests").exists()
    });
    let pos = cx
        .debug_bounds("cancel-q-aabbccdd00112233")
        .unwrap()
        .center();
    cx.simulate_click(pos, Modifiers::default());
    b.eventually(cx, |b| b.dir.join("cancel_started").exists());
    b.ctrl
        .update(cx, |c, cx| c.open_run_task_modal(Some("b".into()), cx));
    cx.run_until_parked();
    b.view.update_in(cx, |v, w, cx| {
        v.run_form
            .cmd_input
            .update(cx, |input, cx| input.set_value("draft B", w, cx));
    });
    fs::write(b.dir.join("expire"), "").unwrap();
    settle(&b, cx, |c| c.queue_state.pending == 0);
    b.ctrl.read_with(cx, |c, _| {
        assert!(c.queue_state.cancelling.is_some());
        assert_eq!(c.queue_state.failures.len(), 1);
    });
    fs::write(b.dir.join("finish_cancel"), "").unwrap();
    settle(&b, cx, |c| c.queue_state.cancelling.is_none());
    b.ctrl.read_with(cx, |c, _| {
        assert_eq!(c.active_modal, ActiveModal::RunTask);
        assert!(c.queue.is_empty());
        assert_eq!(c.queue_state.failures.len(), 1);
        let failure = &c.queue_state.failures[0];
        assert!(failure.title(c).contains("q-aabbccdd00112233"));
        assert!(failure.message(Language::En).contains("Queue wait expired"));
        assert!(
            failure
                .message(Language::Ru)
                .contains("Время ожидания истекло")
        );
        assert!(failure.message(c.language).contains("slots full"));
        assert_eq!(c.toast.as_ref().unwrap().text, failure.message(c.language));
    });
    b.view.read_with(cx, |v, cx| {
        assert_eq!(v.run_form.cmd_input.read(cx).value().to_string(), "draft B");
        assert!(v.run_form.queue_priority.is_none());
    });
    assert_eq!(fs::read_to_string(b.dir.join("requests")).unwrap(), "run\n");
}

#[gpui_kit::test]
fn queued_failures_remain_until_dismissed_even_after_the_window_reopens(cx: &mut TestAppContext) {
    let (b, cx) = Bench::new("queue-hidden", cx);
    let script = b.dir.join("fleet");
    fs::write(&script,r#"#!/bin/sh
cd "$HOME" || exit 1
case "$1 $2" in
  'run --host')
    if [ ! -e expired ]; then
        touch expired
        echo '{"ok":false,"stage":"queue","status":"busy","queue_status":"timeout","queue_id":"q-aabbccdd00112233"}'
        exit 75
    elif [ ! -e copied ]; then
        touch copied
        echo '{"ok":false,"stage":"sync","queue_id":"q-1111111111111111","error":"rsync failed"}'
        exit 1
    else
        echo '{"ok":false,"stage":"launch","queue_id":"q-2222222222222222","host":"a","job_id":"test-836","unconfirmed":true}'
        exit 1
    fi
    ;;
  *) exit 2 ;;
esac
"#).unwrap();
    configure(&b, cx, script);
    for _ in 0..3 {
        b.ctrl.update(cx, |c, cx| {
            c.set_main_window_open(true, cx);
            c.submit_run_task(queue_request(), None, cx);
            c.set_main_window_open(false, cx);
        });
        settle(&b, cx, |c| c.queue_state.pending == 0);
    }
    b.ctrl.update(cx, |c, cx| {
        // Simulate transient notifications disappearing while the window was closed.
        c.toast = None;
        c.set_main_window_open(true, cx);
        c.set_dock_tab(DockTab::Queue, cx);
    });
    settle(&b, cx, |_| true);
    b.ctrl.read_with(cx, |c, _| {
        assert!(c.queue.is_empty());
        let failures = &c.queue_state.failures;
        assert_eq!(failures.len(), 3);
        assert!(
            failures[0]
                .message(Language::Ru)
                .contains("Время ожидания истекло")
        );
        assert!(failures[1].message(Language::En).contains("rsync failed"));
        for lang in [Language::En, Language::Ru] {
            assert!(
                failures[2]
                    .message(lang)
                    .contains("fleet wait a test-836 --json")
            );
        }
    });
    for lang in [Language::En, Language::Ru] {
        for theme in [ThemePreference::Light, ThemePreference::Dark] {
            b.ctrl.update(cx, |c, cx| {
                c.theme_preference = theme;
                c.language = lang;
                cx.notify();
            });
            cx.run_until_parked();
            let button = cx.debug_bounds("dismiss-queue-failure-3").unwrap();
            assert!(button.right() < px(1160.));
        }
    }
    let pos = cx.debug_bounds("dismiss-queue-failure-3").unwrap().center();
    cx.simulate_click(pos, Modifiers::default());
    cx.run_until_parked();
    b.ctrl.read_with(cx, |c, _| {
        let failures = &c.queue_state.failures;
        assert_eq!(failures.len(), 2);
        assert!(failures[0].title(c).contains("q-aabbccdd00112233"));
        assert!(failures[1].title(c).contains("q-1111111111111111"));
    });
}

#[gpui_kit::test]
fn restored_requests_require_a_fresh_command_and_keep_the_deadline(cx: &mut TestAppContext) {
    use fleet_core::settings::drafts::{self, QueueDraft};
    let (b, cx) = Bench::new("queue-drafts", cx);
    let script = b.dir.join("fleet");
    fs::write(
        &script,
        r#"#!/bin/sh
cd "$HOME" || exit 1
case "$1 $2" in
  'queue --json')
    [ "$FLEET_APP_QUEUE_PROBE" = 1 ] || exit 2
    echo '{"ok":true,"drafts":1,"queue":[]}' ;;
  'run --host')
    [ -n "$FLEET_APP_QUEUE_RESTORE" ] || exit 3
    [ "$FLEET_APP_QUEUE_ID" != q-aabbccdd00112233 ] || exit 4
    printf '%s\n' "$@" > request
    echo '[]' > hosts.queue-drafts.json
    echo '{"ok":true,"host":"a","job_id":"demo-1"}' ;;
  *) exit 5 ;;
esac
"#,
    )
    .unwrap();
    configure(&b, cx, script);
    let mut request = queue_request();
    request.forecast_choice = true;
    let mut draft = QueueDraft::pending(&request).unwrap();
    draft.id = "q-aabbccdd00112233".into();
    draft.expires_at = fleet_core::monitor::timestamp() as u64 + 240;
    let catalog = b.dir.join("hosts.json");
    drafts::insert(&catalog, draft.clone()).unwrap();
    b.view.update_in(cx, |v, w, cx| {
        v.run_form
            .cmd_input
            .update(cx, |i, cx| i.set_value("previous command", w, cx));
    });
    b.ctrl.update(cx, |c, cx| {
        // The fixture sets reachable but leaves the deserialized worker state offline.
        // With an eligible target, only the missing command should block this form.
        c.hosts[0].state = fleet_core::HostState::Idle;
        c.open_queue(cx);
    });
    settle(&b, cx, |c| c.queue_state.drafts.len() == 1);
    let review = "review-q-aabbccdd00112233";
    for lang in [Language::En, Language::Ru] {
        for theme in [ThemePreference::Light, ThemePreference::Dark] {
            b.ctrl.update(cx, |c, cx| {
                c.language = lang;
                c.theme_preference = theme;
                cx.notify();
            });
            cx.run_until_parked();
            let button = cx.debug_bounds(review).unwrap();
            assert!(button.right() < px(1160.) && button.bottom() < px(800.));
            cx.simulate_click(button.center(), Modifiers::default());
            cx.run_until_parked();
            b.view.update_in(cx, |v, w, cx| {
                assert_eq!(v.controller.read(cx).active_modal, ActiveModal::RunTask);
                let req = v.run_form.build_request(cx);
                assert!(req.cmd.is_empty());
                assert_eq!(req.host, "a");
                assert!(req.forecast_choice);
                assert!(!req.cli_preview().contains("--forecast-choice="));
                assert_eq!(req.queue_priority.as_deref(), Some("high"));
                assert!(!v.run_form.can_submit(v.controller.read(cx), cx));
                v.submit_run_form(w, cx);
            });
            b.ctrl.update(cx, |c, cx| c.close_modal(cx));
            cx.run_until_parked();
        }
    }
    assert!(drafts::load(&catalog).unwrap() == [draft]);
    assert!(!b.dir.join("request").exists());
    let button = cx.debug_bounds(review).unwrap().center();
    cx.simulate_click(button, Modifiers::default());
    cx.run_until_parked();
    b.view.update_in(cx, |v, w, cx| {
        v.run_form
            .cmd_input
            .update(cx, |i, cx| i.set_value("cargo test", w, cx));
        assert!(v.run_form.can_submit(v.controller.read(cx), cx));
        v.submit_run_form(w, cx);
        v.submit_run_form(w, cx);
        assert_eq!(v.controller.read(cx).queue_state.pending, 1);
    });
    settle(&b, cx, |c| c.queue_state.pending == 0);
    let text = fs::read_to_string(b.dir.join("request")).unwrap();
    assert!(text.lines().any(|arg| arg == "--forecast-choice"));
    assert!(text.contains("--host\na\n") && !text.contains("--forecast-choice="));
    assert!(text.contains("--queue\n--priority\nhigh\n") && text.ends_with("--\ncargo test\n"));
    let wait = text
        .split_once("--wait-lock\n")
        .unwrap()
        .1
        .lines()
        .next()
        .unwrap()
        .parse::<u64>()
        .unwrap();
    assert!((1..=240).contains(&wait));
    assert!(drafts::load(&catalog).unwrap().is_empty());
}

#[gpui_kit::test]
fn unsupported_cli_keeps_drafts_and_does_not_cancel_or_launch(cx: &mut TestAppContext) {
    use fleet_core::settings::drafts::{self, QueueDraft};
    let (b, cx) = Bench::new("queue-legacy", cx);
    let script = b.dir.join("fleet");
    fs::write(
        &script,
        r#"#!/bin/sh
cd "$HOME" || exit 1
if [ "$1 $2" = "queue --json" ]; then
    echo '{"ok":true,"queue":[]}'
    exit 0
fi
echo "$1" >> modified
exit 1
"#,
    )
    .unwrap();
    configure(&b, cx, script);
    let mut draft = QueueDraft::pending(&queue_request()).unwrap();
    draft.expires_at = fleet_core::monitor::timestamp() as u64 + 120;
    let catalog = b.dir.join("hosts.json");
    drafts::insert(&catalog, draft.clone()).unwrap();
    b.ctrl.update(cx, |c, cx| {
        c.load_drafts();
        c.save_and_quit(cx);
        c.submit_run_task(queue_request(), None, cx);
        assert_eq!(c.queue_state.pending, 0);
    });
    settle(&b, cx, |c| !c.queue_state.confirming_quit);
    b.ctrl.update(cx, |c, cx| {
        assert_eq!(c.dock_tab, DockTab::Queue);
        assert!(c.toast.as_ref().unwrap().is_error);
        c.submit_run_task_inner(queue_request(), None, None, Some(&draft), cx);
    });
    settle(&b, cx, |c| c.queue_state.pending == 0);
    assert!(!b.dir.join("modified").exists());
    assert!(drafts::load(&catalog).unwrap() == [draft]);
    b.ctrl
        .read_with(cx, |c, _| assert_eq!(c.queue_state.failures.len(), 1));
}
