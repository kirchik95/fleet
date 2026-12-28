use super::*;
use fleet_core::{Language, ThemePreference};
use std::fs;

fn click(cx: &mut VisualTestContext, id: &'static str) {
    let point = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("missing {id}"))
        .center();
    cx.simulate_click(point, Modifiers::default());
    cx.run_until_parked();
}

fn checked(bench: &Bench, cx: &mut VisualTestContext) -> Option<String> {
    bench.view.read_with(cx, |view, cx| {
        let request = view.run_form.build_request(cx);
        assert_eq!(request.host, "auto");
        view.run_form.checked_host(&request).map(str::to_owned)
    })
}

#[gpui_kit::test]
fn checking_auto_is_explicit_and_never_pins_the_worker(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("check-worker", cx);
    let script = bench.dir.join("fleet");
    fs::write(&script, r#"#!/bin/sh
cd "$HOME" || exit 1
echo "$1 $2" >> calls
[ "$1" = run ] && [ "$2" = --dry-run ] || exit 1
while [ -f hosts.json ] && [ ! -f release ]; do sleep 0.02; done
echo '{"ok":true,"dry_run":true,"host":"b","pick_details":{"candidates":[{"host":"b","outcome":{"eligible":{"score":1.5,"group":0,"used":0,"max":2,"load":0.2,"cores":4,"affinity":true,"images_ready":false}}},{"host":"a","outcome":{"rejected":"reserved"}}]}}'
"#).unwrap();
    queue::configure(&bench, cx, script);
    bench
        .ctrl
        .update(cx, |c, cx| c.open_run_task_modal(None, cx));
    cx.run_until_parked();
    bench.view.update_in(cx, |v, w, cx| {
        v.run_form
            .cmd_input
            .update(cx, |i, cx| i.set_value("original", w, cx));
    });
    cx.run_until_parked();
    let calls = bench.dir.join("calls");
    assert!(!calls.exists());
    click(cx, "toggle-worker-reasons");
    bench.eventually(cx, |_| calls.exists());
    bench.view.update_in(cx, |v, w, cx| {
        v.run_form
            .cmd_input
            .update(cx, |i, cx| i.set_value("revised", w, cx));
    });
    cx.run_until_parked();
    fs::write(bench.dir.join("release"), "").unwrap();
    click(cx, "toggle-worker-reasons");
    let end = Instant::now() + Duration::from_secs(5);
    while checked(&bench, cx).is_none() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
        cx.run_until_parked();
    }
    for language in [Language::En, Language::Ru] {
        for theme in [ThemePreference::Dark, ThemePreference::Light] {
            bench.ctrl.update(cx, |c, cx| {
                c.language = language;
                c.theme_preference = theme;
                assert!(!c.busy_action);
                cx.notify();
            });
            cx.run_until_parked();
            assert_eq!(checked(&bench, cx).as_deref(), Some("b"));
            let bounds = cx.debug_bounds("check-worker-again").unwrap();
            assert!(bounds.right() < px(1160.) && bounds.bottom() < px(800.));
        }
    }
    bench.ctrl.update(cx, |c, cx| {
        c.hosts[1].ssh = "replacement".into();
        cx.notify();
    });
    cx.run_until_parked();
    assert!(checked(&bench, cx).is_none());
    assert_eq!(
        fs::read_to_string(calls).unwrap(),
        "run --dry-run\nrun --dry-run\n"
    );
}
