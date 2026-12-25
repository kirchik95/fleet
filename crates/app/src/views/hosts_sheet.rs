mod add;
mod form;
mod list;
mod monitoring;
mod notifications;
mod operations;

use super::controls::{close_button, modal_backdrop, modal_card};
use super::{
    Artwork,
    design::{self, Action},
};
use crate::assets::icons;
use crate::controller::{FleetController, HostsTab};
use crate::theme::FleetTheme;
use add::render_add_host_tab;
use fleet_core::L10n;
pub use form::{
    AddHostFormState, RenameFormState, subscribe_add_host_inputs, subscribe_rename_inputs,
};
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
    pub on_rename: fn(&mut V, &mut Window, &mut Context<V>),
}

pub fn render_hosts_sheet<V: 'static>(
    controller: &Entity<FleetController>,
    form: &AddHostFormState,
    rename: &RenameFormState,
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
    // The rename form shows its own error next to the fields.
    let form_error = ctrl
        .editor
        .error
        .as_ref()
        .filter(|_| !local && ctrl.editor.renaming.is_none());
    let cfg_path = ctrl.client.catalog();
    let cfg_display = compact_home_path(&cfg_path.display().to_string());

    let on_submit = cb.on_submit;
    let art = cx.global::<Artwork>();
    let ctrl_cancel = controller.clone();
    let ctrl_add = controller.clone();
    let available = ctrl
        .updates
        .plan
        .as_ref()
        .is_some_and(|p| p.available || p.agents.iter().any(|a| a.upgrade));
    let current_tab = if matches!(tab, HostsTab::Diagnostics | HostsTab::Infrastructure) {
        HostsTab::List
    } else {
        tab
    };
    let tabs = [
        (
            "hosts-tab-list",
            HostsTab::List,
            format!(
                "{}  {}",
                L10n::pick(lang, "Машины", "Machines"),
                configs.len()
            ),
        ),
        (
            "hosts-tab-add",
            HostsTab::Add,
            L10n::pick(lang, "Добавить", "Add").into(),
        ),
        (
            "settings-tab-monitoring",
            HostsTab::Monitoring,
            L10n::pick(lang, "Мониторинг", "Monitoring").into(),
        ),
        (
            "settings-tab-notifications",
            HostsTab::Notifications,
            L10n::pick(lang, "Уведомления", "Notifications").into(),
        ),
        (
            "settings-tab-statistics",
            HostsTab::Statistics,
            L10n::pick(lang, "Статистика", "Statistics").into(),
        ),
        (
            "settings-tab-updates",
            HostsTab::Updates,
            format!(
                "{}{}",
                L10n::pick(lang, "Обновления", "Updates"),
                if available { " •" } else { "" }
            ),
        ),
    ];
    let detail = if tab == HostsTab::Statistics {
        L10n::pick(lang, "Статистика задач", "Job statistics").into()
    } else if tab == HostsTab::Updates {
        L10n::pick(lang, "Версии Fleet и агентов", "Fleet and agent versions").into()
    } else if tab == HostsTab::Diagnostics {
        L10n::pick(lang, "Диагностика машины", "Machine diagnostics").into()
    } else if tab == HostsTab::Infrastructure {
        L10n::pick(
            lang,
            "Режим работы и ресурсы машины",
            "Availability and resources",
        )
        .into()
    } else if monitoring {
        L10n::pick(
            lang,
            "Соединения и агенты на машинах",
            "Connections and worker agents",
        )
        .to_string()
    } else if notifications {
        L10n::pick(lang, "Уведомления на этом Mac", "Notifications on this Mac").into()
    } else {
        cfg_display
    };
    let info = if notifications {
        L10n::pick(
            lang,
            "Изменения сохраняются сразу",
            "Changes are saved automatically",
        )
    } else if monitoring {
        "fleet daemon status"
    } else if tab == HostsTab::Diagnostics {
        "fleet diagnose <host>"
    } else if tab == HostsTab::Infrastructure {
        "fleet policy <host>"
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
    };
    let body = match tab {
        HostsTab::Infrastructure => operations::infrastructure(controller, ctrl, theme),
        HostsTab::Diagnostics => operations::diagnostics(controller, ctrl, theme),
        HostsTab::Statistics => operations::statistics(controller, ctrl, theme),
        HostsTab::Updates => operations::updates(controller, ctrl, theme),
        HostsTab::List => {
            render_hosts_list_tab(controller, ctrl, rename, theme, art, cx, cb.on_rename)
        }
        HostsTab::Add => render_add_host_tab(controller, form, ctrl, theme, cx, cb),
        HostsTab::Monitoring => monitoring::render(controller, ctrl, theme, art),
        HostsTab::Notifications => notifications::render(controller, ctrl, theme),
    };
    modal_backdrop("hosts-modal-backdrop", controller, theme)
        .flex_col()
        .py(px(16.))
        .child(
            modal_card("hosts-modal-card", 818., 728., theme)
                .child(
                    design::header(theme)
                        .child(design::heading(
                            icons::SETTINGS,
                            L10n::pick(lang, "Настройки", "Settings"),
                            detail,
                            theme,
                        ))
                        .child(close_button("hosts-close-btn", controller, theme)),
                )
                .child(
                    div()
                        .mx(px(design::GUTTER))
                        .mt(px(16.))
                        .flex_shrink_0()
                        .flex()
                        .gap(px(3.))
                        .rounded(px(10.))
                        .p(px(3.))
                        .bg(theme.track_bg)
                        .children(tabs.into_iter().map(|(id, mode, label)| {
                            let ctrl = controller.clone();
                            div()
                                .id(id)
                                .flex_1()
                                .h(px(32.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(7.))
                                .cursor_pointer()
                                .text_size(px(13.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.text_secondary)
                                .when(mode == current_tab, |el| {
                                    el.bg(theme.surface_selected)
                                        .text_color(theme.text)
                                        .shadow_sm()
                                })
                                .when(mode != current_tab, |el| {
                                    el.hover(|s| s.bg(theme.surface_hover))
                                })
                                .child(label)
                                .on_click(move |_, _, cx| {
                                    ctrl.update(cx, |c, cx| c.set_hosts_modal_tab(mode, cx))
                                })
                        })),
                )
                .child(
                    div()
                        .id(("settings-body", tab as usize))
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px(px(design::GUTTER))
                        .py(px(16.))
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .when_some(form_error, |el, err| {
                            el.child(
                                design::hint(err.clone(), theme)
                                    .p(px(10.))
                                    .bg(theme.orange.bg)
                                    .text_color(theme.orange.fg)
                                    .rounded(px(8.)),
                            )
                        })
                        .child(design::enter(
                            ("tab-entry", tab as usize),
                            body.relative().flex_shrink_0(),
                        )),
                )
                .child(
                    design::footer(theme)
                        .child(design::hint(info, theme).min_w_0().truncate())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .flex_shrink_0()
                                .child(
                                    design::button("hosts-cancel-btn", Action::Secondary, theme)
                                        .child(if tab == HostsTab::Add {
                                            L10n::pick(lang, "Отмена", "Cancel")
                                        } else {
                                            L10n::pick(lang, "Закрыть", "Close")
                                        })
                                        .on_click(move |_, _, cx| {
                                            ctrl_cancel.update(cx, |c, cx| c.close_modal(cx))
                                        }),
                                )
                                .when(!local, |row| {
                                    row.child(if tab == HostsTab::List {
                                        design::button(
                                            "hosts-footer-go-add-btn",
                                            Action::Primary,
                                            theme,
                                        )
                                        .child(L10n::pick(
                                            lang,
                                            "＋ Добавить машину",
                                            "＋ Add machine",
                                        ))
                                        .on_click(
                                            move |_, _, cx| {
                                                ctrl_add.update(cx, |c, cx| {
                                                    c.set_hosts_modal_tab(HostsTab::Add, cx)
                                                })
                                            },
                                        )
                                    } else {
                                        design::button(
                                            "hosts-submit-add-btn",
                                            if disabled {
                                                Action::Disabled
                                            } else {
                                                Action::Primary
                                            },
                                            theme,
                                        )
                                        .when(!disabled, |el| {
                                            el.on_click(cx.listener(move |this, _, w, cx| {
                                                on_submit(this, w, cx)
                                            }))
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
                                            L10n::pick(lang, "Добавить машину", "Add machine")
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
