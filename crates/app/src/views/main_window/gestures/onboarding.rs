use super::*;
use fleet_core::{Language, ThemePreference};
use std::fs;

fn settle(bench: &Bench, cx: &mut VisualTestContext) {
    let end = Instant::now() + Duration::from_secs(5);
    cx.run_until_parked();
    while bench.ctrl.read_with(cx, |c, _| {
        c.is_polling || c.editor.probing || c.editor.saving
    }) {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
        cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn onboarding_requires_an_empty_catalog_not_a_failed_poll(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("first-poll", cx);
    let path = bench.dir.join("hosts.json");
    let ssh = bench.dir.join("missing-ssh");
    bench.ctrl.update(cx, |c, _| {
        c.client = FleetClient::configured(
            Monitor::read_only(path.clone(), ssh.clone(), None),
            bench.dir.join("fleet"),
            String::new(),
            vec![
                ("HOME".into(), bench.dir.display().to_string()),
                ("FLEET_CONFIG".into(), path.display().to_string()),
                (
                    "FLEET_STATE_DIR".into(),
                    bench.dir.join("state").display().to_string(),
                ),
                ("FLEET_SSH".into(), ssh.display().to_string()),
            ],
        );
        c.hosts.clear();
        c.selected_host.clear();
        assert!(!c.needs_first_worker());
    });
    for (data, setup, error) in [
        ("[]", true, false),
        ("{", false, true),
        (r#"[{"name":"unreachable"}]"#, false, false),
        // Keep the last reading if the user briefly replaces a configured catalog.
        ("[]", false, true),
    ] {
        fs::write(&path, data).unwrap();
        bench.ctrl.update(cx, |c, cx| {
            c.refresh_status(cx);
            assert!(!c.needs_first_worker());
        });
        settle(&bench, cx);
        bench.ctrl.read_with(cx, |c, _| {
            assert_eq!(c.needs_first_worker(), setup, "{data}");
            assert_eq!(c.last_error.is_some(), error, "{data}");
        });
        assert_eq!(cx.debug_bounds("first-worker-add").is_some(), setup);
    }
    bench.ctrl.read_with(cx, |c, _| {
        assert_eq!(c.hosts[0].name, "unreachable");
        assert!(!c.hosts[0].reachable);
    });
}

#[gpui_kit::test]
fn onboarding_probes_before_saving_and_exits_after_the_first_worker(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("first-worker", cx);
    let path = bench.dir.join("hosts.json");
    fs::remove_file(&path).unwrap();
    bench.ctrl.update(cx, |c, _| {
        c.hosts.clear();
        c.selected_host.clear();
        c.show_demo_onboarding();
    });
    cx.simulate_resize(size(px(920.), px(620.)));
    for language in [Language::En, Language::Ru] {
        for theme in [ThemePreference::Light, ThemePreference::Dark] {
            bench.ctrl.update(cx, |c, cx| {
                c.language = language;
                c.theme_preference = theme;
                cx.notify();
            });
            cx.run_until_parked();
            assert!(cx.debug_bounds("first-worker-add").unwrap().bottom() <= px(620.));
        }
    }
    let click = |selector: &'static str, cx: &mut VisualTestContext| {
        let at = cx.debug_bounds(selector).unwrap().center();
        cx.simulate_click(at, Modifiers::default());
        settle(&bench, cx);
    };
    click("first-worker-add", cx);
    bench.ctrl.read_with(cx, |c, _| {
        assert!(c.active_modal == ActiveModal::ManageHosts);
        assert_eq!(c.editor.tab, HostsTab::Add);
        assert!(c.editor.needs_setup_probe());
        assert!(!c.editor.setup_agent);
    });
    cx.simulate_input("demo-offline");
    cx.run_until_parked();
    click("hosts-submit-add-btn", cx);
    bench.ctrl.read_with(cx, |c, _| {
        assert!(matches!(c.editor.probe_result, Some(Err(_))));
        assert!(!c.editor.needs_setup_probe());
    });
    assert!(!path.exists());
    bench.view.update_in(cx, |v, window, cx| {
        let focus = v.add_host_form.ssh_input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("demo-mac");
    cx.run_until_parked();
    click("hosts-submit-add-btn", cx);
    bench.ctrl.read_with(cx, |c, _| {
        assert!(matches!(c.editor.probe_result, Some(Ok(_))));
        assert!(!c.editor.needs_setup_probe());
    });
    assert!(!path.exists());
    click("hosts-submit-add-btn", cx);
    assert_eq!(bench.order(), "demo-mac");
    assert_eq!(bench.saved()[0]["os"], "macos");
    assert!(cx.debug_bounds("first-worker-add").is_none());
    bench.ctrl.read_with(cx, |c, _| {
        assert!(c.active_modal == ActiveModal::None);
        assert_eq!(c.selected_host, "demo-mac");
        assert!(!c.needs_first_worker());
    });
}
