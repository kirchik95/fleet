use super::MainWindowView;
use crate::controller::DockTab;
use crate::theme::{FleetTheme, MONO_FONT};
use fleet_core::{HostStatus, L10n, Language, format_duration};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

impl MainWindowView {
    pub(super) fn render_bottom_dock(
        &self,
        host: &HostStatus,
        lang: Language,
        theme: &FleetTheme,
        cx: &Context<Self>,
    ) -> Div {
        let ctrl = self.controller.read(cx);
        let active_tab = ctrl.dock_tab;
        let console = FleetTheme::dark();
        let theme = if active_tab == DockTab::LiveLog {
            &console
        } else {
            theme
        };
        let history_len = ctrl.history.len();
        let rex_len = host.rex_blocks.len();

        let ctrl_tab_log = self.controller.clone();
        let ctrl_tab_hist = self.controller.clone();
        let ctrl_tab_rex = self.controller.clone();

        let right_hint = match active_tab {
            DockTab::LiveLog => ctrl
                .log
                .key
                .as_ref()
                .map(|(name, id)| format!("{} · {id}.log", ctrl.title(name)))
                .unwrap_or_else(|| {
                    L10n::pick(lang, "нет активного лога", "no active log").to_string()
                }),
            DockTab::History => L10n::pick(
                lang,
                "все хосты · последние запуски",
                "all hosts · recent fleet runs",
            )
            .to_string(),
            DockTab::RexTabs => format!(
                "{} · {}",
                host.rex.as_deref().unwrap_or(host.title()),
                L10n::pick(lang, "активные вкладки", "active blocks")
            ),
        };

        let body = match active_tab {
            DockTab::LiveLog => self.live_log.clone().into_any_element(),
            DockTab::History => {
                if ctrl.history.is_empty() {
                    div()
                        .font_family(MONO_FONT)
                        .text_size(px(13.))
                        .text_color(theme.text_muted)
                        .child(L10n::pick(
                            lang,
                            "Завершённых задач пока нет.",
                            "No completed tasks yet.",
                        ))
                        .into_any_element()
                } else {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .children(ctrl.history.iter().take(20).enumerate().map(|(idx, j)| {
                            let ok = j.exit_code == 0;
                            let ctrl_open = self.controller.clone();
                            let host_c = j.host.clone();
                            let id_c = j.id.clone();
                            let caller = if j.caller.is_empty() {
                                "user"
                            } else {
                                j.caller.as_str()
                            };
                            let title = if j.project.is_empty() {
                                j.label.clone()
                            } else {
                                format!("{} / {}", j.project, j.label)
                            };
                            div()
                                .id(("history-row", idx))
                                .py(px(5.0))
                                .px(px(6.0))
                                .rounded(px(5.0))
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.surface_hover))
                                .flex()
                                .items_center()
                                .gap(px(12.0))
                                .on_click(move |_, _, cx| {
                                    ctrl_open.update(cx, |c, cx| {
                                        c.inspect_job_log(host_c.clone(), id_c.clone(), cx)
                                    });
                                })
                                .child(
                                    div()
                                        .min_w(px(48.0))
                                        .flex_shrink_0()
                                        .font_family(MONO_FONT)
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if ok {
                                            theme.green.fg
                                        } else {
                                            theme.orange.fg
                                        })
                                        .child(format!("exit {}", j.exit_code)),
                                )
                                .child(crate::views::host_column(ctrl.title(&j.host), theme))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .font_family(MONO_FONT)
                                        .text_size(px(13.))
                                        .text_color(theme.text)
                                        .child(format!("[{caller}] {title}")),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .font_family(MONO_FONT)
                                        .text_size(px(11.0))
                                        .text_color(theme.text_muted)
                                        .child(format_duration(j.duration_s)),
                                )
                        }))
                        .into_any_element()
                }
            }
            DockTab::RexTabs => {
                if host.rex_blocks.is_empty() {
                    div()
                        .font_family(MONO_FONT)
                        .text_size(px(13.))
                        .text_color(theme.text_muted)
                        .child(L10n::pick(
                            lang,
                            "На этой машине нет именованных вкладок Rex.",
                            "No active named Rex tabs on this host.",
                        ))
                        .into_any_element()
                } else {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .children(host.rex_blocks.iter().map(|b| {
                            div()
                                .py(px(5.0))
                                .flex()
                                .items_center()
                                .gap(px(12.0))
                                .child(
                                    div()
                                        .px(px(6.0))
                                        .py(px(2.0))
                                        .rounded(px(4.0))
                                        .bg(theme.amber.bg)
                                        .font_family(MONO_FONT)
                                        .text_size(px(10.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.amber.fg)
                                        .child(b.session.clone()),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .font_family(MONO_FONT)
                                        .text_size(px(13.))
                                        .text_color(theme.text)
                                        .child(b.label.clone()),
                                )
                                .child(
                                    div()
                                        .font_family(MONO_FONT)
                                        .text_size(px(10.5))
                                        .text_color(theme.text_muted)
                                        .child(format!("win {} · {}", b.window, b.id)),
                                )
                        }))
                        .into_any_element()
                }
            }
        };

        div()
            .h(relative(0.26))
            .min_h(px(142.))
            .mx(px(26.))
            .mb(px(20.))
            .rounded(px(10.))
            .overflow_hidden()
            .flex_shrink_0()
            .bg(if active_tab == DockTab::LiveLog {
                rgb(crate::views::design::CONSOLE).into()
            } else {
                theme.surface_dock
            })
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(42.0))
                    .px(px(16.0))
                    .border_b_1()
                    .border_color(theme.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex_shrink_0()
                            .h_full()
                            .flex()
                            .items_center()
                            .gap(px(20.0))
                            .child(render_dock_tab(
                                "dock-tab-log",
                                L10n::pick(lang, "Журнал", "Live log"),
                                active_tab == DockTab::LiveLog,
                                true,
                                theme,
                                move |_, _, cx| {
                                    ctrl_tab_log
                                        .update(cx, |c, cx| c.set_dock_tab(DockTab::LiveLog, cx));
                                },
                            ))
                            .child(render_dock_tab(
                                "dock-tab-history",
                                &format!(
                                    "{} ({history_len})",
                                    L10n::pick(lang, "История", "History")
                                ),
                                active_tab == DockTab::History,
                                false,
                                theme,
                                move |_, _, cx| {
                                    ctrl_tab_hist
                                        .update(cx, |c, cx| c.set_dock_tab(DockTab::History, cx));
                                },
                            ))
                            .when(ctrl.rex, |el| {
                                el.child(render_dock_tab(
                                    "dock-tab-rex",
                                    &format!(
                                        "{} ({rex_len})",
                                        L10n::pick(lang, "Вкладки Rex", "Rex Tabs")
                                    ),
                                    active_tab == DockTab::RexTabs,
                                    false,
                                    theme,
                                    move |_, _, cx| {
                                        ctrl_tab_rex.update(cx, |c, cx| {
                                            c.set_dock_tab(DockTab::RexTabs, cx)
                                        });
                                    },
                                ))
                            }),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .ml(px(12.))
                            .font_family(MONO_FONT)
                            .text_size(px(10.5))
                            .text_color(theme.text_secondary)
                            .child(right_hint),
                    ),
            )
            .child(
                div()
                    .id("dock-body-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(16.0))
                    .py(px(8.0))
                    .child(crate::views::design::enter(
                        ("dock-entry", active_tab as usize),
                        div().relative().child(body),
                    )),
            )
    }
}
fn render_dock_tab(
    id: &'static str,
    label: &str,
    active: bool,
    show_live_dot: bool,
    theme: &FleetTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .h_full()
        .cursor_pointer()
        .border_b(px(2.0))
        .border_color(if active {
            if theme.is_dark {
                theme.accent()
            } else {
                theme.text
            }
        } else {
            rgba(0x00000000).into()
        })
        .flex()
        .items_center()
        .gap(px(6.0))
        .on_click(on_click)
        .when(show_live_dot && active, |el| {
            el.child(div().size(px(6.0)).rounded_full().bg(theme.accent()))
        })
        .child(
            div()
                .text_size(px(12.0))
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if active { theme.text } else { theme.text_muted })
                .child(label.to_string()),
        )
}
