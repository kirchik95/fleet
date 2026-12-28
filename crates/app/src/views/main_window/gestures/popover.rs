use super::*;
use crate::views::{MENU_HEIGHT, MenuBarPopoverView};
use fleet_core::{Language, ThemePreference};
use gpui_kit::component::theme::Theme;

#[gpui_kit::test]
fn menu_startup_and_shortcuts_do_not_require_the_main_window(cx: &mut TestAppContext) {
    let (bench, main) = Bench::new("menu-silent", cx);
    main.update(|window, cx| {
        crate::register_keybindings(cx);
        cx.set_reduce_motion(true);
        crate::theme::FleetTheme::light().sync_kit_theme(cx);
        window.remove_window();
    });
    main.run_until_parked();
    assert!(cx.windows().is_empty());
    bench.ctrl.update(cx, |c, _| {
        c.theme_preference = ThemePreference::Dark;
        c.auto_refresh = true;
    });
    let ctrl = bench.ctrl.clone();
    let (_, menu) = cx.add_window_view(|window, cx| MenuBarPopoverView::new(ctrl, window, cx));
    menu.simulate_resize(size(px(386.), px(260.)));
    menu.run_until_parked();
    menu.update(|_, cx| assert!(Theme::global(cx).mode.is_dark()));
    assert!(menu.debug_bounds("pop-paused").is_none());
    menu.simulate_keystrokes("cmd-p");
    menu.run_until_parked();
    assert!(menu.debug_bounds("pop-paused").unwrap().right() <= px(386.));
    bench.ctrl.read_with(menu, |c, _| assert!(!c.auto_refresh));
    menu.simulate_keystrokes("cmd-p");
    menu.run_until_parked();
    assert!(menu.debug_bounds("pop-paused").is_none());
    bench.ctrl.read_with(menu, |c, _| assert!(c.auto_refresh));
    menu.simulate_keystrokes("escape");
    menu.run_until_parked();
    assert!(cx.windows().is_empty());
}

#[gpui_kit::test]
fn menu_resizes_and_dismisses_without_closing_a_sheet(cx: &mut TestAppContext) {
    let (bench, main) = Bench::new("menu-sheet", cx);
    main.update(|_, cx| {
        crate::register_keybindings(cx);
        cx.set_reduce_motion(true);
    });
    bench.ctrl.update(main, |c, cx| {
        c.hosts = serde_json::from_str(include_str!("../../../screenshots/workers.json")).unwrap();
        c.hosts[2].disk_free_gb = 12.;
        c.hosts[2].min_free_disk_gb = 15.;
        c.selected_host = c.hosts[0].name.clone();
        c.open_run_task_modal(None, cx);
    });
    let ctrl = bench.ctrl.clone();
    let (_, menu) = cx.add_window_view(|window, cx| MenuBarPopoverView::new(ctrl, window, cx));
    for language in [Language::En, Language::Ru] {
        for theme in [ThemePreference::Light, ThemePreference::Dark] {
            bench.ctrl.update(menu, |c, cx| {
                c.language = language;
                c.theme_preference = theme;
                cx.emit(AppEvent::LanguageChanged);
                cx.emit(AppEvent::ThemeChanged);
                cx.notify();
            });
            for height in [260., MENU_HEIGHT] {
                menu.simulate_resize(size(px(386.), px(height)));
                menu.run_until_parked();
                let run = menu.debug_bounds("pop-run-btn").unwrap();
                assert!(run.right() <= px(386.) && run.bottom() <= px(height));
                if height == MENU_HEIGHT {
                    let last = menu.debug_bounds("pop-host-2").unwrap();
                    assert!(last.bottom() < run.top());
                }
            }
        }
    }
    menu.simulate_keystrokes("escape");
    menu.run_until_parked();
    assert_eq!(cx.windows().len(), 1);
    bench
        .ctrl
        .read_with(cx, |c, _| assert_eq!(c.active_modal, ActiveModal::RunTask));
}
