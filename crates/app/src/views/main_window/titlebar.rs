use super::{Dashboard, MainWindowView};
use crate::assets::icons;
use crate::controller::HostsTab;
use crate::theme::FleetTheme;
use crate::views::controls::{mode_badge, refresh_hint};
use crate::views::design::{self, Action};
use fleet_core::{L10n, Language};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

impl MainWindowView {
    fn view_switch(&self, theme: &FleetTheme, cx: &Context<Self>) -> Stateful<Div> {
        let lang = self.controller.read(cx).language;
        let modes = [
            (
                Dashboard::Machines,
                icons::PANEL,
                L10n::pick(lang, "Машины", "Machines"),
            ),
            (Dashboard::Map, icons::MAP, L10n::pick(lang, "Схема", "Map")),
        ];
        div()
            .id("dashboard-tabs")
            .role(Role::TabList)
            .flex()
            .flex_shrink_0()
            .relative()
            .bg(theme.track_bg)
            .rounded(px(9.))
            .p(px(3.))
            .child(
                div()
                    .absolute()
                    .top(px(3.))
                    .w(px(100.))
                    .h(px(30.))
                    .rounded(px(6.))
                    .bg(theme.surface_selected)
                    .shadow_sm()
                    .with_spring(
                        "mode-position",
                        SpringAnimation::new(SpringConfig::new(650., 50., 1.))
                            .to(px(if self.dashboard == Dashboard::Map {
                                103.
                            } else {
                                3.
                            }))
                            .with_epsilon(0.1),
                        |el, x| el.left(x),
                    ),
            )
            .children(
                modes
                    .into_iter()
                    .enumerate()
                    .map(|(i, (mode, icon, label))| {
                        let on = self.dashboard == mode;
                        div()
                            .id(("view-mode", i))
                            .role(Role::Tab)
                            .aria_label(label)
                            .aria_selected(on)
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(7.))
                            .w(px(100.))
                            .h(px(30.))
                            .rounded(px(6.))
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if on { theme.text } else { theme.text_secondary })
                            .when(!on, |el| el.hover(|s| s.bg(theme.surface_hover)))
                            .child(svg().path(icon).size(px(16.)).text_color(if on {
                                theme.amber.fg
                            } else {
                                theme.text_secondary
                            }))
                            .child(label)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_dashboard(mode, cx);
                            }))
                    }),
            )
    }

    pub(super) fn render_titlebar(
        &self,
        compact: bool,
        theme: &FleetTheme,
        cx: &Context<Self>,
    ) -> Div {
        let ctrl = self.controller.read(cx);
        let lang = ctrl.language;
        let (online, total) = ctrl.online_count();
        let configured = !ctrl.needs_first_worker();
        let hygiene = ctrl.total_hygiene_issues();
        let ctrl_lang = self.controller.clone();
        let ctrl_refresh = self.controller.clone();
        let ctrl_clean = self.controller.clone();
        let ctrl_parallel = self.controller.clone();
        let ctrl_run = self.controller.clone();
        let ctrl_theme = self.controller.clone();
        let ctrl_monitor = self.controller.clone();
        let ctrl_manage = self.controller.clone();
        let refresh_tip = refresh_hint(lang, ctrl.auto_refresh);
        let button = |id: &'static str| {
            div()
                .id(id)
                .h(px(32.))
                .px(px(7.))
                .rounded(px(7.))
                .cursor_pointer()
                .hover(|s| s.bg(theme.surface_hover))
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.text_secondary)
        };
        div()
            .h(px(60.))
            .w_full()
            .flex_shrink_0()
            .bg(theme.surface)
            .border_b_1()
            .border_color(theme.border)
            .pl(px(88.))
            .pr(px(16.))
            .window_control_area(WindowControlArea::Drag)
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(design::brand(theme, 10.))
                    .child(
                        div()
                            .text_size(px(22.))
                            .font_weight(FontWeight::BOLD)
                            .child("Fleet"),
                    )
                    .child(mode_badge(ctrl.client.is_demo(), lang, theme))
                    .children(configured.then(|| {
                        button("titlebar-monitoring")
                            .tooltip(move |window, cx| {
                                Tooltip::new(L10n::pick(
                                    lang,
                                    "Открыть мониторинг",
                                    "Open monitoring",
                                ))
                                .build(window, cx)
                            })
                            .child(div().size(px(7.)).rounded_full().bg(if online > 0 {
                                theme.green.fg
                            } else {
                                theme.orange.fg
                            }))
                            .child(if compact {
                                format!("{online}/{total}")
                            } else {
                                match lang {
                                    Language::Ru => format!("{online} из {total} в сети"),
                                    Language::En => format!("{online} of {total} online"),
                                }
                            })
                            .on_click(move |_, _, cx| {
                                ctrl_monitor.update(cx, |c, cx| {
                                    c.open_hosts_modal(HostsTab::Monitoring, cx)
                                })
                            })
                    })),
            )
            .children(configured.then(|| self.view_switch(theme, cx)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(3.))
                    .child(
                        button("titlebar-refresh-btn")
                            .role(Role::Button)
                            .aria_label(refresh_tip)
                            .tooltip(move |window, cx| Tooltip::new(refresh_tip).build(window, cx))
                            .child(svg().path(icons::REFRESH).size(px(14.)).text_color(
                                if ctrl.is_polling {
                                    theme.amber.fg
                                } else {
                                    theme.text_secondary
                                },
                            ))
                            .child(if compact && ctrl.auto_refresh {
                                ""
                            } else if !ctrl.auto_refresh {
                                L10n::pick(lang, "Пауза", "Paused")
                            } else {
                                L10n::pick(lang, "Авто", "Auto")
                            })
                            .on_click(move |ev, _, cx| {
                                ctrl_refresh.update(cx, |c, cx| {
                                    if ev.modifiers().shift {
                                        c.toggle_auto_refresh(cx)
                                    } else {
                                        c.refresh_status(cx)
                                    }
                                })
                            }),
                    )
                    .children(configured.then(|| {
                        button("titlebar-clean-btn")
                            .text_color(theme.text)
                            .child(L10n::pick(lang, "Очистка", "Clean"))
                            .when(hygiene > 0, |el| {
                                el.child(
                                    div()
                                        .px(px(5.))
                                        .py(px(2.))
                                        .rounded(px(4.))
                                        .bg(theme.amber.bg)
                                        .text_color(theme.amber.fg)
                                        .child(hygiene.to_string()),
                                )
                            })
                            .on_click(move |_, _, cx| {
                                ctrl_clean.update(cx, |c, cx| c.open_clean_modal(cx))
                            })
                    }))
                    .child(
                        button("titlebar-lang-btn")
                            .role(Role::Button)
                            .aria_label(L10n::pick(lang, "Сменить язык", "Switch language"))
                            .tooltip(move |window, cx| {
                                Tooltip::new(L10n::pick(
                                    lang,
                                    "Switch to English · ⌘L",
                                    "Переключить на русский · ⌘L",
                                ))
                                .build(window, cx)
                            })
                            .child(lang.badge())
                            .on_click(move |_, _, cx| {
                                ctrl_lang.update(cx, |c, cx| c.toggle_language(cx))
                            }),
                    )
                    .child(
                        button("titlebar-theme-btn")
                            .role(Role::Button)
                            .aria_label(L10n::pick(lang, "Сменить тему", "Switch theme"))
                            .tooltip(move |window, cx| {
                                Tooltip::new(L10n::pick(
                                    lang,
                                    "Сменить тему · ⌘T",
                                    "Switch theme · ⌘T",
                                ))
                                .build(window, cx)
                            })
                            .child(
                                svg()
                                    .path(if theme.is_dark {
                                        icons::THEME_MOON
                                    } else {
                                        icons::THEME_SUN
                                    })
                                    .size(px(16.))
                                    .text_color(theme.text_secondary),
                            )
                            .on_click(move |_, _, cx| {
                                ctrl_theme.update(cx, |c, cx| c.cycle_theme(cx))
                            }),
                    )
                    .child(
                        button("titlebar-settings")
                            .role(Role::Button)
                            .aria_label(L10n::pick(lang, "Настройки", "Settings"))
                            .tooltip(move |window, cx| {
                                Tooltip::new(L10n::pick(lang, "Настройки · ⌘,", "Settings · ⌘,"))
                                    .build(window, cx)
                            })
                            .child(
                                svg()
                                    .path(icons::SETTINGS)
                                    .size(px(16.))
                                    .text_color(theme.text),
                            )
                            .on_click(move |_, _, cx| {
                                ctrl_manage
                                    .update(cx, |c, cx| c.open_hosts_modal(HostsTab::List, cx))
                            }),
                    )
                    .children(
                        configured.then(|| div().mx(px(7.)).w(px(1.)).h(px(22.)).bg(theme.border)),
                    )
                    .children(configured.then(|| {
                        let badge = crate::views::parallel_sheet::badge(ctrl, theme);
                        button("titlebar-tests")
                            .debug_selector(|| "titlebar-tests".into())
                            .text_color(theme.text)
                            .when(compact && badge.is_some(), |btn| {
                                btn.flex_col()
                                    .justify_center()
                                    .gap(px(1.))
                                    .line_height(px(14.))
                            })
                            .child(L10n::pick(lang, "Тесты", "Tests"))
                            .children(badge)
                            .when(ctrl.parallel.busy, |btn| {
                                btn.child(div().size(px(6.)).rounded_full().bg(theme.amber.fg))
                            })
                            .on_click(move |_, _, cx| {
                                ctrl_parallel.update(cx, |c, cx| c.open_parallel(cx));
                            })
                    }))
                    .children(configured.then(|| {
                        design::button("titlebar-run-btn", Action::Primary, theme)
                            .debug_selector(|| "titlebar-run-btn".into())
                            .child(
                                svg()
                                    .path(icons::PLUS)
                                    .size(px(13.))
                                    .text_color(rgb(0x17191D)),
                            )
                            .child(if compact {
                                L10n::pick(lang, "Запуск", "Run")
                            } else {
                                L10n::pick(lang, "Новая задача", "New task")
                            })
                            .on_click(move |_, _, cx| {
                                ctrl_run.update(cx, |c, cx| c.open_run_task_modal(None, cx))
                            })
                    })),
            )
    }
}
