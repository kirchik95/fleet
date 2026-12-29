pub mod actions;
pub mod assets;
pub mod controller;
#[cfg(feature = "screenshots")]
pub mod screenshots;
mod selection;
pub mod theme;
pub mod views;

use crate::actions::*;
use crate::assets::FleetAssets;
use crate::controller::{AppEvent, FleetController, HostsTab};
use crate::views::{MainWindowView, MenuBarPopoverView};
use fleet_core::{L10n, Language};
use fleet_macos::{StatusBarAnchor, StatusBarController};
use gpui_kit::*;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Default)]
struct WindowHandles {
    main: Option<AnyWindowHandle>,
    popover: Option<AnyWindowHandle>,
}

pub fn run(client: fleet_core::FleetClient) {
    let args: Vec<String> = std::env::args().collect();
    let silent = args.iter().any(|a| a == "--silent" || a == "--background");

    let runtime = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(4)
            .enable_all()
            .build()
            .expect("create tokio runtime"),
    );

    let app = gpui_kit::application().with_assets(FleetAssets);
    let handles: Rc<RefCell<WindowHandles>> = Rc::new(RefCell::new(WindowHandles::default()));
    let controller_slot: Rc<RefCell<Option<Entity<FleetController>>>> = Rc::new(RefCell::new(None));

    let ctrl_reopen = controller_slot.clone();
    let handles_reopen = handles.clone();
    app.on_reopen(move |cx| {
        if let Some(ctrl) = ctrl_reopen.borrow().clone() {
            open_or_focus_main_window(&ctrl, &handles_reopen, cx);
        }
    });

    app.run(move |cx: &mut App| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(fleet_macos::workspace::reduce_motion());
        register_keybindings(cx);

        let (status_bar, status_bar_rx) = match StatusBarController::new() {
            Some((sb, rx)) => (Some(sb), Some(rx)),
            None => (None, None),
        };

        let controller = cx.new(|_| FleetController::new(runtime.clone(), status_bar, client));
        *controller_slot.borrow_mut() = Some(controller.clone());

        let windows = handles.clone();
        let ctrl_closed = controller.clone();
        cx.on_window_closed(move |cx, id| {
            let mut windows = windows.borrow_mut();
            if windows.main.is_some_and(|handle| handle.window_id() == id) {
                windows.main = None;
                ctrl_closed.update(cx, |ctrl, cx| {
                    ctrl.close_modal(cx);
                    ctrl.set_main_window_open(false, cx);
                });
            }
        })
        .detach();

        let init_lang = controller.read(cx).language;
        install_menus(init_lang, cx);

        controller.update(cx, |ctrl, cx| ctrl.start_polling(cx));

        let ctrl_quit = controller.clone();
        cx.on_action(move |_: &Quit, cx| {
            ctrl_quit.update(cx, FleetController::request_quit);
        });

        let ctrl_main = controller.clone();
        let handles_main = handles.clone();
        cx.on_action(move |_: &OpenMainWindow, cx| {
            open_or_focus_main_window(&ctrl_main, &handles_main, cx);
        });

        let ctrl_settings = controller.clone();
        let settings_windows = handles.clone();
        cx.on_action(move |_: &OpenSettings, cx| {
            open_or_focus_main_window(&ctrl_settings, &settings_windows, cx);
            ctrl_settings.update(cx, |c, cx| c.open_hosts_modal(HostsTab::List, cx));
        });

        // The Actions menu is also available when the main window is closed.
        let ctrl_palette = controller.clone();
        let palette_windows = handles.clone();
        cx.on_action(move |_: &OpenCommandPalette, cx| {
            open_or_focus_main_window(&ctrl_palette, &palette_windows, cx);
            ctrl_palette.update(cx, |c, cx| c.open_command_palette(cx));
        });

        let ctrl_lang = controller.clone();
        cx.on_action(move |_: &ToggleLanguage, cx| {
            ctrl_lang.update(cx, |c, cx| c.toggle_language(cx));
        });

        let ctrl_theme = controller.clone();
        cx.on_action(move |_: &CycleTheme, cx| {
            ctrl_theme.update(cx, |c, cx| c.cycle_theme(cx));
        });

        let ctrl_sub = controller.clone();
        let handles_sub = handles.clone();
        cx.subscribe(&controller, move |_, event: &AppEvent, cx| match event {
            AppEvent::OpenMainWindow => {
                open_or_focus_main_window(&ctrl_sub, &handles_sub, cx);
            }
            AppEvent::LanguageChanged => {
                let lang = ctrl_sub.read(cx).language;
                install_menus(lang, cx);
            }
            _ => {}
        })
        .detach();

        if let Some(mut rx) = status_bar_rx {
            let ctrl_sb = controller.clone();
            let handles_sb = handles.clone();
            cx.spawn(async move |cx| {
                while let Some(anchor) = rx.recv().await {
                    cx.update(|cx| {
                        toggle_menu_bar_popover(anchor, &ctrl_sb, &handles_sb, cx);
                    });
                }
            })
            .detach();
        }

        if !silent {
            open_or_focus_main_window(&controller, &handles, cx);
        }
    });
}

fn register_keybindings(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-0", OpenMainWindow, None),
        KeyBinding::new("cmd-r", RefreshNow, None),
        KeyBinding::new("cmd-f", FindMachine, None),
        KeyBinding::new("cmd-n", OpenRunTaskSheet, None),
        KeyBinding::new("cmd-shift-m", ShowForecastMap, None),
        KeyBinding::new("cmd-k", OpenCleanSheet, None),
        KeyBinding::new("cmd-,", OpenSettings, None),
        KeyBinding::new("cmd-t", CycleTheme, None),
        KeyBinding::new("cmd-l", ToggleLanguage, None),
        KeyBinding::new("cmd-p", ToggleAutoRefresh, None),
        KeyBinding::new("cmd-shift-p", OpenCommandPalette, None),
        KeyBinding::new("escape", CloseModal, None),
    ]);
}

fn install_menus(lang: Language, cx: &mut App) {
    cx.set_menus(vec![
        Menu {
            name: "Fleet Next".into(),
            items: vec![
                MenuItem::action(
                    L10n::pick(lang, "Открыть Fleet Next", "Open Fleet Next"),
                    OpenMainWindow,
                ),
                MenuItem::action(L10n::pick(lang, "Настройки…", "Settings…"), OpenSettings),
                MenuItem::separator(),
                MenuItem::action(
                    L10n::pick(
                        lang,
                        "Сменить тему (Авто/Светлая/Тёмная)",
                        "Switch Theme (Auto/Light/Dark)",
                    ),
                    CycleTheme,
                ),
                MenuItem::action(
                    L10n::pick(lang, "Сменить язык (RU / EN)", "Switch Language (RU / EN)"),
                    ToggleLanguage,
                ),
                MenuItem::separator(),
                MenuItem::action(
                    L10n::pick(lang, "Выйти из Fleet Next", "Quit Fleet Next"),
                    Quit,
                ),
            ],
            disabled: false,
        },
        Menu {
            name: L10n::pick(lang, "Действия", "Actions").into(),
            items: vec![
                MenuItem::action(
                    L10n::pick(lang, "Палитра команд…", "Command Palette…"),
                    OpenCommandPalette,
                ),
                MenuItem::separator(),
                MenuItem::action(
                    L10n::pick(lang, "Обновить сейчас", "Refresh Now"),
                    RefreshNow,
                ),
                MenuItem::action(
                    L10n::pick(
                        lang,
                        "Пауза / Автообновление",
                        "Pause / Resume Auto Refresh",
                    ),
                    ToggleAutoRefresh,
                ),
                MenuItem::separator(),
                MenuItem::action(
                    L10n::pick(lang, "Запустить задачу…", "Run Task…"),
                    OpenRunTaskSheet,
                ),
                MenuItem::action(
                    L10n::pick(lang, "Очистка и гигиена…", "Clean & Hygiene…"),
                    OpenCleanSheet,
                ),
                MenuItem::action(
                    L10n::pick(lang, "Управление машинами…", "Manage Machines…"),
                    OpenHostsSheet,
                ),
            ],
            disabled: false,
        },
    ]);
}

fn open_or_focus_main_window(
    controller: &Entity<FleetController>,
    handles: &Rc<RefCell<WindowHandles>>,
    cx: &mut App,
) {
    cx.activate(true);
    if let Some(handle) = handles.borrow().main
        && handle
            .update(cx, |_, window, _| {
                window.activate_window();
            })
            .is_ok()
    {
        return;
    }

    let bounds = Bounds::centered(None, size(px(1160.0), px(800.0)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(920.0), px(620.0))),
        titlebar: Some(TitlebarOptions {
            title: None,
            appears_transparent: true,
            traffic_light_position: Some(point(px(18.0), px(24.0))),
        }),
        ..Default::default()
    };

    let ctrl = controller.clone();
    if let Ok((handle, _)) = gpui_kit::open_window(options, cx, move |window, cx| {
        cx.new(|cx| MainWindowView::new(ctrl, window, cx))
    }) {
        handles.borrow_mut().main = Some(handle);
        controller.update(cx, |ctrl, cx| ctrl.set_main_window_open(true, cx));
    }
}

fn toggle_menu_bar_popover(
    anchor: StatusBarAnchor,
    controller: &Entity<FleetController>,
    handles: &Rc<RefCell<WindowHandles>>,
    cx: &mut App,
) {
    let current = handles.borrow_mut().popover.take();
    if let Some(handle) = current {
        let was_open = handle
            .update(cx, |_, window, _| {
                window.remove_window();
            })
            .is_ok();
        if was_open {
            return;
        }
    }

    cx.activate(true);
    let width = 386.0_f64;
    let height = f64::from(views::MENU_HEIGHT).min((anchor.screen_height - 64.).max(260.));
    let x = (anchor.center_x - width / 2.0)
        .max(8.0)
        .min((anchor.screen_width - width - 8.0).max(8.0));
    let y = anchor.bottom_y.max(24.0);

    let bounds = Bounds {
        origin: point(px(x as f32), px(y as f32)),
        size: size(px(width as f32), px(height as f32)),
    };

    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        display_id: anchor.display.map(|id| DisplayId::new(id.into())),
        titlebar: None,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        ..Default::default()
    };

    let ctrl = controller.clone();
    if let Ok((handle, _)) = gpui_kit::open_window(options, cx, move |window, cx| {
        cx.new(|cx| MenuBarPopoverView::new(ctrl, window, cx))
    }) {
        handles.borrow_mut().popover = Some(handle);
    }
}
