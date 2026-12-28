use super::*;
use fleet_core::{Language, ThemePreference, settings::templates};

fn click(cx: &mut VisualTestContext, id: &'static str) {
    let point = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("missing {id}"))
        .center();
    cx.simulate_click(point, Modifiers::default());
    cx.run_until_parked();
}

fn prepare(bench: &Bench, cx: &mut VisualTestContext) {
    bench
        .ctrl
        .update(cx, |c, cx| c.open_run_task_modal(Some("b".into()), cx));
    cx.run_until_parked();
    bench.view.update_in(cx, |v, w, cx| {
        v.run_form
            .label_input
            .update(cx, |i, cx| i.set_value("Build", w, cx));
        v.run_form
            .cmd_input
            .update(cx, |i, cx| i.set_value("cargo test", w, cx));
        v.run_form.exclusive = true;
        v.run_form.bg_in_rex = false;
    });
    cx.run_until_parked();
    click(cx, "open-templates");
    bench.view.update_in(cx, |v, w, cx| {
        assert!(!v.run_form.can_submit(v.controller.read(cx), cx));
        v.submit_run_form(w, cx);
        assert!(!v.controller.read(cx).busy_action);
    });
}

#[gpui_kit::test]
fn demo_templates_neither_save_commands_by_default_nor_touch_disk(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("demo-templates", cx);
    let path = bench.dir.join("hosts.templates.json");
    std::fs::write(&path, "keep this file").unwrap();
    prepare(&bench, cx);
    click(cx, "template-save");
    for lang in [Language::En, Language::Ru] {
        for theme in [ThemePreference::Light, ThemePreference::Dark] {
            bench.ctrl.update(cx, |c, cx| {
                c.theme_preference = theme;
                c.language = lang;
                cx.notify();
            });
            cx.run_until_parked();
            let button = cx.debug_bounds("template-delete-0").unwrap();
            assert!(button.right() < px(1160.) && button.bottom() < px(800.));
        }
    }
    click(cx, "template-delete-0");
    click(cx, "template-use-0"); // Cancel deletion.
    click(cx, "template-use-0");
    bench.view.read_with(cx, |v, cx| {
        let request = v.run_form.build_request(cx);
        assert!(request.cmd.is_empty());
        assert_eq!(request.host, "b");
        assert_eq!(request.label, "Build");
        assert!(request.exclusive && !request.bg);
        assert!(!v.controller.read(cx).busy_action);
        assert_eq!(v.controller.read(cx).active_modal, ActiveModal::RunTask);
    });
    assert_eq!(std::fs::read_to_string(path).unwrap(), "keep this file");
}

#[gpui_kit::test]
fn saved_template_refills_a_new_draft_and_requires_confirmation_to_delete(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("live-templates", cx);
    let catalog = bench.dir.join("hosts.json");
    bench.ctrl.update(cx, |c, _| {
        c.client = FleetClient::configured(
            Monitor::read_only(catalog.clone(), bench.dir.join("missing-ssh"), None),
            bench.dir.join("missing-fleet"),
            String::new(),
            vec![],
        );
    });
    prepare(&bench, cx);
    click(cx, "template-command");
    click(cx, "template-save");
    assert_eq!(
        templates::load(&catalog).unwrap()[0].command.as_deref(),
        Some("cargo test")
    );
    click(cx, "template-back");
    bench.view.update_in(cx, |v, w, cx| {
        v.run_form.target_host = "a".into();
        v.run_form
            .cmd_input
            .update(cx, |i, cx| i.set_value("other command", w, cx));
        v.run_form.queue_priority = Some("high");
        v.run_form.capture_changes = true;
        v.run_form.groups = vec!["home".into(), "office".into()];
    });
    cx.run_until_parked();
    click(cx, "open-templates");
    click(cx, "template-use-0");
    bench.view.read_with(cx, |v, cx| {
        let request = v.run_form.build_request(cx);
        assert_eq!(request.cmd, "cargo test");
        assert_eq!(request.host, "b");
        assert!(request.queue_priority.is_none() && !v.run_form.capture_changes);
        assert!(request.groups.is_empty());
        assert!(!v.controller.read(cx).busy_action);
        assert_eq!(v.controller.read(cx).active_modal, ActiveModal::RunTask);
    });
    click(cx, "open-templates");
    click(cx, "template-delete-0");
    assert_eq!(templates::load(&catalog).unwrap().len(), 1);
    click(cx, "template-delete-0");
    assert!(templates::load(&catalog).unwrap().is_empty());
}
