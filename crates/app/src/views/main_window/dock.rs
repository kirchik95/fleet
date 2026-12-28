use super::MainWindowView;
use super::overview::{caller, title};
use crate::controller::DockTab;
use crate::theme::{FleetTheme, MONO_FONT};
use fleet_core::{HostStatus, L10n, Language};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

const GRIP: f32 = 14.;
const BOTTOM: f32 = 20.;
const MIN_DOCK: f32 = 100.;
const MIN_PROCESSES: f32 = 58.;

#[derive(Clone)]
struct ResizeDock;

impl Render for ResizeDock {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().cursor_row_resize()
    }
}

impl MainWindowView {
    pub(super) fn render_split_pane(
        &self,
        host: &HostStatus,
        lang: Language,
        theme: &FleetTheme,
        height: Pixels,
        cx: &Context<Self>,
    ) -> Div {
        let min_dock = if self.controller.read(cx).dock_tab == DockTab::History {
            // Leave room for the filters and at least one row.
            142.
        } else {
            MIN_DOCK
        };
        let dock = self
            .dock_height
            .unwrap_or_else(|| ((height - px(60.)) * 0.26).max(px(142.)));
        let hint = L10n::pick(
            lang,
            "Потяните, чтобы изменить высоту. Двойной щелчок вернёт исходный размер.",
            "Drag to resize. Double-click to reset the height.",
        );
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .on_drag_move(
                cx.listener(move |this, event: &DragMoveEvent<ResizeDock>, _, cx| {
                    let area = event.bounds;
                    let max =
                        (area.size.height - px(BOTTOM + GRIP + MIN_PROCESSES)).max(px(min_dock));
                    let requested = area.bottom() - event.event.position.y - px(BOTTOM + GRIP / 2.);
                    this.dock_height = Some(requested.clamp(px(min_dock), max));
                    cx.notify();
                }),
            )
            .child(
                self.render_processes_docker_section(host, lang, theme, cx)
                    .min_h(px(MIN_PROCESSES)),
            )
            .child(
                div()
                    .id("dock-resize")
                    .h(px(GRIP))
                    .mx(px(26.))
                    .flex_shrink_0()
                    .cursor_row_resize()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .hover(|s| s.bg(theme.surface_hover))
                    .child(
                        div()
                            .w(px(42.))
                            .h(px(4.))
                            .rounded_full()
                            .bg(theme.border_strong),
                    )
                    .tooltip(move |window, cx| Tooltip::new(hint).build(window, cx))
                    .on_drag(ResizeDock, |_, _, _, cx| cx.new(|_| ResizeDock))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, _, cx| {
                            if event.click_count == 2 {
                                this.dock_height = None;
                                cx.notify();
                            }
                        }),
                    ),
            )
            .child(
                self.render_bottom_dock(host, lang, theme, cx)
                    .h(dock)
                    .min_h(px(min_dock)),
            )
    }

    fn render_bottom_dock(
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
        let filtered = self.history_filters.active();
        let history = ctrl
            .history
            .iter()
            .enumerate()
            .filter(|(_, job)| self.history_filters.matches(job));
        let visible = if filtered {
            history.clone().count()
        } else {
            history_len
        };
        let history_count = if filtered {
            format!("{visible}/{history_len}")
        } else {
            history_len.to_string()
        };
        let rex_len = host.rex_blocks.len();

        let tab = |id, tab, label| {
            let ctrl = self.controller.clone();
            render_dock_tab(id, tab, label, active_tab == tab, theme)
                .on_click(move |_, _, cx| ctrl.update(cx, |c, cx| c.set_dock_tab(tab, cx)))
        };

        let right_hint = match active_tab {
            DockTab::LiveLog => ctrl
                .log
                .key
                .as_ref()
                .map(|(name, id)| format!("{} · {id}.log", ctrl.title(name)))
                .unwrap_or_else(|| {
                    L10n::pick(lang, "нет активного лога", "no active log").to_string()
                }),
            DockTab::Queue => L10n::pick(
                lang,
                "этот Mac · до конца ожидания",
                "this Mac · wait time left",
            )
            .to_owned(),
            DockTab::History => L10n::pick(
                lang,
                "Повтор · текущий сеанс приложения",
                "Run again · this app session only",
            )
            .to_string(),
            DockTab::RexTabs => format!(
                "{} · {}",
                host.rex.as_deref().unwrap_or(host.title()),
                L10n::pick(lang, "активные вкладки", "active blocks")
            ),
        };

        let body = match active_tab {
            DockTab::LiveLog => {
                let mut log = super::live_log::render(ctrl);
                if !host.reachable
                    && !matches!(host.transport.as_str(), "disabled" | "deferred")
                    && let Some((name, id)) = &ctrl.log.key
                    && name == &host.name
                {
                    let issue = fleet_core::cli::JobIssue::ConnectionLost;
                    let warning = div()
                        .text_size(px(12.))
                        .text_color(theme.orange.fg)
                        .child(issue.message(lang))
                        .when(!ctrl.client.is_demo(), |el| {
                            el.child(
                                div()
                                    .font_family(MONO_FONT)
                                    .child(issue.next_step(name, id)),
                            )
                        });
                    log = if ctrl.log.text.trim().is_empty() {
                        warning
                    } else {
                        div().child(warning).child(log)
                    };
                }
                log.into_any_element()
            }
            DockTab::Queue => self.queue_list(theme, cx),
            DockTab::History => {
                if visible == 0 {
                    div()
                        .debug_selector(|| "history-empty".into())
                        .font_family(MONO_FONT)
                        .text_size(px(13.))
                        .text_color(theme.text_secondary)
                        .child(if ctrl.history.is_empty() {
                            L10n::pick(
                                lang,
                                "Завершённых задач пока нет.",
                                "No completed tasks yet.",
                            )
                        } else {
                            L10n::pick(
                                lang,
                                "Нет задач с выбранными фильтрами.",
                                "No tasks match these filters.",
                            )
                        })
                        .into_any_element()
                } else {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .children(history.map(|(idx, j)| {
                            let issue = j.issue();
                            let rerun = ctrl.rerun_button(&j.host, &j.id);
                            let ok = issue.is_none();
                            let ctrl_open = self.controller.clone();
                            let host_c = j.host.clone();
                            let id_c = j.id.clone();
                            div()
                                .id(("history-row", idx))
                                .debug_selector(move || format!("history-row-{idx}"))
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
                                        .font_family(MONO_FONT)
                                        .text_size(px(13.))
                                        .text_color(theme.text)
                                        .child(div().truncate().child(format!(
                                            "[{}] {}",
                                            caller(&j.caller),
                                            title(&j.project, &j.label)
                                        )))
                                        .when_some(
                                            rerun.as_ref().filter(|b| b.enabled && b.confirming()),
                                            |row, action| {
                                                row.child(
                                                    div()
                                                        .text_size(px(11.))
                                                        .text_color(theme.orange.fg)
                                                        .child(action.hint.clone()),
                                                )
                                            },
                                        )
                                        .when_some(issue, |row, issue| {
                                            row.child(
                                                div()
                                                    .text_size(px(11.))
                                                    .text_color(theme.orange.fg)
                                                    .child(issue.message(lang)),
                                            )
                                        }),
                                )
                                .when_some(rerun, |el, action| {
                                    let cancel = (action.enabled && action.confirming())
                                        .then(|| action.clone());
                                    let hint = action.hint.clone();
                                    let controller = self.controller.clone();
                                    let host = j.host.clone();
                                    let id = j.id.clone();
                                    let style = if action.enabled {
                                        crate::views::design::Action::Secondary
                                    } else {
                                        crate::views::design::Action::Disabled
                                    };
                                    el.child(
                                        crate::views::design::button(
                                            ("history-rerun", idx),
                                            style,
                                            theme,
                                        )
                                        .debug_selector(move || format!("history-rerun-{idx}"))
                                        .h(px(24.))
                                        .px(px(8.))
                                        .text_size(px(12.))
                                        .child(action.label)
                                        .tooltip(move |window, cx| {
                                            Tooltip::new(hint.clone())
                                                .max_w(px(310.))
                                                .build(window, cx)
                                        })
                                        .on_click(
                                            move |event, _, cx| {
                                                cx.stop_propagation();
                                                if action.enabled && event.click_count() == 1 {
                                                    controller.update(cx, |c, cx| {
                                                        c.rerun(&host, &id, &action, false, cx)
                                                    });
                                                }
                                            },
                                        ),
                                    )
                                    .when_some(
                                        cancel,
                                        |row, action| {
                                            let controller = self.controller.clone();
                                            let host = j.host.clone();
                                            let id = j.id.clone();
                                            row.child(
                                                crate::views::design::button(
                                                    ("cancel-rerun-check", idx),
                                                    crate::views::design::Action::Secondary,
                                                    theme,
                                                )
                                                .h(px(24.))
                                                .text_size(px(12.))
                                                .child(L10n::pick(lang, "Отмена", "Cancel"))
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    controller.update(cx, |c, cx| {
                                                        c.rerun(&host, &id, &action, true, cx)
                                                    });
                                                }),
                                            )
                                        },
                                    )
                                })
                                .when(
                                    j.capture_changes == Some(true) && !ctrl.client.is_demo(),
                                    |el| {
                                        let controller = self.controller.clone();
                                        let host = j.host.clone();
                                        let id = j.id.clone();
                                        el.child(
                                            div()
                                                .id(("history-changes", idx))
                                                .flex_shrink_0()
                                                .cursor_pointer()
                                                .rounded(px(5.))
                                                .px(px(6.))
                                                .py(px(2.))
                                                .bg(theme.amber.bg)
                                                .text_color(theme.amber.fg)
                                                .text_size(px(12.))
                                                .child(L10n::pick(
                                                    lang,
                                                    "Скачать и открыть diff",
                                                    "Download & view diff",
                                                ))
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    controller.update(cx, |c, cx| {
                                                        c.review_changes(
                                                            host.clone(),
                                                            id.clone(),
                                                            cx,
                                                        )
                                                    });
                                                }),
                                        )
                                    },
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .font_family(MONO_FONT)
                                        .text_size(px(11.0))
                                        .text_color(theme.text_muted)
                                        .child(L10n::duration(lang, j.duration_s)),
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

        let summary = if active_tab == DockTab::LiveLog {
            ctrl.log
                .tests
                .as_ref()
                .map(|tests| self.render_test_results(tests, theme, cx))
        } else {
            None
        };
        // Changing the selected failure must also reset the vertical offset.
        let scroll_id = ctrl.log.focus.as_ref().map_or(0, |f| f.index + 1);
        div()
            .mx(px(26.))
            .mb(px(BOTTOM))
            .rounded(px(10.))
            .overflow_hidden()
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
                            .child(tab(
                                "dock-tab-log",
                                DockTab::LiveLog,
                                L10n::pick(lang, "Журнал", "Live log").into(),
                            ))
                            .child(tab(
                                "dock-tab-history",
                                DockTab::History,
                                format!(
                                    "{} ({history_count})",
                                    L10n::pick(lang, "История", "History")
                                ),
                            ))
                            .when(
                                !ctrl.client.is_demo()
                                    || !ctrl.queue.is_empty()
                                    || !ctrl.queue_state.drafts.is_empty()
                                    || !ctrl.queue_state.failures.is_empty()
                                    || active_tab == DockTab::Queue,
                                |el| {
                                    let count = ctrl.queue_state.failures.len();
                                    let button = tab(
                                        "dock-tab-queue",
                                        DockTab::Queue,
                                        format!(
                                            "{} ({})",
                                            L10n::pick(lang, "Очередь", "Queue"),
                                            ctrl.queue.len()
                                        ),
                                    );
                                    let drafts = ctrl.queue_state.drafts.len();
                                    let button = button.when(drafts > 0, |button| {
                                        button.child(
                                            div()
                                                .px(px(5.))
                                                .rounded_full()
                                                .text_size(px(11.))
                                                .text_color(theme.blue.fg)
                                                .bg(theme.blue.bg)
                                                .child(drafts.to_string()),
                                        )
                                    });
                                    let button = button.when(count > 0, |button| {
                                        button.child(
                                            div()
                                                .px(px(5.))
                                                .rounded_full()
                                                .text_size(px(11.))
                                                .text_color(theme.orange.fg)
                                                .bg(theme.orange.bg)
                                                .child(format!("! {count}")),
                                        )
                                    });
                                    let hint = match (drafts > 0, count > 0) {
                                        (true, true) => Some(L10n::pick(
                                            lang,
                                            "Черновики · Ошибки запуска",
                                            "Drafts · Launch errors",
                                        )),
                                        (true, false) => {
                                            Some(L10n::pick(lang, "Черновики", "Drafts"))
                                        }
                                        (false, true) => Some(L10n::pick(
                                            lang,
                                            "Ошибки запуска",
                                            "Launch errors",
                                        )),
                                        (false, false) => None,
                                    };
                                    el.child(button.when_some(hint, |button, hint| {
                                        button.tooltip(move |window, cx| {
                                            Tooltip::new(hint).build(window, cx)
                                        })
                                    }))
                                },
                            )
                            .when(ctrl.rex, |el| {
                                el.child(tab(
                                    "dock-tab-rex",
                                    DockTab::RexTabs,
                                    format!(
                                        "{} ({rex_len})",
                                        L10n::pick(lang, "Вкладки Rex", "Rex Tabs")
                                    ),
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
            .children(summary)
            .when(
                active_tab == DockTab::History && (history_len > 0 || filtered),
                |dock| dock.child(self.history_toolbar(theme, cx)),
            )
            .child(
                div()
                    .id(("dock-body-scroll", scroll_id))
                    .when(active_tab == DockTab::History, |body| {
                        body.track_scroll(&self.history_scroll)
                    })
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
    tab: DockTab,
    label: String,
    active: bool,
    theme: &FleetTheme,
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
        .when(tab == DockTab::LiveLog && active, |el| {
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
                .child(label),
        )
}
