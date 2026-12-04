use crate::assets::icons;
use crate::controller::FleetController;
use crate::theme::{FleetTheme, MONO_FONT, UI_FONT};
use fleet_core::{L10n, Language};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

pub fn render_clean_sheet(
    controller: &Entity<FleetController>,
    theme: &FleetTheme,
    cx: &App,
) -> AnyElement {
    let ctrl = controller.read(cx);
    let lang = ctrl.language;
    let stale = &ctrl.clean_audit.stale_containers;
    let mutagen = &ctrl.clean_audit.mutagen_issues;
    let total_issues = ctrl.total_hygiene_issues();
    let selected_count = ctrl.clean_selected.len();
    let confirm_delete = ctrl.clean_confirm_delete && selected_count > 0;
    let all_selected = !stale.is_empty() && selected_count == stale.len();
    let total_free_gb = ctrl.total_disk_free_gb();

    let ctrl_close = controller.clone();
    let ctrl_rescan = controller.clone();
    let ctrl_toggle_all = controller.clone();
    let ctrl_delete = controller.clone();
    let ctrl_cancel_confirm = controller.clone();
    let ctrl_backdrop = controller.clone();

    div()
        .id("clean-modal-backdrop")
        .absolute()
        .inset_0()
        .bg(theme.backdrop)
        .flex()
        .items_center()
        .justify_center()
        .on_click(move |_, _, cx| {
            ctrl_backdrop.update(cx, |c, cx| c.close_modal(cx));
        })
        .child(
            div()
                .id("clean-modal-card")
                .w(px(720.0))
                .max_h(px(660.0))
                .rounded(px(12.0))
                .bg(theme.surface)
                .border_1()
                .border_color(theme.border_strong)
                .overflow_hidden()
                .flex()
                .flex_col()
                .font_family(UI_FONT)
                .text_color(theme.text)
                .on_click(|_, _, cx| {
                    cx.stop_propagation();
                })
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
                                .items_center()
                                .gap(px(10.0))
                                .child(
                                    div()
                                        .text_size(px(16.0))
                                        .font_weight(FontWeight::BOLD)
                                        .line_height(px(20.0))
                                        .child(L10n::pick(
                                            lang,
                                            "Очистка и гигиена",
                                            "Clean & Hygiene",
                                        )),
                                )
                                .child(
                                    div()
                                        .px(px(9.0))
                                        .py(px(3.0))
                                        .rounded_full()
                                        .bg(if total_issues > 0 {
                                            theme.amber.bg
                                        } else {
                                            theme.green.bg
                                        })
                                        .border_1()
                                        .border_color(if total_issues > 0 {
                                            theme.amber.border
                                        } else {
                                            theme.green.border
                                        })
                                        .font_family(MONO_FONT)
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(if total_issues > 0 {
                                            theme.amber.fg
                                        } else {
                                            theme.green.fg
                                        })
                                        .child(L10n::issues_count(lang, total_issues)),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .id("clean-rescan-btn")
                                        .px(px(10.0))
                                        .py(px(5.0))
                                        .rounded(px(6.0))
                                        .bg(theme.surface)
                                        .border_1()
                                        .border_color(theme.border)
                                        .cursor_pointer()
                                        .hover(|s| s.bg(theme.surface_hover))
                                        .font_family(MONO_FONT)
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.text_secondary)
                                        .child(if ctrl.clean_loading {
                                            L10n::pick(lang, "Проверка…", "Scanning…")
                                        } else {
                                            L10n::pick(lang, "Обновить", "Re-scan")
                                        })
                                        .on_click(move |_, _, cx| {
                                            ctrl_rescan
                                                .update(cx, |c, cx| c.refresh_clean_audit(cx));
                                        }),
                                )
                                .child(
                                    div()
                                        .id("clean-close-btn")
                                        .size(px(26.0))
                                        .rounded(px(6.0))
                                        .bg(theme.surface)
                                        .border_1()
                                        .border_color(theme.border)
                                        .cursor_pointer()
                                        .hover(|s| s.bg(theme.surface_hover))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            svg()
                                                .path(icons::CLOSE)
                                                .size(px(10.0))
                                                .text_color(theme.text_secondary),
                                        )
                                        .on_click(move |_, _, cx| {
                                            ctrl_close.update(cx, |c, cx| c.close_modal(cx));
                                        }),
                                ),
                        ),
                )
                // Scrollable Body
                .child(
                    div()
                        .id("clean-modal-scroll")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        // Section 1: Stale Docker Containers
                        .child(
                            div()
                                .px(px(22.0))
                                .py(px(16.0))
                                .border_b_1()
                                .border_color(theme.border)
                                .flex()
                                .flex_col()
                                .gap(px(10.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .font_family(MONO_FONT)
                                                .text_size(px(10.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme.text_muted)
                                                .child(match lang {
                                                    Language::Ru => format!(
                                                        "УСТАРЕВШИЕ КОНТЕЙНЕРЫ (>24Ч) · {}",
                                                        stale.len()
                                                    ),
                                                    Language::En => format!(
                                                        "STALE DOCKER CONTAINERS (>24H) · {}",
                                                        stale.len()
                                                    ),
                                                }),
                                        )
                                        .when(!stale.is_empty(), |el| {
                                            el.child(
                                                div()
                                                    .id("clean-toggle-all")
                                                    .cursor_pointer()
                                                    .text_size(px(11.0))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(theme.blue.fg)
                                                    .child(match (lang, all_selected) {
                                                        (Language::Ru, true) => {
                                                            format!("Выбраны все ({})", stale.len())
                                                        }
                                                        (Language::Ru, false) => {
                                                            format!("Выбрать все ({})", stale.len())
                                                        }
                                                        (Language::En, true) => {
                                                            format!("All selected ({})", stale.len())
                                                        }
                                                        (Language::En, false) => {
                                                            format!("Select all ({})", stale.len())
                                                        }
                                                    })
                                                    .on_click(move |_, _, cx| {
                                                        ctrl_toggle_all.update(cx, |c, cx| {
                                                            c.toggle_clean_select_all(cx)
                                                        });
                                                    }),
                                            )
                                        }),
                                )
                                .child(if stale.is_empty() {
                                    div()
                                        .py(px(6.0))
                                        .text_size(px(12.0))
                                        .text_color(theme.text_muted)
                                        .child(L10n::pick(
                                            lang,
                                            "Устаревших временных контейнеров нет.",
                                            "No stale temporary containers found.",
                                        ))
                                        .into_any_element()
                                } else {
                                    div()
                                        .flex()
                                        .flex_col()
                                        .children(stale.iter().enumerate().map(|(idx, item)| {
                                            let key = item.key();
                                            let checked = ctrl.clean_selected.contains(&key);
                                            let ctrl_item = controller.clone();
                                            let key_click = key.clone();
                                            let is_last = idx + 1 == stale.len();
                                            div()
                                                .id(("clean-stale-row", idx))
                                                .py(px(7.0))
                                                .when(!is_last, |el| {
                                                    el.border_b_1().border_color(theme.border_row)
                                                })
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .gap(px(10.0))
                                                .on_click(move |_, _, cx| {
                                                    ctrl_item.update(cx, |c, cx| {
                                                        c.toggle_clean_item(&key_click, cx)
                                                    });
                                                })
                                                .child(
                                                    div()
                                                        .size(px(16.0))
                                                        .rounded(px(4.0))
                                                        .bg(if checked {
                                                            theme.primary_btn_bg
                                                        } else {
                                                            theme.surface
                                                        })
                                                        .border_1()
                                                        .border_color(if checked {
                                                            theme.primary_btn_bg
                                                        } else {
                                                            theme.border_strong
                                                        })
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .flex_shrink_0()
                                                        .when(checked, |box_el| {
                                                            box_el.child(
                                                                svg()
                                                                    .path(icons::CHECK)
                                                                    .size(px(10.0))
                                                                    .text_color(theme.primary_btn_fg),
                                                            )
                                                        }),
                                                )
                                                .child(
                                                    div()
                                                        .w(px(56.0))
                                                        .flex_shrink_0()
                                                        .font_family(MONO_FONT)
                                                        .text_size(px(11.0))
                                                        .text_color(theme.text_muted)
                                                        .child(item.host.clone()),
                                                )
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .font_family(MONO_FONT)
                                                        .text_size(px(12.0))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(theme.text)
                                                        .child(item.name.clone()),
                                                )
                                                .child(
                                                    div()
                                                        .font_family(MONO_FONT)
                                                        .text_size(px(11.0))
                                                        .text_color(theme.amber.fg)
                                                        .child(item.status.clone()),
                                                )
                                        }))
                                        .into_any_element()
                                }),
                        )
                        // Section 2: Mutagen Sync Conflicts
                        .child(
                            div()
                                .px(px(22.0))
                                .py(px(16.0))
                                .border_b_1()
                                .border_color(theme.border)
                                .flex()
                                .flex_col()
                                .gap(px(10.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .font_family(MONO_FONT)
                                                .text_size(px(10.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme.text_muted)
                                                .child(match lang {
                                                    Language::Ru => format!(
                                                        "КОНФЛИКТЫ MUTAGEN (ЛОКАЛЬНЫЙ MACBOOK) · {}",
                                                        mutagen.len()
                                                    ),
                                                    Language::En => format!(
                                                        "MUTAGEN SYNC CONFLICTS (LOCAL MACBOOK) · {}",
                                                        mutagen.len()
                                                    ),
                                                }),
                                        )
                                        .child(
                                            div()
                                                .font_family(MONO_FONT)
                                                .text_size(px(10.0))
                                                .text_color(theme.text_muted)
                                                .child("mutagen sync list"),
                                        ),
                                )
                                .child(if mutagen.is_empty() {
                                    div()
                                        .py(px(4.0))
                                        .text_size(px(12.0))
                                        .text_color(theme.text_muted)
                                        .child(L10n::pick(
                                            lang,
                                            "Конфликтов Mutagen не найдено.",
                                            "No Mutagen sync conflicts found.",
                                        ))
                                        .into_any_element()
                                } else {
                                    div()
                                        .flex()
                                        .flex_col()
                                        .children(mutagen.iter().enumerate().map(|(idx, m)| {
                                            let is_last = idx + 1 == mutagen.len();
                                            let ctrl_inspect = controller.clone();
                                            let session_name = m.name.clone();
                                            let issue_txt = if m.conflicts > 0 {
                                                L10n::conflicts_label(lang, m.conflicts)
                                            } else if !m.connected {
                                                L10n::pick(lang, "отключён", "disconnected")
                                                    .to_string()
                                            } else {
                                                m.status.clone()
                                            };
                                            div()
                                                .py(px(7.0))
                                                .when(!is_last, |el| {
                                                    el.border_b_1().border_color(theme.border_row)
                                                })
                                                .flex()
                                                .items_center()
                                                .gap(px(10.0))
                                                .child(
                                                    div()
                                                        .size(px(7.0))
                                                        .rounded_full()
                                                        .bg(theme.orange.fg)
                                                        .flex_shrink_0(),
                                                )
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .font_family(MONO_FONT)
                                                        .text_size(px(12.0))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(theme.text)
                                                        .child(m.name.clone()),
                                                )
                                                .child(
                                                    div()
                                                        .font_family(MONO_FONT)
                                                        .text_size(px(11.0))
                                                        .text_color(theme.amber.fg)
                                                        .child(issue_txt),
                                                )
                                                .child(
                                                    div()
                                                        .id(("mutagen-inspect", idx))
                                                        .cursor_pointer()
                                                        .font_family(MONO_FONT)
                                                        .text_size(px(11.0))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(theme.blue.fg)
                                                        .child(L10n::pick(
                                                            lang,
                                                            "Детали",
                                                            "Inspect",
                                                        ))
                                                        .on_click(move |_, _, cx| {
                                                            ctrl_inspect.update(cx, |c, cx| {
                                                                c.inspect_mutagen_session(
                                                                    session_name.clone(),
                                                                    cx,
                                                                )
                                                            });
                                                        }),
                                                )
                                        }))
                                        .into_any_element()
                                })
                                .when_some(ctrl.mutagen_inspect_text.as_ref(), |el, (name, text)| {
                                    let all_lines: Vec<&str> = text.lines().collect();
                                    let max_lines = 80usize;
                                    let body = if all_lines.len() > max_lines {
                                        format!(
                                            "{}\n… (+{} lines)",
                                            all_lines[..max_lines].join("\n"),
                                            all_lines.len() - max_lines
                                        )
                                    } else {
                                        all_lines.join("\n")
                                    };
                                    el.child(
                                        div()
                                            .id("mutagen-inspect-output")
                                            .max_h(px(220.0))
                                            .overflow_y_scroll()
                                            .p(px(10.0))
                                            .rounded(px(6.0))
                                            .bg(theme.surface_code)
                                            .border_1()
                                            .border_color(theme.border)
                                            .font_family(MONO_FONT)
                                            .text_size(px(10.5))
                                            .line_height(px(15.0))
                                            .text_color(theme.text_secondary)
                                            .child(format!("[{name}]\n{body}")),
                                    )
                                }),
                        )
                        // Section 3: Disk Space Strip across all machines
                        .child(
                            div()
                                .px(px(22.0))
                                .py(px(16.0))
                                .bg(theme.surface_dock)
                                .flex()
                                .flex_col()
                                .gap(px(10.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .font_family(MONO_FONT)
                                                .text_size(px(10.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme.text_muted)
                                                .child(match lang {
                                                    Language::Ru => format!(
                                                        "СВОБОДНО НА ДИСКАХ · {} МАШИН",
                                                        ctrl.hosts.len()
                                                    ),
                                                    Language::En => format!(
                                                        "DISK SPACE · {} MACHINES",
                                                        ctrl.hosts.len()
                                                    ),
                                                }),
                                        )
                                        .child(
                                            div()
                                                .font_family(MONO_FONT)
                                                .text_size(px(11.0))
                                                .text_color(theme.text_secondary)
                                                .child(match lang {
                                                    Language::Ru => format!(
                                                        "всего свободно: {:.0} ГБ",
                                                        total_free_gb
                                                    ),
                                                    Language::En => {
                                                        format!("total free: {:.0} GB", total_free_gb)
                                                    }
                                                }),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .gap(px(10.0))
                                        .children(ctrl.hosts.iter().map(|h| {
                                            let tight = h.is_disk_tight();
                                            let bar_color = if !h.reachable {
                                                theme.neutral.bar
                                            } else if tight {
                                                theme.amber.bar
                                            } else if h.disk_used_pct < 50 {
                                                theme.green.bar
                                            } else {
                                                theme.neutral.bar
                                            };
                                            let card_bg = if tight {
                                                theme.amber.bg
                                            } else {
                                                theme.surface
                                            };
                                            let card_border = if tight {
                                                theme.amber.border
                                            } else {
                                                theme.border
                                            };
                                            let pct = (h.disk_used_pct.min(100) as f32) / 100.0;

                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .p(px(10.0))
                                                .rounded(px(8.0))
                                                .bg(card_bg)
                                                .border_1()
                                                .border_color(card_border)
                                                .flex()
                                                .flex_col()
                                                .gap(px(6.0))
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .justify_between()
                                                        .child(
                                                            div()
                                                                .font_family(MONO_FONT)
                                                                .text_size(px(11.0))
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .text_color(theme.text)
                                                                .child(h.name.clone()),
                                                        )
                                                        .child(
                                                            div()
                                                                .font_family(MONO_FONT)
                                                                .text_size(px(10.0))
                                                                .font_weight(if tight {
                                                                    FontWeight::SEMIBOLD
                                                                } else {
                                                                    FontWeight::NORMAL
                                                                })
                                                                .text_color(if tight {
                                                                    theme.amber.fg
                                                                } else {
                                                                    theme.text_muted
                                                                })
                                                                .child(if h.reachable {
                                                                    format!("{}%", h.disk_used_pct)
                                                                } else {
                                                                    "off".to_string()
                                                                }),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .w_full()
                                                        .h(px(4.0))
                                                        .rounded_full()
                                                        .bg(theme.track_subtle)
                                                        .overflow_hidden()
                                                        .child(
                                                            div()
                                                                .h_full()
                                                                .w(relative(pct))
                                                                .bg(bar_color),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .font_family(MONO_FONT)
                                                        .text_size(px(11.0))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(if tight {
                                                            theme.amber.fg
                                                        } else {
                                                            theme.text
                                                        })
                                                        .child(if h.reachable {
                                                            L10n::disk_free_card(
                                                                lang,
                                                                h.disk_free_gb,
                                                            )
                                                        } else {
                                                            L10n::pick(lang, "офлайн", "offline")
                                                                .to_string()
                                                        }),
                                                )
                                        })),
                                ),
                        ),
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
                                .text_size(px(11.5))
                                .text_color(theme.text_secondary)
                                .child(L10n::pick(
                                    lang,
                                    "Защищённые контейнеры из hosts.json не затрагиваются",
                                    "Protected containers from hosts.json are never touched",
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .when(confirm_delete && !ctrl.clean_deleting, |el| {
                                    el.child(
                                        div()
                                            .id("clean-cancel-confirm-btn")
                                            .px(px(12.0))
                                            .py(px(8.0))
                                            .rounded(px(7.0))
                                            .bg(theme.surface)
                                            .border_1()
                                            .border_color(theme.border_strong)
                                            .cursor_pointer()
                                            .hover(|s| s.bg(theme.surface_hover))
                                            .text_size(px(12.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.text_secondary)
                                            .child(L10n::pick(lang, "Отмена", "Cancel"))
                                            .on_click(move |_, _, cx| {
                                                ctrl_cancel_confirm.update(cx, |c, cx| {
                                                    c.cancel_clean_confirm(cx)
                                                });
                                            }),
                                    )
                                })
                                .child(
                                    div()
                                        .id("clean-delete-btn")
                                        .px(px(14.0))
                                        .py(px(8.0))
                                        .rounded(px(7.0))
                                        .bg(if selected_count > 0 && !ctrl.clean_deleting {
                                            if confirm_delete {
                                                rgb(0xC92A2A).into()
                                            } else {
                                                theme.cta_bg
                                            }
                                        } else {
                                            theme.track_subtle
                                        })
                                        .cursor(if selected_count > 0 && !ctrl.clean_deleting {
                                            CursorStyle::PointingHand
                                        } else {
                                            CursorStyle::Arrow
                                        })
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if selected_count > 0 && !ctrl.clean_deleting {
                                            theme.cta_fg
                                        } else {
                                            theme.text_muted
                                        })
                                        .child(if ctrl.clean_deleting {
                                            L10n::pick(lang, "Удаление…", "Removing…").to_string()
                                        } else if confirm_delete {
                                            L10n::confirm_remove_containers_cta(
                                                lang,
                                                selected_count,
                                            )
                                        } else if selected_count == 0 && !stale.is_empty() {
                                            L10n::pick(
                                                lang,
                                                "Выберите контейнеры",
                                                "Select containers",
                                            )
                                            .to_string()
                                        } else {
                                            L10n::remove_containers_cta(lang, selected_count)
                                        })
                                        .on_click(move |_, _, cx| {
                                            ctrl_delete.update(cx, |c, cx| {
                                                c.request_delete_selected_stale_containers(cx)
                                            });
                                        }),
                                ),
                        ),
                ),
        )
        .into_any_element()
}
