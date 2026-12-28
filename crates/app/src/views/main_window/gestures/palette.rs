use super::*;
use fleet_core::{Language, ThemePreference};

fn setup<'a>(tag: &str, cx: &'a mut TestAppContext) -> (Bench, &'a mut VisualTestContext) {
    let (bench, cx) = Bench::new(tag, cx);
    cx.update(|_, cx| {
        crate::register_keybindings(cx);
        cx.set_reduce_motion(true);
    });
    (bench, cx)
}

fn keys(cx: &mut VisualTestContext, keys: &str) {
    cx.simulate_keystrokes(keys);
    cx.run_until_parked();
}

#[gpui_kit::test]
fn palette_filters_and_wraps_with_the_keyboard(cx: &mut TestAppContext) {
    let (bench, cx) = setup("palette-keys", cx);
    let auto = bench.ctrl.read_with(cx, |c, _| c.auto_refresh);
    keys(cx, "cmd-shift-p");
    assert!(cx.debug_bounds("palette-search").is_some());
    cx.simulate_input("run");
    cx.run_until_parked();
    assert!(cx.debug_bounds("command-Run").is_some());
    assert!(cx.debug_bounds("command-Tests").is_some());
    assert!(cx.debug_bounds("command-Find").is_none());
    keys(cx, "down down up enter");
    bench.ctrl.read_with(cx, |c, _| {
        assert_eq!(c.active_modal, ActiveModal::ParallelTests);
        assert_eq!(c.auto_refresh, auto);
        assert!(!c.parallel.busy);
    });
}

#[gpui_kit::test]
fn palette_preserves_search_and_selection_across_locale_theme_and_resize(cx: &mut TestAppContext) {
    let (bench, cx) = setup("palette-appearance", cx);
    keys(cx, "cmd-shift-p");
    cx.simulate_input("run");
    keys(cx, "down");
    for (language, theme, width, height) in [
        (Language::Ru, ThemePreference::Dark, 920., 620.),
        (Language::En, ThemePreference::Light, 1160., 800.),
        (Language::Ru, ThemePreference::Light, 920., 620.),
        (Language::En, ThemePreference::Dark, 920., 620.),
    ] {
        // Emit the same view events without writing macOS preferences.
        bench.ctrl.update(cx, |c, cx| {
            c.language = language;
            c.theme_preference = theme;
            cx.emit(AppEvent::LanguageChanged);
            cx.emit(AppEvent::ThemeChanged);
            cx.notify();
        });
        cx.simulate_resize(size(px(width), px(height)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("command-Find").is_none());
        let selected = cx.debug_bounds("command-Tests").unwrap();
        assert!(selected.bottom() < px(height) && selected.right() < px(width));
    }
    keys(cx, "enter");
    bench.ctrl.read_with(cx, |c, _| {
        assert_eq!(c.active_modal, ActiveModal::ParallelTests);
        assert!(!c.parallel.busy);
    });
}

#[gpui_kit::test]
fn palette_scroll_reaches_the_last_command_and_keeps_search_focus(cx: &mut TestAppContext) {
    let (bench, cx) = setup("palette-scroll", cx);
    keys(cx, "cmd-shift-p");
    let first = cx.debug_bounds("command-Run").unwrap();
    let bottom = cx.debug_bounds("command-Clean").unwrap().bottom();
    cx.simulate_event(ScrollEvent {
        position: first.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(-400.))),
        ..Default::default()
    });
    cx.run_until_parked();
    let last = cx.debug_bounds("command-Language").unwrap();
    assert_eq!(last.bottom(), bottom);
    cx.simulate_input("find");
    cx.run_until_parked();
    assert_eq!(
        cx.debug_bounds("command-Find").unwrap().center(),
        first.center()
    );
    assert!(cx.debug_bounds("command-Run").is_none());
    keys(cx, "enter");
    bench.view.update_in(cx, |view, window, cx| {
        assert!(
            view.machine_search
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
    });
}

#[gpui_kit::test]
fn palette_empty_results_and_escape_preserve_the_machine_filter(cx: &mut TestAppContext) {
    let (bench, cx) = setup("palette-focus", cx);
    keys(cx, "cmd-f");
    cx.simulate_input("a");
    keys(cx, "cmd-shift-p");
    cx.simulate_input("xyzzy");
    keys(cx, "up down enter");
    assert!(cx.debug_bounds("palette-empty").is_some());
    keys(cx, "escape");
    bench.view.update_in(cx, |view, window, cx| {
        let search = view.machine_search.read(cx);
        assert!(search.focus_handle(cx).is_focused(window));
        assert_eq!(search.value().as_ref(), "a");
        assert_eq!(view.controller.read(cx).active_modal, ActiveModal::None);
    });
    keys(cx, "cmd-shift-p");
    assert!(cx.debug_bounds("command-Run").is_some());
    cx.simulate_click(point(px(20.), px(400.)), Modifiers::default());
    cx.run_until_parked();
    bench
        .ctrl
        .read_with(cx, |c, _| assert_eq!(c.active_modal, ActiveModal::None));
}

#[gpui_kit::test]
fn palette_mouse_opens_the_run_form_and_respects_existing_sheets(cx: &mut TestAppContext) {
    let (bench, cx) = setup("palette-click", cx);
    cx.simulate_resize(size(px(920.), px(620.)));
    for language in [Language::En, Language::Ru] {
        for theme in [ThemePreference::Light, ThemePreference::Dark] {
            bench.ctrl.update(cx, |c, cx| {
                c.language = language;
                c.theme_preference = theme;
                cx.notify();
            });
            keys(cx, "cmd-shift-p");
            let at = cx.debug_bounds("command-Run").unwrap().center();
            assert!(at.y > px(0.) && at.y < px(620.));
            cx.simulate_click(at, Modifiers::default());
            cx.run_until_parked();
            keys(cx, "cmd-shift-p");
            bench.ctrl.read_with(cx, |c, _| {
                assert_eq!(c.active_modal, ActiveModal::RunTask);
                assert!(!c.busy_action);
            });
            keys(cx, "escape");
        }
    }
    keys(cx, "cmd-k");
    bench.ctrl.read_with(cx, |c, _| {
        assert_eq!(c.active_modal, ActiveModal::Clean);
        assert!(!c.cleanup.confirm_delete);
    });
}
