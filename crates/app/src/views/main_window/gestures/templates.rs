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
    let catalog = live_catalog(&bench, cx);
    prepare(&bench, cx);
    click(cx, "template-command");
    click(cx, "template-save");
    assert_eq!(
        templates::load(&catalog).unwrap()[0].command.as_deref(),
        Some("cargo test")
    );
    click(cx, "template-back");
    bench.view.update_in(cx, |v, w, cx| {
        v.run_form
            .cmd_input
            .update(cx, |i, cx| i.set_value("other command", w, cx));
        v.run_form.queue_priority = Some("high");
        v.run_form.capture_changes = true;
        v.run_form.groups = vec!["home".into(), "office".into()];
        let accepted = v.run_form.build_request(cx);
        v.run_form.set_target("a".into(), Some(accepted.into()));
        assert!(v.run_form.build_request(cx).forecast_choice);
    });
    cx.run_until_parked();
    click(cx, "open-templates");
    click(cx, "template-use-0");
    bench.view.read_with(cx, |v, cx| {
        let request = v.run_form.build_request(cx);
        assert_eq!(request.cmd, "cargo test");
        assert_eq!(request.host, "b");
        assert!(!request.forecast_choice);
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

fn live_catalog(bench: &Bench, cx: &mut VisualTestContext) -> PathBuf {
    let catalog = bench.dir.join("hosts.json");
    bench.ctrl.update(cx, |c, _| {
        c.client = FleetClient::configured(
            Monitor::read_only(catalog.clone(), bench.dir.join("missing-ssh"), None),
            bench.dir.join("missing-fleet"),
            String::new(),
            vec![],
        );
    });
    catalog
}
fn saved(name: &str) -> templates::TaskTemplate {
    templates::TaskTemplate {
        name: name.into(),
        host: "a".into(),
        group: None,
        cwd: "~/hidden".into(),
        sync_local_dir: None,
        locks: vec!["db".into()],
        exclusive: false,
        bg: true,
        command: Some("cargo build".into()),
    }
}

fn type_into(cx: &mut VisualTestContext, id: &'static str, text: &str) {
    // The label is above the input. Click in the middle of the field itself.
    let bounds = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("missing {id}"));
    let at = point(bounds.center().x, bounds.bottom() - px(18.));
    cx.simulate_click(at, Modifiers::default());
    cx.run_until_parked();
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input(text);
    cx.run_until_parked();
}

fn assert_original_task(bench: &Bench, cx: &mut VisualTestContext) {
    bench.view.read_with(cx, |v, cx| {
        let ctrl = v.controller.read(cx);
        assert_eq!(ctrl.active_modal, ActiveModal::RunTask);
        assert!(!v.run_form.can_submit(ctrl, cx) && !ctrl.busy_action);
        let draft = v.run_form.build_request(cx);
        assert_eq!(draft.label, "Build");
        assert_eq!(draft.cmd, "cargo test");
        assert_eq!(draft.host, "b");
        assert!(draft.exclusive && !draft.bg);
    });
}

#[gpui_kit::test]
fn filter_then_edit_the_right_template_without_running_or_leaking_commands(
    cx: &mut TestAppContext,
) {
    let (bench, cx) = Bench::new("template-search", cx);
    let path = live_catalog(&bench, cx);
    let mut rows = vec![saved("First"), saved("Сборка")];
    rows[1].group = Some("home".into());
    templates::save(&path, &[], &rows).unwrap();
    prepare(&bench, cx);
    for query in ["cargo", "hidden"] {
        type_into(cx, "template-search", query);
        assert!(cx.debug_bounds("template-empty").is_some());
        assert!(cx.debug_bounds("template-use-0").is_none());
    }
    type_into(cx, "template-search", " HOME ");
    assert!(cx.debug_bounds("template-use-0").is_none());
    click(cx, "template-delete-1");
    type_into(cx, "template-search", "СБОР");
    click(cx, "template-edit-1");
    for lang in [Language::En, Language::Ru] {
        for theme in [ThemePreference::Light, ThemePreference::Dark] {
            bench.ctrl.update(cx, |c, cx| {
                c.theme_preference = theme;
                c.language = lang;
                cx.notify();
            });
            cx.run_until_parked();
            let button = cx.debug_bounds("template-commit").unwrap();
            assert!(button.right() < px(1160.) && button.bottom() < px(800.));
            assert!(cx.debug_bounds("template-command-text").is_none());
        }
    }
    type_into(cx, "template-name", "First");
    assert!(cx.debug_bounds("template-blocked").is_some());
    click(cx, "template-commit");
    assert!(templates::load(&path).unwrap() == rows);
    type_into(cx, "template-name", "Renamed");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_original_task(&bench, cx);
    assert!(templates::load(&path).unwrap() == rows);
    click(cx, "template-exclusive");
    assert!(cx.debug_bounds("template-blocked").is_some());
    click(cx, "template-exclusive");
    click(cx, "template-edit-command");
    type_into(cx, "template-command-text", "TOKEN=sensitive tests");
    assert!(cx.debug_bounds("template-blocked").is_some());
    click(cx, "template-commit");
    assert!(templates::load(&path).unwrap() == rows);
    type_into(cx, "template-command-text", "cargo check");
    click(cx, "template-bg");
    click(cx, "template-commit");
    rows[1].name = "Renamed".into();
    rows[1].command = Some("cargo check".into());
    rows[1].bg = false;
    assert!(templates::load(&path).unwrap() == rows);
    assert!(cx.debug_bounds("template-use-0").is_some());
    assert_original_task(&bench, cx);
}

#[gpui_kit::test]
fn copies_have_independent_names_commands_and_cancel(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("template-copies", cx);
    let path = live_catalog(&bench, cx);
    let original = saved("Source");
    templates::save(&path, &[], std::slice::from_ref(&original)).unwrap();
    bench
        .ctrl
        .update(cx, |ctrl, _| ctrl.language = Language::En);
    prepare(&bench, cx);
    click(cx, "template-duplicate-0");
    click(cx, "template-keep-command");
    click(cx, "template-cancel");
    assert!(templates::load(&path).unwrap() == [original.clone()]);
    click(cx, "template-duplicate-0");
    assert!(cx.debug_bounds("template-command-text").is_none());
    click(cx, "template-commit");
    let mut first = saved("Source (copy)");
    first.command = None;
    assert!(templates::load(&path).unwrap() == [first.clone(), original.clone()]);
    click(cx, "template-duplicate-1");
    click(cx, "template-keep-command");
    click(cx, "template-commit");
    assert!(templates::load(&path).unwrap() == [saved("Source (copy 2)"), first, original]);
    click(cx, "template-edit-2");
    click(cx, "template-omit-command");
    click(cx, "template-commit");
    assert!(templates::load(&path).unwrap()[2].command.is_none());
    assert_original_task(&bench, cx);
}

#[gpui_kit::test]
fn changed_library_never_substitutes_another_row_or_discards_an_edit(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("template-conflict", cx);
    let path = live_catalog(&bench, cx);
    let mut library = vec![saved("Original")];
    templates::save(&path, &[], &library).unwrap();
    prepare(&bench, cx);
    click(cx, "template-edit-0");
    type_into(cx, "template-name", "My changes");
    let mut changed = library.clone();
    changed[0].command = Some("cargo update".into());
    templates::save(&path, &library, &changed).unwrap();
    click(cx, "template-commit");
    assert!(cx.debug_bounds("template-error").is_some());
    assert!(templates::load(&path).unwrap() == changed);
    click(cx, "template-commit");
    let mut copy = saved("My changes");
    copy.command = None;
    changed.insert(0, copy);
    assert!(templates::load(&path).unwrap() == changed);
    library[0].name = "Another row".into();
    templates::save(&path, &changed, &library).unwrap();
    click(cx, "template-use-0");
    assert!(cx.debug_bounds("template-error").is_some());
    assert_original_task(&bench, cx);
    click(cx, "template-delete-0");
    templates::save(&path, &library, &changed).unwrap();
    click(cx, "template-delete-0");
    assert!(cx.debug_bounds("template-error").is_some());
    assert!(templates::load(&path).unwrap() == changed);
    click(cx, "template-delete-0");
    assert!(templates::load(&path).unwrap() == changed);
}

#[gpui_kit::test]
fn full_library_still_allows_editing_and_preserves_a_hidden_command(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("template-full", cx);
    let path = live_catalog(&bench, cx);
    let mut rows: Vec<_> = (0..templates::MAX_TEMPLATES)
        .map(|i| saved(&format!("row-{i}")))
        .collect();
    templates::save(&path, &[], &rows).unwrap();
    prepare(&bench, cx);
    click(cx, "template-save");
    click(cx, "template-duplicate-0");
    assert!(cx.debug_bounds("template-commit").is_none());
    click(cx, "template-edit-0");
    type_into(cx, "template-name", "New name");
    click(cx, "template-commit");
    rows[0].name = "New name".into();
    assert!(templates::load(&path).unwrap() == rows);
    assert_original_task(&bench, cx);
}

#[gpui_kit::test]
fn saved_targets_keep_legacy_names_and_normalize_user_input(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("template-alias", cx);
    let path = live_catalog(&bench, cx);
    let mut hosts = bench.saved();
    hosts[0]["aliases"] = serde_json::json!(["builder", "shared"]);
    hosts[1]["aliases"] = serde_json::json!(["shared"]);
    std::fs::write(&path, hosts.to_string()).unwrap();
    let mut original = saved("Original");
    original.host = "Mac mini".into();
    templates::save(&path, &[], &[original]).unwrap();
    prepare(&bench, cx);
    click(cx, "template-edit-0");
    type_into(cx, "template-name", "Updated");
    click(cx, "template-commit");
    let rows = templates::load(&path).unwrap();
    assert_eq!(rows[0].host, "Mac mini");
    assert_eq!(rows[0].name, "Updated");
    click(cx, "template-edit-0");
    type_into(cx, "template-host", "shared");
    assert!(cx.debug_bounds("template-blocked").is_some());
    type_into(cx, "template-host", "Builder");
    click(cx, "template-commit");
    assert_eq!(templates::load(&path).unwrap()[0].host, "a");
    click(cx, "template-edit-0");
    type_into(cx, "template-host", "Auto");
    click(cx, "template-commit");
    assert_eq!(templates::load(&path).unwrap()[0].host, "auto");
    assert_original_task(&bench, cx);
}

#[gpui_kit::test]
fn full_conflict_replaces_only_an_explicitly_chosen_unchanged_template(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("template-replacement", cx);
    let path = live_catalog(&bench, cx);
    let rows: Vec<_> = (0..templates::MAX_TEMPLATES)
        .map(|i| saved(&format!("row-{i}")))
        .collect();
    templates::save(&path, &[], &rows).unwrap();
    prepare(&bench, cx);
    click(cx, "template-edit-0");
    type_into(cx, "template-name", "My copy");
    let mut changed = rows.clone();
    changed[0].command = Some("cargo update".into());
    changed[1].cwd = "~/other".into();
    templates::save(&path, &rows, &changed).unwrap();
    click(cx, "template-commit");
    click(cx, "template-free-space");
    assert!(cx.debug_bounds("template-candidate-0").is_none());
    assert!(cx.debug_bounds("template-candidate-1").is_none());
    click(cx, "template-candidate-2");
    assert!(templates::load(&path).unwrap() == changed);
    let mut newer = changed.clone();
    newer[2].host = "c".into();
    templates::save(&path, &changed, &newer).unwrap();
    click(cx, "template-replace");
    assert!(templates::load(&path).unwrap() == newer);
    assert!(cx.debug_bounds("template-replace").is_none());
    click(cx, "template-free-space");
    assert!(cx.debug_bounds("template-candidate-1").is_none());
    assert!(cx.debug_bounds("template-candidate-2").is_none());
    click(cx, "template-candidate-3");
    click(cx, "template-replace");
    newer[3] = saved("My copy");
    newer[3].command = None;
    assert!(templates::load(&path).unwrap() == newer);
    assert_original_task(&bench, cx);
}
