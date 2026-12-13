use crate::assets::icons;
use crate::controller::FleetController;
use crate::theme::{FleetTheme, MONO_FONT};
use crate::views::render_status_badge;
use fleet_core::{L10n, Language};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

pub(super) fn render_hosts_list_tab(
    controller: &Entity<FleetController>,
    ctrl: &FleetController,
    theme: &FleetTheme,
) -> Div {
    let lang = ctrl.language;
    let configs = &ctrl.editor.configs;
    let live_hosts = &ctrl.hosts;
    let confirm_delete = ctrl.editor.confirm_delete.as_deref();
    let can_remove = !ctrl.editor.saving && configs.len() > 1;

    div()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .when(configs.is_empty(), |el| {
            el.child(
                div()
                    .p(px(16.0))
                    .rounded(px(8.0))
                    .bg(theme.surface_card)
                    .border_1()
                    .border_color(theme.border)
                    .text_size(px(12.0))
                    .text_color(theme.text_muted)
                    .child(L10n::pick(
                        lang,
                        "В hosts.json пока нет машин. Перейдите на вкладку «+ Добавить».",
                        "No machines in hosts.json yet. Switch to “+ Add”.",
                    )),
            )
        })
        .children(configs.iter().enumerate().map(|(idx, cfg)| {
            let live = live_hosts
                .iter()
                .find(|h| h.name.eq_ignore_ascii_case(&cfg.name));
            let active_jobs = live.map(|h| h.jobs.len()).unwrap_or(0);
            let is_confirming = confirm_delete == Some(cfg.name.as_str());
            let is_linux = cfg.os.eq_ignore_ascii_case("linux");
            let icon_path = if is_linux {
                icons::PC_TOWER
            } else {
                icons::MAC_MINI_IDLE
            };

            let mut meta_parts = vec![format!("ssh: {}", cfg.ssh)];
            let hw = [cfg.os.as_str(), cfg.arch.as_str()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            if !hw.is_empty() {
                meta_parts.push(hw);
            }
            meta_parts.push(match lang {
                Language::Ru => format!("{} слот.", cfg.max_jobs.max(1)),
                Language::En => format!("{} slots", cfg.max_jobs.max(1)),
            });
            if !cfg.docker.is_empty() {
                meta_parts.push(cfg.docker.clone());
            }
            if !cfg.rex.is_empty() {
                meta_parts.push(format!("rex: {}", cfg.rex));
            }
            let meta_line = meta_parts.join(" · ");

            let ctrl_remove = controller.clone();
            let ctrl_cancel = controller.clone();
            let name_remove = cfg.name.clone();

            div()
                .id(("hosts-list-row", idx))
                .px(px(12.0))
                .py(px(10.0))
                .rounded(px(9.0))
                .bg(theme.surface_card)
                .border_1()
                .border_color(if is_confirming {
                    theme.orange.fg
                } else {
                    theme.border
                })
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            div()
                                .size(px(28.0))
                                .rounded(px(7.0))
                                .bg(theme.icon_box_bg)
                                .border_1()
                                .border_color(theme.icon_box_border)
                                .flex()
                                .items_center()
                                .justify_center()
                                .flex_shrink_0()
                                .child(
                                    svg()
                                        .path(icon_path)
                                        .size(px(15.0))
                                        .text_color(theme.icon_neutral),
                                ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(3.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .font_family(MONO_FONT)
                                                .text_size(px(13.0))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(theme.text)
                                                .child(cfg.name.clone()),
                                        )
                                        .when(!cfg.short_name.is_empty(), |el| {
                                            el.child(
                                                div()
                                                    .px(px(5.0))
                                                    .py(px(1.0))
                                                    .rounded(px(4.0))
                                                    .bg(theme.surface)
                                                    .border_1()
                                                    .border_color(theme.border)
                                                    .font_family(MONO_FONT)
                                                    .text_size(px(9.5))
                                                    .text_color(theme.text_muted)
                                                    .child(cfg.short_name.clone()),
                                            )
                                        })
                                        .when(cfg.primary, |el| {
                                            el.child(
                                                div()
                                                    .px(px(5.0))
                                                    .py(px(1.0))
                                                    .rounded(px(4.0))
                                                    .bg(theme.blue.bg)
                                                    .border_1()
                                                    .border_color(theme.blue.border)
                                                    .font_family(MONO_FONT)
                                                    .text_size(px(9.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme.blue.fg)
                                                    .child("PRIMARY"),
                                            )
                                        })
                                        .when_some(live, |el, h| {
                                            el.child(render_status_badge(h.state, false, theme))
                                        })
                                        .when(active_jobs > 0, |el| {
                                            el.child(
                                                div()
                                                    .px(px(6.0))
                                                    .py(px(1.0))
                                                    .rounded(px(4.0))
                                                    .bg(theme.amber.bg)
                                                    .border_1()
                                                    .border_color(theme.amber.border)
                                                    .font_family(MONO_FONT)
                                                    .text_size(px(9.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme.amber.fg)
                                                    .child(match lang {
                                                        Language::Ru => {
                                                            format!("активных: {active_jobs}")
                                                        }
                                                        Language::En => {
                                                            format!("{active_jobs} active")
                                                        }
                                                    }),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .font_family(MONO_FONT)
                                        .text_size(px(10.5))
                                        .text_color(theme.text_secondary)
                                        .child(meta_line),
                                )
                                .when(!cfg.role.is_empty(), |el| {
                                    el.child(
                                        div()
                                            .truncate()
                                            .text_size(px(11.0))
                                            .text_color(theme.text_muted)
                                            .child(cfg.role.clone()),
                                    )
                                }),
                        ),
                )
                .when(!ctrl.client.is_demo() && !is_confirming && !ctrl.editor.saving, |row| {
                    let owner=controller.clone();
                    let name=cfg.name.clone();
                    row.child(div().id(("diagnose",idx)).cursor_pointer()
                        .flex_shrink_0().px(px(9.)).py(px(6.)).rounded(px(7.)).bg(theme.surface)
                        .border_1().border_color(theme.border).text_color(theme.text_secondary)
                        .hover(|s|s.bg(theme.surface_hover)).text_size(px(12.))
                        .child(L10n::pick(lang,"Диагностика","Diagnose"))
                        .on_click(move|_,_,cx|owner.update(cx,|c,cx|c.diagnose(name.clone(),false,cx))))
                })
                .child(if !can_remove {
                    div()
                        .flex_shrink_0()
                        .px(px(9.0))
                        .py(px(5.0))
                        .rounded(px(6.0))
                        .bg(theme.surface)
                        .border_1()
                        .border_color(theme.border)
                        .font_family(MONO_FONT)
                        .text_size(px(10.5))
                        .text_color(theme.text_muted)
                        .child(if ctrl.editor.saving {
                            L10n::pick(lang, "Сохранение…", "Saving…")
                        } else {
                            L10n::pick(lang, "Последняя", "Last host")
                        })
                        .into_any_element()
                } else if is_confirming {
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .id(("host-cancel-del", idx))
                                .px(px(9.0))
                                .py(px(5.0))
                                .rounded(px(6.0))
                                .bg(theme.surface)
                                .border_1()
                                .border_color(theme.border_strong)
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.surface_hover))
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.text_secondary)
                                .child(L10n::pick(lang, "Отмена", "Cancel"))
                                .on_click(move |_, _, cx| {
                                    ctrl_cancel.update(cx, |c, cx| c.cancel_remove_host(cx));
                                }),
                        )
                        .child(
                            div()
                                .id(("host-confirm-del", idx))
                                .px(px(10.0))
                                .py(px(5.0))
                                .rounded(px(6.0))
                                .bg(rgb(0xC92A2A))
                                .cursor_pointer()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(0xFFFFFF))
                                .child(L10n::pick(lang, "Подтвердить", "Confirm"))
                                .on_click(move |_, _, cx| {
                                    ctrl_remove.update(cx, |c, cx| {
                                        c.request_remove_host(name_remove.clone(), cx)
                                    });
                                }),
                        )
                        .into_any_element()
                } else {
                    div()
                        .id(("host-del-btn", idx))
                        .flex_shrink_0()
                        .px(px(10.0))
                        .py(px(5.0))
                        .rounded(px(6.0))
                        .bg(theme.surface)
                        .border_1()
                        .border_color(theme.border)
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.orange.bg).border_color(theme.orange.border))
                        .text_size(px(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.orange.fg)
                        .child(L10n::pick(lang, "Удалить", "Remove"))
                        .on_click(move |_, _, cx| {
                            ctrl_remove.update(cx, |c, cx| {
                                c.request_remove_host(name_remove.clone(), cx)
                            });
                        })
                        .into_any_element()
                })
        }))
        .child(
            div()
                .px(px(2.0))
                .pt(px(2.0))
                .text_size(px(11.0))
                .text_color(theme.text_muted)
                .child(L10n::pick(
                    lang,
                    "Удаление убирает запись из hosts.json. Активные задачи и файлы на самой машине не затрагиваются.",
                    "Removing deletes the entry from hosts.json. Running jobs and files on the remote machine are not touched.",
                )),
        )
}
