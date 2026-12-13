mod add;
mod form;
mod list;
mod monitoring;
mod notifications;
mod operations;

use super::controls::{close_button, modal_backdrop, modal_card};
use crate::assets::icons;
use crate::controller::{FleetController, HostsTab};
use crate::theme::{FleetTheme, MONO_FONT};
use add::render_add_host_tab;
use fleet_core::{L10n, Language};
pub use form::{AddHostFormState, subscribe_add_host_inputs};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use list::render_hosts_list_tab;

pub struct HostsSheetCallbacks<V: 'static> {
    pub on_pick_alias: fn(&mut V, String, &mut Window, &mut Context<V>),
    pub on_probe: fn(&mut V, &mut Context<V>),
    pub on_set_os: fn(&mut V, String, &mut Window, &mut Context<V>),
    pub on_set_arch: fn(&mut V, String, &mut Window, &mut Context<V>),
    pub on_set_docker: fn(&mut V, String, &mut Window, &mut Context<V>),
    pub on_adjust_slots: fn(&mut V, i32, &mut Context<V>),
    pub on_toggle_primary: fn(&mut V, &mut Context<V>),
    pub on_submit: fn(&mut V, &mut Window, &mut Context<V>),
}

pub fn render_hosts_sheet<V: 'static>(
    controller: &Entity<FleetController>,
    form: &AddHostFormState,
    theme: &FleetTheme,
    cx: &mut Context<V>,
    cb: HostsSheetCallbacks<V>,
) -> AnyElement {
    let ctrl = controller.read(cx);
    let lang = ctrl.language;
    let tab = ctrl.editor.tab;
    let saving = ctrl.editor.saving;
    let disabled = saving || ctrl.editor.probing || (ctrl.editor.setup_agent && ctrl.agent.busy);
    let configs = &ctrl.editor.configs;
    let notifications = tab == HostsTab::Notifications;
    let monitoring = tab == HostsTab::Monitoring;
    let local = !matches!(tab, HostsTab::List | HostsTab::Add);
    let form_error = ctrl.editor.error.as_ref().filter(|_| !local);
    let cfg_path = ctrl.client.catalog();
    let cfg_display = compact_home_path(&cfg_path.display().to_string());

    let ctrl_tab_list = controller.clone();
    let ctrl_tab_stats = controller.clone();
    let ctrl_tab_updates = controller.clone();
    let available = ctrl
        .updates
        .plan
        .as_ref()
        .is_some_and(|p| p.available || p.agents.iter().any(|a| a.upgrade));
    let ctrl_tab_add = controller.clone();
    let ctrl_tab_notifications = controller.clone();
    let ctrl_tab_monitoring = controller.clone();
    let ctrl_footer_cancel = controller.clone();
    let ctrl_footer_add_tab = controller.clone();

    let on_submit = cb.on_submit;
    let height = if tab == HostsTab::Statistics {
        722.0
    } else {
        680.0
    };

    modal_backdrop("hosts-modal-backdrop", controller, theme)
        .flex_col()
        .py(px(16.))
        .child(
            modal_card("hosts-modal-card", 782.0, height, theme)
                // Header
                .child(
                    div()
                        .px(px(22.0))
                        .py(px(16.0))
                        .bg(theme.surface_subtle)
                        .border_b_1()
                        .border_color(theme.border)
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .text_size(px(16.0))
                                        .font_weight(FontWeight::BOLD)
                                        .line_height(px(20.0))
                                        .child(L10n::pick(lang, "Настройки", "Settings")),
                                )
                                .child(
                                    div()
                                        .font_family(MONO_FONT)
                                        .text_size(px(11.0))
                                        .text_color(theme.text_muted)
                                        .child(if monitoring || tab == HostsTab::Updates {
                                            L10n::pick(
                                                lang,
                                                "Этот Mac и рабочие машины",
                                                "This Mac and remote workers",
                                            )
                                            .to_string()
                                        } else if notifications || tab == HostsTab::Statistics {
                                            L10n::pick(lang, "На этом Mac", "On this Mac")
                                                .to_string()
                                        } else {
                                            cfg_display
                                        }),
                                ),
                        )
                        .child(close_button("hosts-close-btn", controller, theme)),
                )
                // Tabs strip
                .child(
                    div()
                        .px(px(22.0))
                        .py(px(10.0))
                        .bg(theme.surface)
                        .border_b_1()
                        .border_color(theme.border)
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .flex_wrap()
                        .child(render_modal_tab(
                            "hosts-tab-list",
                            match lang {
                                Language::Ru => format!("Машины · {}", configs.len()),
                                Language::En => format!("Machines · {}", configs.len()),
                            },
                            matches!(tab, HostsTab::List | HostsTab::Diagnostics),
                            theme,
                            move |_, _, cx| {
                                ctrl_tab_list
                                    .update(cx, |c, cx| c.set_hosts_modal_tab(HostsTab::List, cx));
                            },
                        ))
                        .child(render_modal_tab(
                            "hosts-tab-add",
                            L10n::pick(lang, "+ Добавить", "+ Add").to_string(),
                            tab == HostsTab::Add,
                            theme,
                            move |_, _, cx| {
                                ctrl_tab_add
                                    .update(cx, |c, cx| c.set_hosts_modal_tab(HostsTab::Add, cx));
                            },
                        ))
                        .child(render_modal_tab(
                            "settings-tab-monitoring",
                            L10n::pick(lang, "Мониторинг", "Monitoring").to_string(),
                            monitoring,
                            theme,
                            move |_, _, cx| {
                                ctrl_tab_monitoring.update(cx, |c, cx| {
                                    c.set_hosts_modal_tab(HostsTab::Monitoring, cx)
                                });
                            },
                        ))
                        .child(render_modal_tab(
                            "settings-tab-statistics",
                            L10n::pick(lang, "Статистика", "Statistics").into(),
                            tab == HostsTab::Statistics,
                            theme,
                            move |_, _, cx| {
                                ctrl_tab_stats.update(cx, |c, cx| {
                                    c.set_hosts_modal_tab(HostsTab::Statistics, cx)
                                })
                            },
                        ))
                        .child(render_modal_tab(
                            "settings-tab-updates",
                            format!(
                                "{}{}",
                                L10n::pick(lang, "Обновления", "Updates"),
                                if available { " •" } else { "" }
                            ),
                            tab == HostsTab::Updates,
                            theme,
                            move |_, _, cx| {
                                ctrl_tab_updates.update(cx, |c, cx| {
                                    c.set_hosts_modal_tab(HostsTab::Updates, cx)
                                })
                            },
                        ))
                        .child(render_modal_tab(
                            "settings-tab-notifications",
                            L10n::pick(lang, "Уведомления", "Notifications").to_string(),
                            notifications,
                            theme,
                            move |_, _, cx| {
                                ctrl_tab_notifications.update(cx, |c, cx| {
                                    c.set_hosts_modal_tab(HostsTab::Notifications, cx)
                                });
                            },
                        )),
                )
                // Scrollable body
                .child(
                    div()
                        .id(match tab {
                            HostsTab::Monitoring => "hosts-monitoring-body",
                            HostsTab::Diagnostics => "hosts-diagnostics-body",
                            HostsTab::Statistics => "hosts-statistics-body",
                            HostsTab::Updates => "hosts-updates-body",
                            _ => "hosts-modal-body",
                        })
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px(px(22.0))
                        .py(px(16.0))
                        .flex()
                        .flex_col()
                        .gap(px(12.0))
                        .when_some(form_error, |el, err| {
                            el.child(
                                div()
                                    .px(px(12.0))
                                    .py(px(9.0))
                                    .rounded(px(8.0))
                                    .bg(theme.orange.bg)
                                    .border_1()
                                    .border_color(theme.orange.border)
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.0))
                                    .text_color(theme.orange.fg)
                                    .child(err.clone()),
                            )
                        })
                        .child(match tab {
                            HostsTab::List => {
                                render_hosts_list_tab(controller, ctrl, theme).into_any_element()
                            }
                            HostsTab::Add => {
                                render_add_host_tab(controller, form, ctrl, theme, cx, cb)
                                    .into_any_element()
                            }
                            HostsTab::Monitoring => {
                                monitoring::render(controller, ctrl, theme).into_any_element()
                            }
                            HostsTab::Diagnostics => {
                                operations::diagnostics(controller, ctrl, theme).into_any_element()
                            }
                            HostsTab::Statistics => {
                                operations::statistics(controller, ctrl, theme).into_any_element()
                            }
                            HostsTab::Updates => {
                                operations::updates(controller, ctrl, theme).into_any_element()
                            }
                            HostsTab::Notifications => {
                                notifications::render(controller, ctrl, theme).into_any_element()
                            }
                        }),
                )
                // Footer
                .child(
                    div()
                        .px(px(22.0))
                        .py(px(14.0))
                        .bg(theme.surface_subtle)
                        .border_t_1()
                        .border_color(theme.border)
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .font_family(MONO_FONT)
                                .text_size(px(11.0))
                                .text_color(theme.text_muted)
                                .child(if notifications {
                                    L10n::pick(
                                        lang,
                                        "Изменения сохраняются сразу",
                                        "Changes are saved automatically",
                                    )
                                } else if monitoring {
                                    "fleet daemon status"
                                } else if tab == HostsTab::Diagnostics {
                                    "fleet diagnose <host>"
                                } else if tab == HostsTab::Statistics {
                                    match ctrl.stats.days {
                                        1 => "fleet stats --days 1",
                                        30 => "fleet stats --days 30",
                                        _ => "fleet stats --days 7",
                                    }
                                } else if tab == HostsTab::Updates {
                                    "github.com/kirchik95/fleet/releases"
                                } else if ctrl.client.is_demo() {
                                    L10n::pick(lang, "Тестовые машины", "Demo machines")
                                } else {
                                    L10n::pick(
                                        lang,
                                        "Общий каталог Fleet и CLI",
                                        "Shared Fleet and CLI catalog",
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .id("hosts-cancel-btn")
                                        .px(px(14.0))
                                        .py(px(7.0))
                                        .rounded(px(7.0))
                                        .bg(theme.surface)
                                        .border_1()
                                        .border_color(theme.border)
                                        .cursor_pointer()
                                        .hover(|s| s.bg(theme.surface_hover))
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.text_secondary)
                                        .child(if tab != HostsTab::Add {
                                            L10n::pick(lang, "Закрыть", "Close")
                                        } else {
                                            L10n::pick(lang, "Отмена", "Cancel")
                                        })
                                        .on_click(move |_, _, cx| {
                                            ctrl_footer_cancel
                                                .update(cx, |c, cx| c.close_modal(cx));
                                        }),
                                )
                                .when(!local, |row| {
                                    row.child(if tab == HostsTab::List {
                                        div()
                                            .id("hosts-footer-go-add-btn")
                                            .px(px(14.0))
                                            .py(px(7.0))
                                            .rounded(px(7.0))
                                            .bg(theme.primary_btn_bg)
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .text_size(px(12.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.primary_btn_fg)
                                            .child(
                                                svg()
                                                    .path(icons::PLUS)
                                                    .size(px(11.0))
                                                    .text_color(theme.primary_btn_fg),
                                            )
                                            .child(L10n::pick(
                                                lang,
                                                "Добавить машину",
                                                "Add Machine",
                                            ))
                                            .on_click(move |_, _, cx| {
                                                ctrl_footer_add_tab.update(cx, |c, cx| {
                                                    c.set_hosts_modal_tab(HostsTab::Add, cx)
                                                });
                                            })
                                    } else {
                                        div()
                                            .id("hosts-submit-add-btn")
                                            .px(px(16.0))
                                            .py(px(7.0))
                                            .rounded(px(7.0))
                                            .bg(if disabled {
                                                theme.track_subtle
                                            } else {
                                                theme.cta_bg
                                            })
                                            .when(!disabled, |el| {
                                                el.cursor_pointer().on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        on_submit(this, window, cx);
                                                    },
                                                ))
                                            })
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .text_size(px(12.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(if disabled {
                                                theme.text_muted
                                            } else {
                                                theme.cta_fg
                                            })
                                            .child(if saving {
                                                L10n::pick(lang, "Сохранение…", "Saving…")
                                            } else if ctrl.editor.probing {
                                                L10n::pick(lang, "Проверка…", "Checking…")
                                            } else if ctrl.editor.needs_setup_probe() {
                                                L10n::pick(lang, "Проверить SSH", "Check SSH")
                                            } else if ctrl.editor.setup_agent {
                                                L10n::pick(
                                                    lang,
                                                    "Добавить и настроить",
                                                    "Add and set up",
                                                )
                                            } else {
                                                L10n::pick(lang, "Добавить машину", "Add Machine")
                                            })
                                    })
                                }),
                        ),
                ),
        )
        .into_any_element()
}
fn compact_home_path(path: &str) -> String {
    if let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
        && let Some(rest) = path.strip_prefix(&home)
    {
        return format!("~{rest}");
    }
    path.to_string()
}

fn render_modal_tab(
    id: &'static str,
    label: String,
    active: bool,
    theme: &FleetTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(12.0))
        .py(px(6.0))
        .rounded(px(7.0))
        .bg(if active {
            theme.surface_selected
        } else {
            theme.surface_card
        })
        .border_1()
        .border_color(if active {
            theme.border_strong
        } else {
            theme.border
        })
        .cursor_pointer()
        .hover(|s| if active { s } else { s.bg(theme.surface_hover) })
        .font_family(MONO_FONT)
        .text_size(px(11.0))
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .text_color(if active {
            theme.text
        } else {
            theme.text_secondary
        })
        .child(label)
        .on_click(on_click)
}
