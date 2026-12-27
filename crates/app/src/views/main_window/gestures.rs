//! Real pointer and keyboard events against the views. They need the GPUI test support, so run
//! them with `cargo test -p fleet-app --features screenshots gestures`.
use super::{Dashboard, MainWindowView};
use crate::controller::{FleetController, HostsTab};
use fleet_core::{FleetClient, HostStatus, monitor::Monitor};
use gpui_kit::{
    AppContext, Entity, Modifiers, MouseButton, PinchEvent, Pixels, Point, ScrollDelta,
    ScrollEvent, TestAppContext, VisualTestContext, point, px, size,
};
use std::path::PathBuf;
use std::sync::Arc;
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
        cx.executor().allow_parking();
        let dir = std::env::temp_dir().join(format!("fleet-gestures-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let rows: Vec<_> = ["a", "b", "c", "d", "e", "f"]
            .map(|name| serde_json::json!({"name": name, "short_name": name, "os": "macos"}))
            .to_vec();
        std::fs::write(dir.join("hosts.json"), serde_json::to_vec(&rows).unwrap()).unwrap();
        let client = FleetClient::configured(
            Monitor::demo_at(dir.clone()),
            "/usr/bin/false".into(),
            String::new(),
            vec![],
        );
        let runtime = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .unwrap(),
        );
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
            ctrl.selected_host = "a".into();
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
    bench.drag(point(px(140.), px(260.)), point(px(140.), px(160.)), cx);
    bench.eventually(cx, |b| b.order() == "bacdef");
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
