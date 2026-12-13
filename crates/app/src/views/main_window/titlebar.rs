use super::MainWindowView;
use crate::assets::icons;
use crate::controller::HostsTab;
use crate::theme::{FleetTheme, MONO_FONT};
use crate::views::controls::mode_badge;
use fleet_core::L10n;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

impl MainWindowView {
    pub(super) fn render_titlebar(&self, theme: &FleetTheme, cx: &Context<Self>) -> Div {
        let ctrl = self.controller.read(cx);
        let lang = ctrl.language;
        let (online, total) = ctrl.online_count();
        let streams = ctrl
            .hosts
            .iter()
            .filter(|h| h.transport == "daemon")
            .count();
        let source = if streams > 0 {
            format!("{} {streams}/{total}", L10n::pick(lang, "поток", "stream"))
        } else {
            format!("{:.2}s", ctrl.probe_ms as f64 / 1000.0)
        };
        let hygiene = ctrl.total_hygiene_issues();
        let auto_on = ctrl.auto_refresh;
        let is_polling = ctrl.is_polling;
        let theme_label = L10n::theme_label(lang, ctrl.theme_preference);

        let ctrl_lang = self.controller.clone();
        let ctrl_refresh = self.controller.clone();
        let ctrl_clean = self.controller.clone();
        let ctrl_run = self.controller.clone();
        let ctrl_theme = self.controller.clone();
        let ctrl_monitor = self.controller.clone();

        div()
            .h(px(48.0))
            .w_full()
            .flex_shrink_0()
            .bg(theme.chrome_bg)
            .border_b_1()
            .border_color(theme.border)
            .pl(px(82.0))
            .pr(px(14.0))
            .window_control_area(WindowControlArea::Drag)
            .flex()
            .items_center()
            .justify_between()
            // Left: separator + brand + online pill
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(div().w(px(1.0)).h(px(18.0)).bg(theme.border_strong))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                svg()
                                    .path(if theme.is_dark {
                                        icons::BRAND_DARK
                                    } else {
                                        icons::BRAND_LIGHT
                                    })
                                    .size(px(16.0)),
                            )
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(theme.text)
                                    .child("Fleet Next"),
                            )
                            .child(mode_badge(ctrl.client.is_demo(), lang, theme)),
                    )
                    .child(
                        div()
                            .id("titlebar-monitoring")
                            .when(!ctrl.client.is_demo(), |el| {
                                el.cursor_pointer()
                                    .hover(|style| style.bg(theme.surface_hover))
                                    .on_click(move |_, _, cx| {
                                        ctrl_monitor.update(cx, |c, cx| {
                                            c.open_hosts_modal(HostsTab::Monitoring, cx)
                                        })
                                    })
                            })
                            .px(px(9.0))
                            .py(px(4.0))
                            .rounded(px(6.0))
                            .bg(theme.surface)
                            .border_1()
                            .border_color(theme.border)
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(div().size(px(7.0)).rounded_full().bg(if online > 0 {
                                theme.green.fg
                            } else {
                                theme.orange.fg
                            }))
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.text)
                                    .child(L10n::online_count(lang, online, total)),
                            )
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .child(format!("· {source}")),
                            ),
                    ),
            )
            // Right: language toggle + theme toggle + auto refresh + Clean + Run Task
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("titlebar-lang-btn")
                            .h(px(28.0))
                            .px(px(9.0))
                            .rounded(px(7.0))
                            .bg(theme.surface)
                            .border_1()
                            .border_color(theme.border)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.surface_hover))
                            .flex()
                            .items_center()
                            .justify_center()
                            .font_family(MONO_FONT)
                            .text_size(px(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_secondary)
                            .child(lang.badge())
                            .on_click(move |_, _, cx| {
                                ctrl_lang.update(cx, |c, cx| c.toggle_language(cx));
                            }),
                    )
                    .child(
                        div()
                            .id("titlebar-theme-btn")
                            .h(px(28.0))
                            .px(px(9.0))
                            .rounded(px(7.0))
                            .bg(theme.surface)
                            .border_1()
                            .border_color(theme.border)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.surface_hover))
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .child(
                                svg()
                                    .path(if theme.is_dark {
                                        icons::THEME_MOON
                                    } else {
                                        icons::THEME_SUN
                                    })
                                    .size(px(12.0))
                                    .text_color(theme.text_secondary),
                            )
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.0))
                                    .text_color(theme.text_secondary)
                                    .child(theme_label),
                            )
                            .on_click(move |_, _, cx| {
                                ctrl_theme.update(cx, |c, cx| c.cycle_theme(cx));
                            }),
                    )
                    .child(
                        div()
                            .id("titlebar-refresh-btn")
                            .h(px(28.0))
                            .px(px(10.0))
                            .rounded(px(7.0))
                            .bg(theme.surface)
                            .border_1()
                            .border_color(theme.border)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.surface_hover))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(svg().path(icons::REFRESH).size(px(12.0)).text_color(
                                if is_polling {
                                    theme.orange.fg
                                } else {
                                    theme.text_secondary
                                },
                            ))
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.text_secondary)
                                    .child(if !auto_on {
                                        L10n::pick(lang, "Пауза", "Paused")
                                    } else if is_polling {
                                        L10n::pick(lang, "Опрос…", "Sync…")
                                    } else {
                                        L10n::pick(lang, "Авто", "Auto")
                                    }),
                            )
                            .on_click(move |ev, _, cx| {
                                if ev.modifiers().shift {
                                    ctrl_refresh.update(cx, |c, cx| c.toggle_auto_refresh(cx));
                                } else {
                                    ctrl_refresh.update(cx, |c, cx| c.refresh_status(cx));
                                }
                            }),
                    )
                    .child(
                        div()
                            .id("titlebar-clean-btn")
                            .h(px(28.0))
                            .px(px(10.0))
                            .rounded(px(7.0))
                            .bg(theme.surface)
                            .border_1()
                            .border_color(theme.border)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.surface_hover))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.text)
                                    .child(L10n::pick(lang, "Очистка", "Clean")),
                            )
                            .when(hygiene > 0, |el| {
                                el.child(
                                    div()
                                        .min_w(px(18.0))
                                        .h(px(18.0))
                                        .px(px(5.0))
                                        .rounded_full()
                                        .bg(theme.amber.bg)
                                        .border_1()
                                        .border_color(theme.amber.border)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .font_family(MONO_FONT)
                                        .text_size(px(10.0))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(theme.amber.fg)
                                        .child(hygiene.to_string()),
                                )
                            })
                            .on_click(move |_, _, cx| {
                                ctrl_clean.update(cx, |c, cx| c.open_clean_modal(cx));
                            }),
                    )
                    .child(
                        div()
                            .id("titlebar-run-btn")
                            .h(px(28.0))
                            .px(px(12.0))
                            .rounded(px(7.0))
                            .bg(theme.primary_btn_bg)
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                svg()
                                    .path(icons::PLUS)
                                    .size(px(11.0))
                                    .text_color(theme.primary_btn_fg),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.primary_btn_fg)
                                    .child(L10n::pick(lang, "Запуск", "Run Task")),
                            )
                            .on_click(move |_, _, cx| {
                                ctrl_run.update(cx, |c, cx| c.open_run_task_modal(None, cx));
                            }),
                    ),
            )
    }
}
