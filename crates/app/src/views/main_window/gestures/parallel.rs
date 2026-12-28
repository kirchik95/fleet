use super::queue::{configure, settle};
use super::*;
use fleet_core::{Language, ParallelState, ThemePreference};
use std::fs;

fn click(cx: &mut VisualTestContext, id: &'static str) {
    let point = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("missing {id}"))
        .center();
    cx.simulate_click(point, Modifiers::default());
    cx.run_until_parked();
}

#[gpui_kit::test]
fn elapsed_time_stays_visible_when_the_estimate_expires_or_polling_stops(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("job-progress", cx);
    cx.simulate_resize(size(px(920.), px(620.)));
    bench.view.update(cx, |v, cx| {
        v.dashboard = Dashboard::Machines;
        cx.notify();
    });
    bench.ctrl.update(cx, |c, cx| {
        c.hosts = serde_json::from_str(include_str!("../../../screenshots/workers.json")).unwrap();
        c.selected_host = c.hosts[0].name.clone();
        crate::screenshots::forecast_history(&mut c.hosts[0]);
        c.mark_demo_snapshot_fresh();
        cx.notify();
    });
    for lang in [Language::En, Language::Ru] {
        for theme in [ThemePreference::Light, ThemePreference::Dark] {
            bench.ctrl.update(cx, |c, cx| {
                c.language = lang;
                c.theme_preference = theme;
                cx.notify();
            });
            cx.run_until_parked();
            let bar = cx.debug_bounds("job-time-bar").unwrap();
            assert!(bar.size.width > px(0.) && bar.right() <= px(920.));
            assert!(bar.bottom() <= px(620.));
        }
    }
    for (refresh, seconds, error) in [
        (false, 138, None),
        (true, 138, Some("offline".to_owned())),
        (true, 172, None),
        (true, 173, None),
    ] {
        bench.ctrl.update(cx, |c, cx| {
            c.auto_refresh = refresh;
            c.hosts[0].jobs[0].elapsed_s = seconds;
            c.last_error = error;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("job-progress").is_some());
        assert!(cx.debug_bounds("job-time-bar").is_none());
    }
}

#[gpui_kit::test]
fn closing_the_sheet_does_not_hide_a_launch_refusal(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("parallel-refusal", cx);
    let script = bench.dir.join("fleet");
    fs::write(
        &script,
        r#"#!/bin/sh
echo '{"ok":false,"stage":"select","error":"private argument"}'
exit 1
"#,
    )
    .unwrap();
    configure(&bench, cx, script);
    bench.ctrl.update(cx, |c, cx| {
        c.open_parallel(cx);
        c.parallel.preview = Some((
            fleet_core::ParallelRequest {
                project: bench.dir.display().to_string(),
                command: "cargo test --test".into(),
                targets: vec!["checkout".into()],
            },
            Vec::new(),
        ));
        c.launch_parallel(cx);
        c.close_modal(cx);
    });
    settle(&bench, cx, |c| !c.parallel.busy);
    bench.ctrl.read_with(cx, |c, _| {
        assert!(c.parallel.rows.is_empty());
        let toast = c.toast.as_ref().unwrap();
        assert!(toast.is_error);
        assert_eq!(Some(&toast.text), c.parallel.error.as_ref());
        assert!(!toast.text.contains("private"));
    });
}

#[gpui_kit::test]
fn parallel_tests_preview_before_launch_and_retain_job_ids_after_closing(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("parallel-tests", cx);
    let script = bench.dir.join("fleet");
    fs::write(&script, r#"#!/bin/sh
[ "$1 $2 $3" = "test --bg --json" ] || exit 2
[ "$(pwd -P)" = "$(cd "$HOME" && pwd -P)" ] || exit 3
if [ "$4" = "--dry-run" ]; then
  echo preview >> "$HOME/events"
  echo '{"ok":true,"dry_run":true,"bg":true,"targets":[{"target":"checkout","host":"a","ok":true},{"target":"payments","host":"b","ok":true}]}'
else
  echo launch >> "$HOME/events"
  printf '%s\n' "$@" > "$HOME/args"
  echo '{"ok":false,"bg":true,"targets":[{"target":"checkout","host":"b","job_id":"test-1","ok":true},{"target":"payments","host":"a","job_id":"test-2","unconfirmed":true,"ok":false}]}'
  exit 1
fi
"#).unwrap();
    configure(&bench, cx, script);
    cx.run_until_parked();
    click(cx, "titlebar-tests");
    bench.view.update_in(cx, |v, w, cx| {
        let project = bench.dir.display().to_string();
        for (input, value) in [
            (&v.parallel_form.project, project.as_str()),
            (
                &v.parallel_form.command,
                "cargo test -p 'web portal' --test",
            ),
            (&v.parallel_form.targets, "checkout, payments"),
        ] {
            input.update(cx, |state, cx| state.set_value(value.to_owned(), w, cx));
        }
    });
    cx.run_until_parked();
    for lang in [Language::En, Language::Ru] {
        for theme in [ThemePreference::Light, ThemePreference::Dark] {
            bench.ctrl.update(cx, |c, cx| {
                c.language = lang;
                c.theme_preference = theme;
                cx.notify();
            });
            cx.simulate_resize(size(px(920.), px(620.)));
            cx.run_until_parked();
            assert!(cx.debug_bounds("titlebar-run-btn").unwrap().right() <= px(920.));
            assert!(cx.debug_bounds("parallel-preview").unwrap().bottom() <= px(620.));
        }
    }
    bench.ctrl.update(cx, |c, cx| c.launch_parallel(cx));
    assert!(!bench.dir.join("events").exists());
    click(cx, "parallel-preview");
    settle(&bench, cx, |c| !c.parallel.busy);
    assert!(cx.debug_bounds("parallel-progress").is_none());
    assert!(cx.debug_bounds("tests-progress").is_none());
    bench.ctrl.read_with(cx, |c, _| {
        let (_, plan) = c.parallel.preview.as_ref().unwrap();
        assert_eq!(plan[0].host, "a");
        assert_eq!(plan[1].host, "b");
    });
    click(cx, "parallel-launch");
    bench.ctrl.update(cx, |c, cx| {
        c.launch_parallel(cx);
        c.close_modal(cx);
    });
    settle(&bench, cx, |c| !c.parallel.busy);
    assert_eq!(
        fs::read_to_string(bench.dir.join("events")).unwrap(),
        "preview\nlaunch\n"
    );
    assert_eq!(
        fs::read_to_string(bench.dir.join("args")).unwrap(),
        "test\n--bg\n--json\n--target=checkout\n--target=payments\n--\ncargo\ntest\n-p\nweb portal\n--test\n"
    );
    bench.ctrl.read_with(cx, |c, _| {
        assert_eq!(c.active_modal, ActiveModal::None);
        assert!(c.parallel.preview.is_none());
        let rows = &c.parallel.rows;
        assert_eq!(rows[0].host, "b");
        assert_eq!(rows[0].job_id.as_deref(), Some("test-1"));
        assert_eq!(rows[1].host, "a");
        assert_eq!(rows[1].job_id.as_deref(), Some("test-2"));
        assert_eq!(rows[1].state, ParallelState::Unknown);
    });
    assert!(cx.debug_bounds("tests-progress").is_some());
    click(cx, "titlebar-tests");
    assert!(cx.debug_bounds("parallel-progress").is_some());
    assert!(cx.debug_bounds("parallel-new").is_some());
}

#[gpui_kit::test]
fn parallel_retry_previews_only_failed_targets_and_keeps_other_results(cx: &mut TestAppContext) {
    use fleet_core::{ParallelRequest, ParallelTarget};
    let (bench, cx) = Bench::new("parallel-retry", cx);
    let script = bench.dir.join("fleet");
    fs::write(&script, r#"#!/bin/sh
[ "$1 $2 $3" = "test --bg --json" ] || exit 2
if [ "$4" = "--dry-run" ]; then
  echo preview >> "$HOME/events"
  echo '{"ok":true,"dry_run":true,"bg":true,"targets":[{"target":"orders","host":"a","ok":true}]}'
elif [ ! -f "$HOME/refused" ]; then
  echo refused > "$HOME/refused"
  echo '{"ok":false,"stage":"select","error":"No jobs started"}'
  exit 1
else
  echo launch >> "$HOME/events"
  printf '%s\n' "$@" > "$HOME/args"
  echo '{"ok":true,"bg":true,"targets":[{"target":"orders","host":"d","job_id":"retry-1","ok":true}]}'
fi
"#).unwrap();
    configure(&bench, cx, script);
    cx.run_until_parked();
    click(cx, "titlebar-tests");
    bench.ctrl.update(cx, |c, cx| {
        c.parallel.rows = [
            ("checkout", "a", ParallelState::Passed),
            ("orders", "b", ParallelState::Failed(1)),
            ("payments", "c", ParallelState::Unknown),
        ]
        .into_iter()
        .map(|(name, host, state)| ParallelTarget {
            target: name.into(),
            host: host.into(),
            job_id: Some(format!("old-{name}")),
            error: None,
            state,
        })
        .collect();
        c.parallel.request = Some(ParallelRequest {
            project: bench.dir.display().to_string(),
            command: "cargo test --test".into(),
            targets: c.parallel.rows.iter().map(|r| r.target.clone()).collect(),
        });
        cx.notify();
    });
    cx.simulate_resize(size(px(920.), px(620.)));
    for lang in [Language::En, Language::Ru] {
        for theme in [ThemePreference::Light, ThemePreference::Dark] {
            bench.ctrl.update(cx, |c, cx| {
                c.language = lang;
                c.theme_preference = theme;
                cx.notify();
            });
            cx.run_until_parked();
            let badge = cx.debug_bounds("tests-progress").unwrap();
            let run = cx.debug_bounds("titlebar-run-btn").unwrap();
            assert!(badge.right() <= run.origin.x && run.right() <= px(920.));
            let progress = cx.debug_bounds("parallel-progress").unwrap();
            assert!(progress.size.width > px(0.) && progress.right() <= px(920.));
            let button = cx.debug_bounds("parallel-retry").unwrap();
            assert!(button.bottom() <= px(620.));
            assert!(button.right() <= cx.debug_bounds("parallel-new").unwrap().origin.x);
        }
    }
    click(cx, "parallel-retry");
    settle(&bench, cx, |c| !c.parallel.busy);
    bench.ctrl.read_with(cx, |c, _| {
        let (request, _) = c.parallel.preview.as_ref().unwrap();
        assert_eq!(request.targets, ["orders"]);
    });
    click(cx, "parallel-cancel");
    assert_eq!(
        fs::read_to_string(bench.dir.join("events")).unwrap(),
        "preview\n"
    );
    click(cx, "parallel-retry");
    settle(&bench, cx, |c| !c.parallel.busy);
    click(cx, "parallel-launch");
    settle(&bench, cx, |c| !c.parallel.busy);
    bench.ctrl.read_with(cx, |c, _| {
        assert!(c.parallel.error.is_some());
        assert!(c.parallel.preview.is_none());
        assert_eq!(c.parallel.rows[1].state, ParallelState::Failed(1));
        assert_eq!(c.parallel.rows[1].job_id.as_deref(), Some("old-orders"));
    });
    click(cx, "parallel-retry");
    settle(&bench, cx, |c| !c.parallel.busy);
    click(cx, "parallel-launch");
    bench.ctrl.update(cx, |c, cx| c.launch_parallel(cx));
    settle(&bench, cx, |c| !c.parallel.busy);
    assert_eq!(
        fs::read_to_string(bench.dir.join("events")).unwrap(),
        "preview\npreview\npreview\nlaunch\n"
    );
    assert_eq!(
        fs::read_to_string(bench.dir.join("args")).unwrap(),
        "test\n--bg\n--json\n--target=orders\n--\ncargo\ntest\n--test\n"
    );
    bench.ctrl.read_with(cx, |c, _| {
        let rows = &c.parallel.rows;
        assert_eq!(rows[0].state, ParallelState::Passed);
        assert_eq!(rows[0].job_id.as_deref(), Some("old-checkout"));
        assert_eq!(rows[1].host, "d");
        assert_eq!(rows[1].job_id.as_deref(), Some("retry-1"));
        assert_eq!(rows[2].job_id.as_deref(), Some("old-payments"));
        assert_eq!(rows[2].state, ParallelState::Unknown);
        assert!(c.parallel.retry_request().is_none());
    });
}
