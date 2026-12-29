mod add;
mod appearance;
mod comparison;
mod form;
mod integrations;
mod list;
mod monitoring;
mod navigation;
mod notifications;
mod operations;

use super::controls::{close_button, modal_backdrop, modal_card};
use super::{
    Artwork,
    design::{self, Action},
};
use crate::controller::{
    FleetController, HostsTab,
    comparison::{Mode, StatsTab},
};
use crate::theme::FleetTheme;
use add::render_add_host_tab;
pub(crate) use comparison::ComparisonForm;
use fleet_core::L10n;
pub use form::{AddHostFormState, RenameFormState, subscribe_add_host_inputs};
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
    pub on_toggle_advanced: fn(&mut V, &mut Context<V>),
    pub on_toggle_primary: fn(&mut V, &mut Context<V>),
    pub on_submit: fn(&mut V, &mut Window, &mut Context<V>),
    pub on_rename: fn(&mut V, &mut Window, &mut Context<V>),
}

pub(crate) fn render_hosts_sheet<V: 'static>(
    controller: &Entity<FleetController>,
    form: &AddHostFormState,
    rename: &RenameFormState,
    comparison: &ComparisonForm,
    theme: &FleetTheme,
    cx: &mut Context<V>,
    cb: HostsSheetCallbacks<V>,
) -> AnyElement {
    let ctrl = controller.read(cx);
    let lang = ctrl.language;
    let tab = ctrl.editor.tab;
    let saving = ctrl.editor.saving;
    let disabled = saving || ctrl.editor.probing || (ctrl.editor.setup_agent && ctrl.agent.busy);
    let form_error = ctrl.editor.error.as_ref().filter(|_| {
        matches!(tab, HostsTab::List | HostsTab::Add | HostsTab::Integrations)
            && ctrl.editor.renaming.is_none()
    });
    let on_submit = cb.on_submit;
    let art = cx.global::<Artwork>();
    let ctrl_cancel = controller.clone();
    let info = match tab {
        HostsTab::Integrations if ctrl.client.is_demo() => L10n::pick(
            lang,
            "В демоверсии изменения не сохраняются",
            "Changes are not saved in the demo",
        ),
        HostsTab::Integrations => L10n::pick(
            lang,
            "Общие настройки приложения и CLI",
            "Shared by the app and CLI",
        ),
        HostsTab::Appearance | HostsTab::Notifications => L10n::pick(
            lang,
            "Изменения сохраняются сразу",
            "Changes are saved automatically",
        ),
        HostsTab::Monitoring => "fleet daemon status",
        HostsTab::Diagnostics => "fleet diagnose <host>",
        HostsTab::Infrastructure => "fleet policy <host>",
        HostsTab::Statistics if ctrl.stats.tab == StatsTab::Performance => L10n::pick(
            lang,
            "График доступен только в приложении.",
            "This chart is available only in the app.",
        ),
        HostsTab::Statistics if ctrl.stats.tab == StatsTab::Compare => {
            match (ctrl.stats.comparison.mode, ctrl.stats.days) {
                (Mode::Local, 1) => "fleet stats HOST --job ID --local-seconds N --days 1",
                (Mode::Local, 30) => "fleet stats HOST --job ID --local-seconds N --days 30",
                (Mode::Local, _) => "fleet stats HOST --job ID --local-seconds N --days 7",
                (Mode::Workers | Mode::Single, 1) => "fleet stats HOST --job ID --days 1",
                (Mode::Workers | Mode::Single, 30) => "fleet stats HOST --job ID --days 30",
                (Mode::Workers | Mode::Single, _) => "fleet stats HOST --job ID --days 7",
            }
        }
        HostsTab::Statistics => match ctrl.stats.days {
            1 => "fleet stats --days 1",
            30 => "fleet stats --days 30",
            _ => "fleet stats --days 7",
        },
        HostsTab::Updates => "github.com/kirchik95/fleet/releases",
        HostsTab::Add if ctrl.editor.first_worker && ctrl.editor.probe_result.is_none() => {
            L10n::pick(
                lang,
                "После проверки вы сможете изменить данные перед сохранением.",
                "You can edit the detected settings before saving.",
            )
        }
        _ if ctrl.client.is_demo() => L10n::pick(lang, "Тестовые машины", "Demo machines"),
        _ => L10n::pick(
            lang,
            "Общий каталог Fleet и CLI",
            "Shared Fleet and CLI catalog",
        ),
    };
    let body = match tab {
        HostsTab::Infrastructure => operations::infrastructure(controller, ctrl, theme),
        HostsTab::Diagnostics => operations::diagnostics(controller, ctrl, theme),
        HostsTab::Statistics => operations::statistics(controller, ctrl, comparison, theme),
        HostsTab::Updates => operations::updates(controller, ctrl, theme),
        HostsTab::List => {
            render_hosts_list_tab(controller, ctrl, rename, theme, art, cx, cb.on_rename)
        }
        HostsTab::Add => render_add_host_tab(controller, form, ctrl, theme, cx, cb),
        HostsTab::Monitoring => monitoring::render(controller, ctrl, theme, art),
        HostsTab::Appearance => appearance::render(controller, ctrl, theme),
        HostsTab::Integrations => integrations::render(controller, ctrl, theme),
        HostsTab::Notifications => notifications::render(controller, ctrl, theme),
    };
    let content = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(navigation::header(controller, ctrl, theme))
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
                        .when(tab == HostsTab::Add, |row| {
                            row.child(
                                design::button(
                                    "hosts-submit-add-btn",
                                    if disabled {
                                        Action::Disabled
                                    } else {
                                        Action::Primary
                                    },
                                    theme,
                                )
                                .debug_selector(|| "hosts-submit-add-btn".into())
                                .when(!disabled, |el| {
                                    el.on_click(
                                        cx.listener(move |this, _, w, cx| on_submit(this, w, cx)),
                                    )
                                })
                                .child(if saving {
                                    L10n::pick(lang, "Сохранение…", "Saving…")
                                } else if ctrl.editor.probing {
                                    L10n::pick(lang, "Проверка…", "Checking…")
                                } else if ctrl.editor.needs_setup_probe() {
                                    L10n::pick(lang, "Проверить SSH", "Check SSH")
                                } else if ctrl.editor.setup_agent {
                                    L10n::pick(lang, "Добавить и настроить", "Add and set up")
                                } else if ctrl.editor.first_worker
                                    && matches!(ctrl.editor.probe_result, Some(Err(_)))
                                {
                                    L10n::pick(lang, "Добавить вручную", "Add manually")
                                } else {
                                    L10n::pick(lang, "Добавить машину", "Add machine")
                                }),
                            )
                        }),
                ),
        );
    // A definite height keeps the navigation and header still as sections change.
    const HEIGHT: f32 = 688.;
    modal_backdrop("hosts-modal-backdrop", controller, theme)
        .child(
            modal_card("hosts-modal-card", 980., HEIGHT, theme).child(
                div()
                    .flex()
                    .min_h_0()
                    .h(px(HEIGHT - 2.))
                    .child(navigation::sidebar(controller, ctrl, theme))
                    .child(content),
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
