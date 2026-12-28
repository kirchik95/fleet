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
    click(cx, "titlebar-tests");
    assert!(cx.debug_bounds("parallel-new").is_some());
}
