//! Real pointer and keyboard events against the views. They need the GPUI test support, so run
//! them with `cargo test -p fleet-app --features screenshots gestures`.
mod analytics;
mod history;
mod long_lists;
mod onboarding;
mod palette;
mod parallel;
mod performance;
mod popover;
mod queue;
mod savings;
mod templates;
mod worker_choice;

use super::{Dashboard, MainWindowView};
use crate::controller::{ActiveModal, AppEvent, FleetController, HostsTab};
use fleet_core::{FleetClient, HostProbeInfo, HostStatus, RunTaskRequest, monitor::Monitor};
use gpui_kit::{
    AppContext, Entity, Focusable, Modifiers, MouseButton, PinchEvent, Pixels, Point, ScrollDelta,
    ScrollEvent, TestAppContext, VisualTestContext, point, px, size,
};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

struct Bench {
    dir: PathBuf,
    ctrl: Entity<FleetController>,
    view: Entity<MainWindowView>,
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Bench {
    /// Six demo workers in a temporary catalog. No SSH and no user settings are involved.
    fn new<'a>(tag: &str, cx: &'a mut TestAppContext) -> (Self, &'a mut VisualTestContext) {
        Self::with_machines(tag, &["a", "b", "c", "d", "e", "f"], cx)
    }

    fn with_machines<'a>(
        tag: &str,
        names: &[&str],
        cx: &'a mut TestAppContext,
    ) -> (Self, &'a mut VisualTestContext) {
        cx.executor().allow_parking();
        let dir = std::env::temp_dir().join(format!("fleet-gestures-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let rows: Vec<_> = names
            .iter()
            .map(|name| serde_json::json!({"name": name, "short_name": name, "os": "macos"}))
            .collect();
        std::fs::write(dir.join("hosts.json"), serde_json::to_vec(&rows).unwrap()).unwrap();
        let client = FleetClient::configured(
            Monitor::demo_at(dir.clone()),
            dir.join("fleet"),
            String::new(),
            vec![],
        );
        // A GPUI test window can outlive its bench. A reactor per window
        // exhausts the macOS file descriptor limit across the gesture suite.
        // Share only the executor. Controllers, catalogs and homes stay separate.
        static RUNTIME: LazyLock<Arc<tokio::runtime::Runtime>> = LazyLock::new(|| {
            Arc::new(
                tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .unwrap(),
            )
        });
        let runtime = Arc::clone(&RUNTIME);
        cx.update(gpui_kit::init);
        let ctrl = cx.new(|_| {
            let mut ctrl = FleetController::new(runtime, None, client);
            ctrl.hosts = rows
                .iter()
                .map(|row| HostStatus {
                    reachable: true,
                    ..serde_json::from_value(row.clone()).unwrap()
                })
                .collect();
            ctrl.selected_host = names[0].into();
            ctrl
        });
        let shown = ctrl.clone();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut view = MainWindowView::new(shown, window, cx);
            view.dashboard = Dashboard::Map;
            view
        });
        cx.simulate_resize(size(px(1160.), px(800.)));
        cx.run_until_parked();
        (Self { dir, ctrl, view }, cx)
    }

    fn saved(&self) -> serde_json::Value {
        let text = std::fs::read(self.dir.join("hosts.json")).unwrap();
        serde_json::from_slice(&text).unwrap()
    }

    fn order(&self) -> String {
        let rows = self.saved();
        let names = rows.as_array().unwrap().iter();
        names.map(|row| row["name"].as_str().unwrap()).collect()
    }

    fn eventually(&self, cx: &mut VisualTestContext, done: impl Fn(&Self) -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while !done(self) {
            assert!(Instant::now() < end, "{}", self.saved());
            std::thread::sleep(Duration::from_millis(10));
            cx.run_until_parked();
        }
        cx.run_until_parked();
    }

    /// The centre of a machine on a map that fits its pane.
    fn node(&self, index: usize, cx: &mut VisualTestContext) -> Point<Pixels> {
        let view = self.view.clone();
        cx.update(|window, cx| {
            let view = view.read(cx);
            let count = view.controller.read(cx).hosts.len();
            let scale = view.map_scale(window.viewport_size(), count);
            let (at, stage) = super::overview::node_for_test(count, index);
            let pane = view.map_scroll.bounds();
            pane.center()
                + point(
                    px((at.0 - stage.0 / 2.) * scale),
                    px((at.1 - stage.1 / 2.) * scale),
                )
        })
    }

    fn drag(&self, from: Point<Pixels>, to: Point<Pixels>, cx: &mut VisualTestContext) {
        let keys = Modifiers::default();
        cx.simulate_mouse_move(from, None, keys);
        cx.simulate_mouse_down(from, MouseButton::Left, keys);
        for step in 1..=4 {
            let share = step as f32 / 4.;
            let at = from + point((to.x - from.x) * share, (to.y - from.y) * share);
            cx.simulate_mouse_move(at, MouseButton::Left, keys);
        }
        cx.simulate_mouse_up(to, MouseButton::Left, keys);
        cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn dragging_a_machine_on_the_map_saves_the_new_order(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("drag", cx);
    let (from, to) = (bench.node(0, cx), bench.node(3, cx));
    bench.drag(from, to, cx);
    bench.eventually(cx, |b| b.order() == "bcdaef");
    let shown: String = bench
        .ctrl
        .read_with(cx, |c, _| c.hosts.iter().map(|h| h.name.as_str()).collect());
    assert_eq!(shown, "bcdaef");
    // A drag never counts as a click.
    bench
        .ctrl
        .read_with(cx, |c, _| assert_eq!(c.selected_host, "a"));

    // A plain click still selects, and a drop outside any machine changes nothing.
    let at = bench.node(1, cx);
    cx.simulate_click(at, Modifiers::default());
    bench
        .ctrl
        .read_with(cx, |c, _| assert_eq!(c.selected_host, "c"));
    let from = bench.node(0, cx);
    bench.drag(from, point(px(1100.), px(780.)), cx);
    assert_eq!(bench.order(), "bcdaef");
}

#[gpui_kit::test]
fn dragging_in_the_sidebar_uses_the_same_order(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("sidebar", cx);
    bench.view.update(cx, |view, cx| {
        view.dashboard = Dashboard::Machines;
        cx.notify();
    });
    cx.run_until_parked();
    // The second card onto the first one.
    bench.drag(point(px(140.), px(330.)), point(px(140.), px(230.)), cx);
    bench.eventually(cx, |b| b.order() == "bacdef");
}

#[gpui_kit::test]
fn finding_a_machine_from_the_map_keeps_the_selection_until_a_click(cx: &mut TestAppContext) {
    use super::filters::MachineFilter;
    let (bench, cx) = Bench::new("search", cx);
    cx.update(|_, cx| crate::register_keybindings(cx));
    cx.simulate_keystrokes("cmd-f");
    cx.run_until_parked();
    cx.simulate_input("F");
    cx.run_until_parked();
    bench.view.read_with(cx, |v, cx| {
        assert!(v.dashboard == Dashboard::Machines);
        assert_eq!(v.machine_search.read(cx).value().as_ref(), "F");
        assert_eq!(v.controller.read(cx).selected_host, "a");
    });
    cx.simulate_click(point(px(140.), px(230.)), Modifiers::default());
    cx.run_until_parked();
    bench
        .ctrl
        .read_with(cx, |c, _| assert_eq!(c.selected_host, "f"));
    // All six machines are reachable. Offline offers a reset for both filters.
    cx.simulate_click(point(px(232.), px(162.)), Modifiers::default());
    cx.run_until_parked();
    bench.view.read_with(cx, |v, _| {
        assert!(v.machine_filter == MachineFilter::Offline)
    });
    cx.simulate_click(point(px(138.), px(250.)), Modifiers::default());
    cx.run_until_parked();
    bench.view.read_with(cx, |v, cx| {
        assert!(v.machine_filter == MachineFilter::All);
        assert!(v.machine_search.read(cx).value().is_empty());
        assert_eq!(v.controller.read(cx).selected_host, "f");
    });
    assert_eq!(bench.order(), "abcdef");
}

#[gpui_kit::test]
fn dragging_the_log_grip_resizes_and_double_click_resets_it(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("dock", cx);
    bench
        .view
        .update(cx, |v, cx| v.set_dashboard(Dashboard::Machines, cx));
    cx.run_until_parked();
    let at = point(px(710.), px(505.));
    bench.drag(point(px(710.), px(581.)), at, cx);
    assert!(bench.view.read_with(cx, |v, _| v.dock_height) > Some(px(240.)));
    cx.simulate_event(gpui_kit::MouseDownEvent {
        position: at,
        click_count: 2,
        modifiers: Modifiers::default(),
        button: MouseButton::Left,
        first_mouse: false,
    });
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(bench.view.read_with(cx, |v, _| v.dock_height), None);
}

#[gpui_kit::test]
fn collapsing_advanced_fields_keeps_the_machine_configuration(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("advanced", cx);
    bench.ctrl.update(cx, |c, cx| {
        c.open_hosts_modal(HostsTab::Add, cx);
        c.editor.setup_agent = true;
    });
    cx.run_until_parked();
    // The asynchronous SSH alias list can move the disclosure between clicks.
    let toggle = |cx: &mut VisualTestContext| {
        let at = cx
            .debug_bounds("host-advanced")
            .expect("advanced button")
            .center();
        cx.simulate_click(at, Modifiers::default());
        cx.run_until_parked();
    };
    assert!(!bench.view.read_with(cx, |v, _| v.add_host_form.advanced));
    toggle(cx);
    bench.view.update_in(cx, |v, window, cx| {
        assert!(v.add_host_form.advanced);
        v.add_host_form
            .role_input
            .update(cx, |field, cx| field.set_value("build", window, cx));
    });
    toggle(cx);
    bench.view.read_with(cx, |v, cx| {
        assert!(!v.add_host_form.advanced);
        assert_eq!(v.add_host_form.build_config(cx).role, "build");
    });
}

#[gpui_kit::test]
fn map_queue_badges_open_the_queue_without_selecting_the_worker(cx: &mut TestAppContext) {
    use crate::controller::DockTab;
    use fleet_core::{Language, QueueEntry, ThemePreference};
    let (bench, cx) = Bench::new("map-queue", cx);
    assert!(cx.debug_bounds("map-open-queue").is_none());
    cx.simulate_resize(size(px(920.), px(620.)));
    bench.ctrl.update(cx, |ctrl, cx| {
        for (host, status) in [("auto", "waiting"), ("b", "submitting")] {
            ctrl.queue.push(QueueEntry {
                id: format!("q-{host}"),
                host: host.into(),
                status: status.into(),
                project: "catalog".into(),
                label: "test".into(),
                priority: "normal".into(),
                queued_at: 0,
                timeout_s: 30,
            });
        }
        cx.notify();
    });
    for lang in [Language::Ru, Language::En] {
        for theme in [ThemePreference::Light, ThemePreference::Dark] {
            bench.ctrl.update(cx, |ctrl, cx| {
                ctrl.language = lang;
                ctrl.theme_preference = theme;
                cx.notify();
            });
            cx.run_until_parked();
            let summary = cx.debug_bounds("map-open-queue").expect("queue summary");
            let auto = cx.debug_bounds("map-queue-auto").expect("auto queue");
            assert!(cx.debug_bounds("map-queue-a").is_none());
            let pinned = cx.debug_bounds("map-queue-b").expect("worker queue");
            assert!(auto.origin.x + auto.size.width <= pinned.origin.x);
            assert!(pinned.origin.x + pinned.size.width <= summary.origin.x);
            assert!(summary.origin.x + summary.size.width <= px(920.));
        }
    }
    let at = cx.debug_bounds("map-queue-b").unwrap().center();
    cx.simulate_click(at, Modifiers::default());
    cx.run_until_parked();
    bench.view.read_with(cx, |v, cx| {
        assert!(v.dashboard == Dashboard::Machines);
        let ctrl = v.controller.read(cx);
        assert_eq!(ctrl.dock_tab, DockTab::Queue);
        assert_eq!(ctrl.selected_host, "a");
    });
}

#[gpui_kit::test]
fn the_map_zooms_around_the_pointer_and_returns_to_fit(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("zoom", cx);
    let zoom = |cx: &mut VisualTestContext| bench.view.read_with(cx, |v, _| v.map_zoom);
    let at = bench.node(3, cx);
    assert_eq!(zoom(cx), None);
    for _ in 0..5 {
        cx.simulate_event(PinchEvent {
            position: at,
            delta: 0.2,
            ..Default::default()
        });
    }
    let pinched = zoom(cx).unwrap();
    assert!(pinched > 2., "{pinched}");
    // The same machine is still under the pointer.
    cx.simulate_click(at, Modifiers::default());
    bench
        .ctrl
        .read_with(cx, |c, _| assert_eq!(c.selected_host, "d"));

    let scroll = |modifiers| ScrollEvent {
        position: at,
        delta: ScrollDelta::Pixels(point(px(0.), px(-60.))),
        modifiers,
        ..Default::default()
    };
    let before = bench.view.read_with(cx, |v, _| v.map_scroll.offset());
    cx.simulate_event(scroll(Modifiers::default()));
    let after = bench.view.read_with(cx, |v, _| v.map_scroll.offset());
    assert_eq!((zoom(cx), after.y), (Some(pinched), before.y - px(60.)));
    cx.simulate_event(scroll(Modifiers::command()));
    assert!(zoom(cx).unwrap() < pinched);

    // The middle of the bar at the bottom of the pane.
    let pane = bench.view.read_with(cx, |v, _| v.map_scroll.bounds());
    let fit = point(pane.center().x, pane.bottom() - px(27.));
    cx.simulate_click(fit, Modifiers::default());
    assert_eq!(zoom(cx), None);
    assert_eq!(bench.node(3, cx), at);
}

#[gpui_kit::test]
fn turning_rex_off_leaves_its_panel_and_writes_nothing_in_the_demo(cx: &mut TestAppContext) {
    use crate::controller::DockTab;
    let (bench, cx) = Bench::new("rex", cx);
    bench
        .view
        .update(cx, |v, cx| v.set_dashboard(Dashboard::Machines, cx));
    bench.ctrl.update(cx, |c, cx| {
        assert!(c.rex);
        c.set_dock_tab(DockTab::RexTabs, cx);
        c.toggle_rex(cx);
        assert!(!c.rex);
        assert_eq!(c.dock_tab, DockTab::LiveLog);
    });
    // Every view draws without the controls of Rex.
    cx.run_until_parked();
    for open in [HostsTab::List, HostsTab::Add] {
        bench.ctrl.update(cx, |c, cx| c.open_hosts_modal(open, cx));
        cx.run_until_parked();
        assert!(!bench.ctrl.read_with(cx, |c, _| c.rex));
    }
    bench
        .ctrl
        .update(cx, |c, cx| c.open_run_task_modal(None, cx));
    cx.run_until_parked();
    bench.ctrl.update(cx, |c, cx| {
        c.toggle_rex(cx);
        assert!(c.rex);
    });
    assert!(!bench.dir.join("settings.json").exists());
}

#[gpui_kit::test]
fn mcp_is_off_by_default_and_the_demo_never_grants_live_access(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("mcp", cx);
    bench.ctrl.update(cx, |c, cx| {
        c.open_hosts_modal(HostsTab::Integrations, cx);
        assert!(!c.mcp);
        c.toggle_mcp(cx);
        assert!(c.mcp);
        assert!(c.rex);
    });
    cx.run_until_parked();
    assert!(!bench.dir.join("settings.json").exists());
}

#[gpui_kit::test]
fn integrations_switch_controls_rex_across_settings_pages(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("integrations", cx);
    bench
        .ctrl
        .update(cx, |c, cx| c.open_hosts_modal(HostsTab::List, cx));
    cx.run_until_parked();

    // Click the sidebar entry, then the switch. Returning to Machines must
    // preserve the selection in the demo without writing to disk.
    for enabled in [false, true] {
        cx.simulate_click(point(px(180.), px(410.)), Modifiers::default());
        cx.run_until_parked();
        bench.ctrl.read_with(cx, |c, _| {
            assert_eq!(c.editor.tab, HostsTab::Integrations);
            assert_ne!(c.rex, enabled);
        });
        cx.simulate_click(point(px(1010.), px(190.)), Modifiers::default());
        cx.run_until_parked();
        cx.simulate_click(point(px(180.), px(172.)), Modifiers::default());
        cx.run_until_parked();
        bench.ctrl.read_with(cx, |c, _| {
            assert_eq!(c.editor.tab, HostsTab::List);
            assert_eq!(c.rex, enabled);
        });
    }
    assert!(!bench.dir.join("settings.json").exists());
}

#[gpui_kit::test]
fn settings_navigation_and_back_keep_the_window_open(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("settings-nav", cx);
    bench
        .ctrl
        .update(cx, |c, cx| c.open_hosts_modal(HostsTab::List, cx));
    cx.run_until_parked();

    // The full-size sheet starts at (90, 56). The sidebar stays visible on subpages.
    for (x, y, tab) in [
        (180., 330., HostsTab::Appearance),
        (180., 172., HostsTab::List),
        (915., 96., HostsTab::Add),
        (333., 96., HostsTab::List),
    ] {
        cx.simulate_click(point(px(x), px(y)), Modifiers::default());
        cx.run_until_parked();
        bench.ctrl.read_with(cx, |c, _| {
            assert_eq!(c.active_modal, ActiveModal::ManageHosts);
            assert_eq!(c.editor.tab, tab);
        });
    }
    assert_eq!(bench.order(), "abcdef");
}

#[gpui_kit::test]
fn renaming_from_the_settings_updates_every_view_and_keeps_the_worker_name(
    cx: &mut TestAppContext,
) {
    let (bench, cx) = Bench::new("rename", cx);
    bench
        .ctrl
        .update(cx, |c, cx| c.open_hosts_modal(HostsTab::List, cx));
    let end = Instant::now() + Duration::from_secs(5);
    while bench.ctrl.read_with(cx, |c, _| c.editor.configs.is_empty()) {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
        cx.run_until_parked();
    }
    bench.ctrl.update(cx, |c, cx| c.toggle_rename("b", cx));
    cx.run_until_parked();
    // The name field has the focus and holds the current name.
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("Студия");
    cx.simulate_keystrokes("enter");
    bench.eventually(cx, |b| b.saved()[1]["display_name"] == "Студия");
    assert_eq!(bench.saved()[1]["name"], "b");
    bench.ctrl.read_with(cx, |c, _| {
        assert_eq!((c.title("b"), c.title("a")), ("Студия", "a"));
        assert!(c.editor.renaming.is_none());
    });

    // A name that commands already use for another machine keeps the form open.
    bench.ctrl.update(cx, |c, cx| c.toggle_rename("c", cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("студия");
    cx.simulate_keystrokes("enter");
    let end = Instant::now() + Duration::from_secs(5);
    while bench.ctrl.read_with(cx, |c, _| c.editor.error.is_none()) {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
        cx.run_until_parked();
    }
    bench.ctrl.read_with(cx, |c, _| {
        assert_eq!(c.editor.renaming.as_deref(), Some("c"))
    });
    assert!(bench.saved()[2].get("display_name").is_none());
}

#[gpui_kit::test]
fn map_sync_failure_keeps_the_draft_and_never_replaces_another_sheet(cx: &mut TestAppContext) {
    use crate::controller::activity::Flow;
    use std::fs;
    let (bench, cx) = Bench::new("map-sync", cx);
    cx.update(|_, cx| {
        crate::register_keybindings(cx);
        cx.set_reduce_motion(true);
    });
    let script = bench.dir.join("fleet");
    fs::write(
        &script,
        r#"#!/bin/sh
cd "$HOME" || exit 1
if [ "$1" = queue ]; then
    echo '{"ok":true,"queue":[]}'
    touch refreshed
    exit 0
fi
echo "$1" >> calls
while [ -f hosts.json ] && [ ! -f release ]; do sleep 0.02; done
echo '{"ok":false,"error":"sync failed"}'
exit 1
"#,
    )
    .unwrap();
    queue::configure(&bench, cx, script);
    bench.ctrl.update(cx, |c, cx| {
        c.hosts[1].state = fleet_core::HostState::Idle;
        c.open_run_task_modal(Some("b".into()), cx);
    });
    cx.run_until_parked();
    bench.view.update_in(cx, |v, w, cx| {
        for (input, value) in [
            (&v.run_form.cmd_input, "cargo test"),
            (&v.run_form.sync_dir_input, bench.dir.to_str().unwrap()),
            (&v.run_form.cwd_input, "~/catalog"),
        ] {
            input.update(cx, |input, cx| input.set_value(value.to_owned(), w, cx));
        }
    });
    cx.run_until_parked();
    for (mode, palette, other) in [
        (Dashboard::Machines, false, false),
        (Dashboard::Map, false, false),
        (Dashboard::Map, true, false),
        (Dashboard::Map, false, true),
    ] {
        let _ = fs::remove_file(bench.dir.join("release"));
        bench.view.update_in(cx, |v, w, cx| {
            v.set_dashboard(mode, cx);
            v.run_form.sync_before_run = true;
            assert!(v.run_form.can_submit(v.controller.read(cx), cx));
            w.focus(&v.run_form.cmd_input.read(cx).focus_handle(cx), cx);
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("enter enter");
        queue::settle(&bench, cx, |c| c.map.local() == Some(Flow::Syncing));
        bench.view.update_in(cx, |v, w, cx| {
            let c = v.controller.read(cx);
            if mode == Dashboard::Map {
                assert!(v.focus_handle.is_focused(w));
                assert_eq!(c.active_modal, ActiveModal::None);
            } else {
                assert_eq!(c.active_modal, ActiveModal::RunTask);
            }
            assert_eq!(
                c.map.worker(&c.hosts[1], Instant::now()),
                Some(Flow::Syncing)
            );
            assert_eq!(c.map.worker(&c.hosts[0], Instant::now()), None);
        });
        if mode == Dashboard::Map {
            cx.simulate_keystrokes("escape cmd-shift-p");
            cx.run_until_parked();
            assert!(cx.debug_bounds("palette-search").is_some());
            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
            assert!(cx.debug_bounds("palette-search").is_none());
            cx.simulate_keystrokes("cmd-n cmd-p");
            cx.run_until_parked();
            bench.ctrl.read_with(cx, |c, _| {
                assert!(c.auto_refresh);
                assert!(c.toast.is_some());
                assert_eq!(c.active_modal, ActiveModal::None);
            });
            cx.simulate_keystrokes("cmd-p cmd-f");
            cx.run_until_parked();
            bench.view.update_in(cx, |v, w, cx| {
                assert!(v.dashboard == Dashboard::Machines);
                assert!(v.machine_search.read(cx).focus_handle(cx).is_focused(w));
                assert_eq!(v.controller.read(cx).active_modal, ActiveModal::None);
            });
            if palette {
                cx.simulate_keystrokes("cmd-shift-p");
                cx.run_until_parked();
                assert!(cx.debug_bounds("palette-search").is_some());
            }
            if other {
                // The client skips the CLI when its local queue directory is empty.
                fs::create_dir(bench.dir.join("queue")).unwrap();
                fs::write(bench.dir.join("queue/q-0123456789abcdef.json"), "").unwrap();
                cx.simulate_keystrokes("cmd-r");
                queue::settle(&bench, cx, |_| bench.dir.join("refreshed").exists());
                bench.ctrl.update(cx, |c, cx| c.open_parallel(cx));
            }
        }
        fs::write(bench.dir.join("release"), "").unwrap();
        queue::settle(&bench, cx, |c| !c.busy_action);
        if palette {
            assert!(cx.debug_bounds("palette-search").is_some());
            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
        }
        bench.view.update_in(cx, |v, w, cx| {
            let c = v.controller.read(cx);
            assert_eq!(c.map.local(), None);
            let expected = if other {
                ActiveModal::ParallelTests
            } else {
                ActiveModal::RunTask
            };
            assert_eq!(c.active_modal, expected);
            if mode == Dashboard::Map && !other {
                assert!(v.focus_handle.is_focused(w));
            }
            let request = v.run_form.build_request(cx);
            assert_eq!(request.host, "b");
            assert_eq!(request.cmd, "cargo test");
            assert_eq!(request.cwd, "~/catalog");
            assert_eq!(request.sync_local_dir.as_deref(), bench.dir.to_str());
        });
    }
    assert_eq!(
        fs::read_to_string(bench.dir.join("calls")).unwrap(),
        "sync\nsync\nsync\nsync\n"
    );
}

#[gpui_kit::test]
fn past_run_times_require_explicit_auto_and_a_supported_cli(cx: &mut TestAppContext) {
    use fleet_core::{Language, ThemePreference};
    use std::fs;

    let (b, cx) = Bench::new("past-runs", cx);
    let script = b.dir.join("fleet");
    fs::write(
        &script,
        r#"#!/bin/sh
cd "$HOME" || exit 1
case "$1 $2" in
  'run --help')
    echo help >> calls
    echo '    --prefer-measured-other'
    ;;
  'run --host')
    echo run >> calls
    printf '%s\n' "$@" > request
    echo '{"ok":true,"host":"a","job_id":"test-1"}'
    ;;
  *) exit 2 ;;
esac
"#,
    )
    .unwrap();
    queue::configure(&b, cx, script);
    b.view.update(cx, |v, _| v.dashboard = Dashboard::Machines);
    b.ctrl.update(cx, |c, cx| {
        c.hosts.truncate(2);
        for worker in &mut c.hosts {
            worker.state = fleet_core::HostState::Idle;
            worker.disk_free_gb = 120.;
            worker.ram_avail_gb = 32.;
        }
        c.open_run_task_modal(None, cx);
    });
    cx.run_until_parked();
    b.view.update_in(cx, |v, w, cx| {
        v.run_form
            .cmd_input
            .update(cx, |i, cx| i.set_value("cargo test", w, cx));
        assert!(!v.run_form.build_request(cx).prefer_measured);
        v.run_form.sync_dir_input.update(cx, |input, cx| {
            input.set_value(b.dir.display().to_string(), w, cx);
        });
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("toggle-prefer-measured").is_none());
    let toggle_sync = |cx: &mut VisualTestContext| {
        let at = cx.debug_bounds("toggle-sync").unwrap().center();
        cx.simulate_click(at, Modifiers::default());
        cx.run_until_parked();
    };
    toggle_sync(cx);
    for language in [Language::En, Language::Ru] {
        for theme in [ThemePreference::Light, ThemePreference::Dark] {
            b.ctrl.update(cx, |c, cx| {
                c.language = language;
                c.theme_preference = theme;
                cx.notify();
            });
            cx.run_until_parked();
            let option = cx.debug_bounds("toggle-prefer-measured").unwrap();
            assert!(option.right() < px(1160.) && option.bottom() < px(800.));
        }
    }
    let click = |cx: &mut VisualTestContext, id: &'static str| {
        let at = cx.debug_bounds(id).unwrap().center();
        cx.simulate_click(at, Modifiers::default());
        cx.run_until_parked();
    };
    click(cx, "toggle-prefer-measured");
    b.view.read_with(cx, |v, cx| {
        assert!(
            v.run_form
                .build_request(cx)
                .cli_preview()
                .contains("--prefer-measured")
        );
    });
    toggle_sync(cx);
    assert!(cx.debug_bounds("toggle-prefer-measured").is_none());
    b.view.read_with(cx, |v, cx| {
        assert!(!v.run_form.prefer_measured);
        assert!(!v.run_form.build_request(cx).prefer_measured);
    });
    toggle_sync(cx);
    click(cx, "toggle-prefer-measured");
    click(cx, "run-host-chip-0");
    assert!(cx.debug_bounds("toggle-prefer-measured").is_none());
    click(cx, "run-host-auto");
    b.view.read_with(cx, |v, cx| {
        assert!(!v.run_form.build_request(cx).prefer_measured)
    });
    click(cx, "toggle-prefer-measured");
    b.view.update_in(cx, |v, w, cx| v.submit_run_form(w, cx));
    queue::settle(&b, cx, |c| !c.busy_action && c.toast.is_some());
    assert_eq!(fs::read_to_string(b.dir.join("calls")).unwrap(), "help\n");
    b.ctrl.update(cx, |c, cx| {
        let error = c.toast.as_ref().unwrap();
        assert!(error.is_error && error.text.contains("0.29.0"));
        c.close_modal(cx);
        c.open_run_task_modal(None, cx);
    });
    cx.run_until_parked();
    b.view.update_in(cx, |v, w, cx| {
        assert!(!v.run_form.build_request(cx).prefer_measured);
        v.submit_run_form(w, cx);
    });
    queue::settle(&b, cx, |c| !c.busy_action);
    assert_eq!(
        fs::read_to_string(b.dir.join("calls")).unwrap(),
        "help\nrun\n"
    );
    assert!(
        !fs::read_to_string(b.dir.join("request"))
            .unwrap()
            .contains("--prefer-measured")
    );
}

#[gpui_kit::test]
fn a_finished_launch_closes_only_its_own_sheet(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;
    let (bench, cx) = Bench::new("launch", cx);
    // The launch waits for the file `go`, like a long copy of a project.
    let script = bench.dir.join("fleet");
    let text = "#!/bin/sh\ncd \"${0%/*}\" || exit 1\nwhile [ ! -f go ]; do sleep 0.02; done\n\
        echo '{\"ok\":true,\"host\":\"b\",\"job_id\":\"1\"}'\n";
    std::fs::write(&script, text).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    for other in [None, Some(HostsTab::Add)] {
        let _ = std::fs::remove_file(bench.dir.join("go"));
        bench.ctrl.update(cx, |c, cx| {
            c.open_run_task_modal(None, cx);
            let req = RunTaskRequest {
                host: "b".into(),
                groups: Vec::new(),
                cmd: "true".into(),
                label: String::new(),
                cwd: String::new(),
                bg: true,
                exclusive: false,
                locks: vec![],
                sync_local_dir: None,
                capture_changes: false,
                queue_priority: None,
                prefer_measured: false,
                forecast_choice: false,
            };
            c.submit_run_task(req, None, cx);
            assert!(c.busy_action);
            if let Some(tab) = other {
                c.close_modal(cx);
                c.open_hosts_modal(tab, cx);
            }
        });
        std::fs::write(bench.dir.join("go"), "").unwrap();
        let end = Instant::now() + Duration::from_secs(5);
        while bench.ctrl.read_with(cx, |c, _| c.busy_action) {
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(10));
            cx.run_until_parked();
        }
        bench.ctrl.read_with(cx, |c, _| {
            assert_eq!(c.selected_host, "b", "{:?}", c.toast);
            let sheet = other.map_or(ActiveModal::None, |_| ActiveModal::ManageHosts);
            assert_eq!(c.active_modal, sheet);
        });
    }
}

#[gpui_kit::test]
fn a_probe_of_one_machine_does_not_describe_another(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("probe", cx);
    let found = HostProbeInfo {
        os: "macos".into(),
        arch: "arm64".into(),
        cpu_model: "Apple M4".into(),
        ram_total_gb: 64.0,
        docker: "colima".into(),
        capabilities: vec!["macos".into(), "heavy-ram".into()],
        suggested_max_jobs: 2,
        cores: 10,
        has_rsync: true,
    };
    let view = bench.view.clone();
    let config =
        |cx: &mut VisualTestContext| view.read_with(cx, |v, cx| v.add_host_form.build_config(cx));
    let pick = |name: &str, cx: &mut VisualTestContext| {
        view.update_in(cx, |v, window, cx| {
            v.add_host_form.select_ssh_alias(name, window, cx)
        });
        cx.run_until_parked();
    };
    let probe = |cx: &mut VisualTestContext| {
        view.update_in(cx, |v, window, cx| {
            v.add_host_form.apply_probe(&found, window, cx)
        });
        cx.run_until_parked();
    };
    pick("studio", cx);
    probe(cx);
    let studio = config(cx);
    assert_eq!(
        (studio.cpu_model.as_str(), studio.max_jobs),
        ("Apple M4", 2)
    );
    // The same machine again keeps its values.
    pick("studio", cx);
    assert_eq!(config(cx).cpu_model, "Apple M4");
    pick("tower", cx);
    let tower = config(cx);
    assert_eq!((tower.ssh.as_str(), tower.os.as_str()), ("tower", "linux"));
    assert_eq!((tower.cpu_model.as_str(), tower.docker.as_str()), ("", ""));
    assert_eq!((tower.max_jobs, tower.capabilities.len()), (4, 2));
    assert!(!tower.capabilities.contains(&"heavy-ram".to_owned()));

    // After an edit of the address only the values that the form does not show go.
    bench
        .ctrl
        .update(cx, |c, cx| c.open_hosts_modal(HostsTab::Add, cx));
    cx.run_until_parked();
    pick("studio", cx);
    probe(cx);
    view.update_in(cx, |v, window, cx| {
        let focus = v.add_host_form.ssh_input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("tower");
    cx.run_until_parked();
    let typed = config(cx);
    assert_eq!(
        (typed.ssh.as_str(), typed.docker.as_str()),
        ("tower", "colima")
    );
    assert_eq!(typed.cpu_model, "");
}

#[gpui_kit::test]
fn a_notice_about_updates_stays_until_its_tab_was_open(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("notice", cx);
    bench.ctrl.update(cx, |c, cx| {
        // The settings remember their last tab.
        c.open_hosts_modal(HostsTab::Updates, cx);
        c.close_modal(cx);
        c.updates.notice = Some("Approve again".into());
        c.open_run_task_modal(None, cx);
        c.close_modal(cx);
        c.open_hosts_modal(HostsTab::List, cx);
        c.close_modal(cx);
        assert!(c.updates.notice.is_some());
        c.open_hosts_modal(HostsTab::Updates, cx);
        assert!(c.updates.notice.is_some());
    });
    cx.run_until_parked();
    bench.ctrl.update(cx, |c, cx| {
        c.close_modal(cx);
        assert!(c.updates.notice.is_none());
    });
}

#[gpui_kit::test]
fn an_opened_log_survives_a_failed_poll(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("log", cx);
    bench.ctrl.update(cx, |c, cx| {
        c.set_main_window_open(true, cx);
        c.inspect_job_log("b".into(), "7".into(), cx);
        let key = c.log.key.clone();
        assert!(key.is_some());
        c.hosts[1].reachable = false;
        c.refresh_selected_log(cx);
        assert!(c.log.pinned && c.log.key == key);
        // Nothing reads the log of an offline machine, so nothing is loading.
        c.log.loading = true;
        c.inspect_job_log("b".into(), "8".into(), cx);
        assert!(!c.log.loading && c.log.pinned);
        // A machine that is not in the catalog any more takes its log with it.
        c.hosts.remove(1);
        c.refresh_selected_log(cx);
        assert!(!c.log.pinned && c.log.key.is_none());
    });
}

#[gpui_kit::test]
fn new_log_output_redraws_the_window(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("log-output", cx);
    let redrawn = std::rc::Rc::new(std::cell::Cell::new(false));
    let seen = redrawn.clone();
    let _watch = cx.update(|_, cx| cx.observe(&bench.view, move |_, _| seen.set(true)));
    bench.ctrl.update(cx, |_, cx| cx.emit(AppEvent::LogUpdated));
    cx.run_until_parked();
    assert!(redrawn.get());
}

#[gpui_kit::test]
fn clicking_a_failed_test_reveals_its_output_and_preserves_the_log(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::new("test-output", cx);
    let log = include_str!("../../screenshots/test-failure.txt");
    bench.ctrl.update(cx, |c, cx| {
        c.log.key = Some(("a".into(), "7".into()));
        c.log.text = log.into();
        c.log.tests = fleet_core::test_summary::parse_tests(log);
        cx.notify();
    });
    bench.view.update(cx, |view, cx| {
        view.dashboard = Dashboard::Machines;
        cx.notify();
    });
    cx.run_until_parked();
    let at = cx
        .debug_bounds("failed-test-0")
        .expect("test link")
        .center();
    cx.simulate_click(at, Modifiers::default());
    cx.run_until_parked();
    bench.ctrl.read_with(cx, |c, _| {
        let focused = &c.log.focus.as_ref().unwrap().text;
        assert!(focused.starts_with("---- ranking::exact_match stdout ----"));
        assert!(focused.contains("assertion"));
    });
    let back = cx
        .debug_bounds("back-to-log-end")
        .expect("back button")
        .center();
    cx.simulate_click(back, Modifiers::default());
    cx.run_until_parked();
    bench.ctrl.read_with(cx, |c, _| {
        assert!(c.log.focus.is_none());
        assert_eq!(c.log.text, log);
    });
    bench.ctrl.update(cx, |c, cx| {
        c.inspect_job_log("b".into(), "7".into(), cx);
        assert!(c.log.tests.is_none());
        assert!(c.log.focus.is_none());
    });
}

#[gpui_kit::test]
fn polling_preserves_a_pending_project_check_but_editing_replaces_it(cx: &mut TestAppContext) {
    use super::ProjectAccess;

    let (bench, cx) = Bench::new("slow-project", cx);
    bench.ctrl.update(cx, |c, _| {
        c.client = FleetClient::configured(
            Monitor::read_only(bench.dir.join("hosts.json"), bench.dir.join("ssh"), None),
            bench.dir.join("fleet"),
            String::new(),
            vec![],
        );
    });
    bench.view.update_in(cx, |view, window, cx| {
        view.run_form.sync_dir_input.update(cx, |input, cx| {
            input.set_value(bench.dir.display().to_string(), window, cx);
        });
    });
    cx.run_until_parked();
    bench.view.update(cx, |view, cx| {
        // Model a slow filesystem without a network mount or a timer.
        view.run_form.sync_before_run = true;
        view.run_form.project = ProjectAccess::Checking;
        view.project_check = Some(cx.spawn(async |_, _| std::future::pending::<()>().await));
    });
    bench
        .ctrl
        .update(cx, |_, cx| cx.emit(AppEvent::StatusUpdated));
    cx.run_until_parked();
    bench.view.update(cx, |view, cx| {
        assert!(matches!(view.run_form.project, ProjectAccess::Checking));
        view.check_project(true, cx);
    });
    cx.run_until_parked();
    bench.view.read_with(cx, |view, _| {
        assert!(matches!(view.run_form.project, ProjectAccess::Allowed(_)));
        assert!(view.project_check.is_none());
    });
}

#[gpui_kit::test]
fn inspecting_a_busy_candidate_closes_the_sheet_and_reveals_the_worker(cx: &mut TestAppContext) {
    use super::filters::MachineFilter;
    let (bench, cx) = Bench::new("inspect-candidate", cx);
    bench.ctrl.update(cx, |c, cx| {
        for h in &mut c.hosts {
            h.starting_jobs = h.effective_max_jobs();
        }
        c.open_run_task_modal(None, cx);
    });
    cx.run_until_parked();
    bench.view.update_in(cx, |view, window, cx| {
        view.machine_filter = MachineFilter::Available;
        view.inspect_candidate("b", window, cx);
    });
    cx.run_until_parked();
    bench.view.read_with(cx, |v, cx| {
        assert!(v.dashboard == Dashboard::Machines);
        assert!(v.machine_filter == MachineFilter::All);
        assert_eq!(v.controller.read(cx).selected_host, "b");
        assert_eq!(v.controller.read(cx).active_modal, ActiveModal::None);
        assert!(!v.controller.read(cx).busy_action);
    });
}

#[gpui_kit::test]
fn history_reruns_only_the_local_request_and_keeps_the_log_closed(cx: &mut TestAppContext) {
    rerun_from_history(0, cx);
}

#[gpui_kit::test]
fn a_job_far_down_the_history_runs_again_after_scrolling(cx: &mut TestAppContext) {
    rerun_from_history(300, cx);
}

/// Repeat a local job that has this many newer jobs above it.
fn rerun_from_history(newer: usize, cx: &mut TestAppContext) {
    use crate::controller::DockTab;
    use fleet_core::{HistoryJob, Language, ThemePreference};
    use std::os::unix::fs::PermissionsExt;

    let (bench, cx) = Bench::new(&format!("rerun-{newer}"), cx);
    let script = bench.dir.join("fleet");
    let recorded = bench.dir.join("requests");
    std::fs::write(
        &script,
        r#"#!/bin/sh
cd "${0%/*}" || exit 1
[ "$1" = run ] || exit 2
if [ -f requests ]; then id=next; else id=first; fi
printf '%s\n' "$@" >> requests
printf '{"ok":true,"host":"b","job_id":"%s"}\n' "$id"
"#,
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let request = RunTaskRequest {
        host: "b".into(),
        cmd: "printf '%s' 'original input'".into(),
        label: "local task".into(),
        cwd: "~/work".into(),
        groups: vec![],
        bg: false,
        exclusive: true,
        locks: vec![],
        sync_local_dir: None,
        capture_changes: false,
        queue_priority: None,
        prefer_measured: false,
        forecast_choice: false,
    };
    let original_worker = bench.ctrl.read_with(cx, |c, _| c.hosts[1].clone());
    bench
        .ctrl
        .update(cx, |c, cx| c.submit_run_task(request, None, cx));
    let wait = |cx: &mut VisualTestContext| {
        let until = Instant::now() + Duration::from_secs(5);
        while bench
            .ctrl
            .read_with(cx, |c, _| c.busy_action || c.is_polling)
        {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
            cx.run_until_parked();
        }
    };
    wait(cx);
    let original = std::fs::read_to_string(&recorded).unwrap();
    assert!(original.contains("original input"));
    bench.ctrl.update(cx, |c, cx| {
        let mut b = original_worker;
        let job = HistoryJob {
            host: "b".into(),
            id: "first".into(),
            cmd: "untrusted worker input".into(),
            exit_code: 1,
            ..Default::default()
        };
        b.history.push(job.clone());
        c.hosts = vec![b];
        let foreign = |id: String| HistoryJob { id, ..job.clone() };
        c.history = (0..newer).map(|n| foreign(format!("newer-{n}"))).collect();
        c.history.extend([job.clone(), foreign("foreign".into())]);
        c.last_error = None;
        c.toast = None;
        // A tab switch normally polls again and would replace the fixture.
        c.dock_tab = DockTab::History;
        cx.notify();
    });
    bench.view.update(cx, |view, cx| {
        view.dashboard = Dashboard::Machines;
        cx.notify();
    });
    cx.run_until_parked();
    if newer > 0 {
        long_lists::wheel_to_the_end(cx, "dock-body");
    }
    let button: &str = format!("history-rerun-{newer}").leak();
    let foreign: &str = format!("history-rerun-{}", newer + 1).leak();
    for lang in [Language::Ru, Language::En] {
        for theme in [ThemePreference::Dark, ThemePreference::Light] {
            bench.ctrl.update(cx, |c, cx| {
                c.language = lang;
                c.theme_preference = theme;
                cx.notify();
            });
            cx.run_until_parked();
            assert!(cx.debug_bounds(button).is_some());
            assert!(cx.debug_bounds(foreign).is_none());
        }
    }
    let at = cx.debug_bounds(button).unwrap().center();
    cx.simulate_click(at, Modifiers::default());
    wait(cx);
    bench
        .ctrl
        .read_with(cx, |c, _| assert_eq!(c.dock_tab, DockTab::History));
    assert_eq!(
        std::fs::read_to_string(recorded).unwrap(),
        original.repeat(2)
    );
}
