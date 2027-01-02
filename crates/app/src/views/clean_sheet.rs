use super::controls::{CARD_RADIUS, close_button, modal_backdrop, modal_card, stale_banner};
use super::design::{self, Action};
use crate::assets::icons;
use crate::controller::FleetController;
use crate::theme::{FleetTheme, MONO_FONT};
use fleet_core::{L10n, Language, StaleContainerFinding, l10n::ru_plural};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

pub fn render_clean_sheet(
    controller: &Entity<FleetController>,
    theme: &FleetTheme,
    cx: &App,
) -> AnyElement {
    let ctrl = controller.read(cx);
    if ctrl.cleanup.confirm_delete && !ctrl.cleanup.selected.is_empty() {
        return confirmation(controller, ctrl, theme);
    }

    modal_backdrop("clean-modal-backdrop", controller, theme)
        .child(
            modal_card("clean-modal-card", 746., 712., theme)
                .child(header(controller, ctrl, theme))
                .when(ctrl.last_error.is_some(), |el| {
                    el.child(stale_banner(ctrl.language, theme))
                })
                .child(
                    div()
                        .id("clean-modal-scroll")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .child(containers(controller, ctrl, theme))
                        .child(mutagen_sessions(controller, ctrl, theme))
                        .child(disks(ctrl, theme))
                        .child(
                            div()
                                .flex()
                                .flex_shrink_0()
                                .items_center()
                                .gap(px(10.))
                                .px(px(design::GUTTER))
                                .py(px(18.))
                                .child(check(theme))
                                .child(design::hint(
                                    L10n::pick(
                                        ctrl.language,
                                        "Fleet не удалит защищённые контейнеры из hosts.json.",
                                        "Fleet keeps containers protected in hosts.json.",
                                    ),
                                    theme,
                                )),
                        ),
                )
                .child(footer(controller, ctrl, theme)),
        )
        .into_any_element()
}

fn header(controller: &Entity<FleetController>, ctrl: &FleetController, theme: &FleetTheme) -> Div {
    let lang = ctrl.language;
    let ctrl_rescan = controller.clone();
    design::header(theme)
        .child(design::title(L10n::pick(lang, "Очистка", "Cleanup"), theme).flex_1())
        .child(
            design::button("clean-rescan-btn", Action::Secondary, theme)
                .child(
                    svg()
                        .path(icons::REFRESH)
                        .size(px(14.))
                        .text_color(theme.text_secondary),
                )
                .child(if ctrl.cleanup.loading || ctrl.is_polling {
                    L10n::pick(lang, "Проверка…", "Scanning…")
                } else {
                    L10n::pick(lang, "Проверить снова", "Check again")
                })
                .on_click(move |_, _, cx| {
                    ctrl_rescan.update(cx, |c, cx| {
                        c.refresh_status(cx);
                        c.refresh_clean_audit(cx)
                    })
                }),
        )
        .child(close_button("clean-close-btn", controller, theme).border_color(theme.surface))
}

fn check(theme: &FleetTheme) -> AnyElement {
    svg()
        .path(icons::CHECK)
        .size(px(15.))
        .text_color(theme.green.fg)
        .into_any_element()
}

fn container_image<'a>(ctrl: &'a FleetController, item: &'a StaleContainerFinding) -> &'a str {
    ctrl.hosts
        .iter()
        .find(|h| h.name == item.host)
        .and_then(|h| {
            h.containers.iter().find(|c| {
                c.id == item.id
                    || (c.id.len() == 12 && item.id.starts_with(&c.id) && c.name == item.name)
            })
        })
        .map(|c| c.image.as_str())
        .filter(|image| !image.is_empty())
        .unwrap_or(&item.status)
}

fn age(item: &StaleContainerFinding, lang: Language) -> String {
    if item.age_hours <= 0. {
        return item.status.clone();
    }
    let hours = item.age_hours.floor() as usize;
    if hours < 24 || !hours.is_multiple_of(24) {
        return format!("{hours} {}", L10n::pick(lang, "ч", "h"));
    }
    let days = hours / 24;
    let unit = match lang {
        Language::En if days == 1 => "day",
        Language::En => "days",
        Language::Ru => ru_plural(days, "день", "дня", "дней"),
    };
    format!("{days} {unit}")
}

fn container_name(item: &StaleContainerFinding) -> &str {
    if item.name.is_empty() {
        &item.id
    } else {
        &item.name
    }
}

fn containers(
    controller: &Entity<FleetController>,
    ctrl: &FleetController,
    theme: &FleetTheme,
) -> Div {
    let lang = ctrl.language;
    let stale = &ctrl.cleanup.audit.stale_containers;
    let all_selected = !stale.is_empty() && ctrl.cleanup.selected.len() == stale.len();
    let ctrl_toggle_all = controller.clone();
    div()
        .flex_shrink_0()
        .px(px(design::GUTTER))
        .py(px(16.0))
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
                        .text_size(px(16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.text)
                        .child(L10n::pick(
                            lang,
                            "Временные контейнеры",
                            "Temporary containers",
                        )),
                )
                .child(
                    div()
                        .rounded(px(5.))
                        .bg(theme.amber.bg)
                        .px(px(8.))
                        .py(px(4.))
                        .text_color(theme.amber.fg)
                        .text_size(px(12.))
                        .child(L10n::pick(lang, "Старше 24 часов", "Older than 24 hours")),
                )
                .when(stale.len() > 1, |el| {
                    el.child(
                        div()
                            .id("clean-toggle-all")
                            .cursor_pointer()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.blue.fg)
                            .child(match (lang, all_selected) {
                                (Language::Ru, true) => {
                                    format!("Снять выбор ({})", stale.len())
                                }
                                (Language::Ru, false) => {
                                    format!("Выбрать все ({})", stale.len())
                                }
                                (Language::En, true) => {
                                    format!("Deselect all ({})", stale.len())
                                }
                                (Language::En, false) => {
                                    format!("Select all ({})", stale.len())
                                }
                            })
                            .on_click(move |_, _, cx| {
                                ctrl_toggle_all.update(cx, |c, cx| c.toggle_clean_select_all(cx));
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
                .gap(px(7.))
                .children(stale.iter().map(|item| {
                    let key = item.key();
                    let checked = ctrl.cleanup.selected.contains(&key);
                    let ctrl_item = controller.clone();
                    let key_click = key.clone();

                    div()
                        .id(format!("clean-stale-row-{key}"))
                        .px(px(15.))
                        .rounded(px(7.))
                        .bg(if checked {
                            theme.amber.bg
                        } else {
                            theme.surface
                        })
                        .hover(|s| s.bg(theme.surface_hover))
                        .py(px(14.))
                        .border_1()
                        .border_color(if checked {
                            theme.amber.fg
                        } else {
                            theme.border_strong
                        })
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .on_click(move |_, _, cx| {
                            ctrl_item.update(cx, |c, cx| c.toggle_clean_item(&key_click, cx));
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
                                    design::control_edge(theme)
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
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(3.))
                                .child(
                                    design::label(container_name(item).to_owned(), theme)
                                        .font_family(MONO_FONT),
                                )
                                .child(
                                    design::hint(container_image(ctrl, item).to_owned(), theme)
                                        .truncate(),
                                ),
                        )
                        .child(
                            design::label(
                                format!(
                                    "{} {}",
                                    L10n::pick(lang, "На", "On"),
                                    ctrl.title(&item.host)
                                ),
                                theme,
                            )
                            .w(px(130.)),
                        )
                        .child(
                            design::hint(age(item, lang), theme)
                                .w(px(88.))
                                .font_family(MONO_FONT),
                        )
                }))
                .into_any_element()
        })
}

fn mutagen_sessions(
    controller: &Entity<FleetController>,
    ctrl: &FleetController,
    theme: &FleetTheme,
) -> Div {
    let lang = ctrl.language;
    let mutagen = &ctrl.cleanup.audit.mutagen_issues;
    div()
        .flex_shrink_0()
        .mx(px(design::GUTTER))
        .pt(px(8.))
        .pb(px(20.))
        .border_b_1()
        .border_color(theme.border)
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.text)
                        .child(L10n::pick(lang, "Синхронизация Mutagen", "Mutagen sync")),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(13.))
                        .text_color(theme.text_secondary)
                        .map(|el| {
                            if ctrl.cleanup.loading {
                                el.child(L10n::pick(lang, "Проверка…", "Checking…"))
                            } else if !ctrl.cleanup.audit.ok {
                                el.child(L10n::pick(lang, "Нет данных", "Unavailable"))
                            } else if mutagen.is_empty() {
                                el.text_color(theme.green.fg)
                                    .child(check(theme))
                                    .child(L10n::pick(lang, "Нет конфликтов", "No conflicts"))
                            } else {
                                el.font_family(MONO_FONT).child("mutagen sync list")
                            }
                        }),
                ),
        )
        .when(!mutagen.is_empty(), |el| {
            el.child(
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
                            L10n::pick(lang, "отключён", "disconnected").to_string()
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
                                    .text_size(px(12.))
                                    .text_color(theme.amber.fg)
                                    .child(issue_txt),
                            )
                            .child(
                                div()
                                    .id(format!("mutagen-inspect-{idx}-{}", m.name))
                                    .cursor_pointer()
                                    .font_family(MONO_FONT)
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.blue.fg)
                                    .child(L10n::pick(lang, "Детали", "Inspect"))
                                    .on_click(move |_, _, cx| {
                                        ctrl_inspect.update(cx, |c, cx| {
                                            c.inspect_mutagen_session(session_name.clone(), cx)
                                        });
                                    }),
                            )
                    })),
            )
        })
        .when_some(
            ctrl.cleanup.mutagen_inspect_text.as_ref(),
            |el, (name, text)| {
                let body = inspected_lines(text, lang);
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
            },
        )
}

fn inspected_lines(text: &str, lang: Language) -> String {
    let mut lines = text.lines();
    let mut body = lines.by_ref().take(80).collect::<Vec<_>>().join("\n");
    let remaining = lines.count();
    if remaining > 0 {
        let suffix = match lang {
            Language::Ru => format!("\n… (ещё строк: {remaining})"),
            Language::En => format!("\n… (+{remaining} lines)"),
        };
        body.push_str(&suffix);
    }
    body
}

fn disks(ctrl: &FleetController, theme: &FleetTheme) -> Div {
    let lang = ctrl.language;
    let free = |gb: f64| match lang {
        Language::Ru => format!("Свободно {gb:.0} {}", super::gib(lang)),
        Language::En => format!("{gb:.0} {} free", super::gib(lang)),
    };
    div()
        .flex_shrink_0()
        .px(px(design::GUTTER))
        .pt(px(20.))
        .pb(px(8.))
        .flex()
        .flex_col()
        .gap(px(18.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.text)
                        .child(L10n::pick(lang, "Занято на дисках", "Disk space used")),
                )
                .child(
                    design::hint(
                        if ctrl.hosts.iter().any(|h| h.reachable) {
                            free(ctrl.total_disk_free_gb())
                        } else {
                            L10n::pick(lang, "Нет данных", "Unavailable").to_owned()
                        },
                        theme,
                    )
                    .font_family(MONO_FONT),
                ),
        )
        .child(
            div()
                .flex()
                .gap(px(22.))
                .flex_wrap()
                .children(ctrl.hosts.iter().map(|h| {
                    let tight = h.is_disk_tight();
                    let bar = if tight {
                        theme.amber.bar
                    } else {
                        design::control_edge(theme)
                    };
                    let pct = if h.reachable {
                        h.disk_used_pct.min(100)
                    } else {
                        0
                    };
                    div()
                        .flex_1()
                        .min_w(px(155.))
                        .flex()
                        .flex_col()
                        .gap(px(9.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.))
                                .child(
                                    design::label(h.title().to_owned(), theme)
                                        .min_w_0()
                                        .truncate(),
                                )
                                .child(
                                    design::hint(
                                        if h.reachable {
                                            format!("{pct}%")
                                        } else {
                                            "—".into()
                                        },
                                        theme,
                                    )
                                    .font_family(MONO_FONT)
                                    .flex_shrink_0(),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(px(6.))
                                .rounded_full()
                                .bg(theme.track_subtle)
                                .overflow_hidden()
                                .child(div().h_full().w(relative(pct as f32 / 100.)).bg(bar)),
                        )
                        .child(
                            design::hint(
                                if h.reachable {
                                    free(h.disk_free_gb)
                                } else {
                                    L10n::pick(lang, "Нет связи", "Offline").to_owned()
                                },
                                theme,
                            )
                            .when(tight, |el| el.text_color(theme.amber.fg)),
                        )
                })),
        )
}

fn block_reason(ctrl: &FleetController) -> Option<&'static str> {
    let lang = ctrl.language;
    Some(if ctrl.cleanup.deleting {
        L10n::pick(lang, "Fleet удаляет контейнеры…", "Removing containers…")
    } else if ctrl.is_polling {
        L10n::pick(
            lang,
            "Дождитесь проверки машин.",
            "Wait for the worker check to finish.",
        )
    } else if ctrl.busy_action || ctrl.editor.saving {
        L10n::pick(
            lang,
            "Дождитесь завершения операции.",
            "Wait for the current operation to finish.",
        )
    } else if !ctrl.can_change_containers() {
        L10n::pick(
            lang,
            "Данные устарели. Проверьте машины снова.",
            "Data is stale. Check workers again.",
        )
    } else if ctrl.cleanup.audit.stale_containers.is_empty() {
        L10n::pick(
            lang,
            "Нет контейнеров для удаления.",
            "No containers to remove.",
        )
    } else if ctrl.cleanup.selected.is_empty() {
        L10n::pick(
            lang,
            "Выберите контейнеры для удаления.",
            "Select containers to remove.",
        )
    } else {
        return None;
    })
}

fn confirmation(
    controller: &Entity<FleetController>,
    ctrl: &FleetController,
    theme: &FleetTheme,
) -> AnyElement {
    let lang = ctrl.language;
    let items = ctrl
        .cleanup
        .audit
        .stale_containers
        .iter()
        .filter(|item| ctrl.cleanup.selected.contains(&item.key()))
        .collect::<Vec<_>>();
    let title = match items.as_slice() {
        [item] => match lang {
            Language::Ru => format!("Удалить контейнер на {}?", ctrl.title(&item.host)),
            Language::En => format!("Remove container on {}?", ctrl.title(&item.host)),
        },
        _ => format!("{}?", L10n::remove_containers_cta(lang, items.len())),
    };
    let names = items
        .iter()
        .map(|item| {
            if items.len() == 1 {
                container_name(item).to_owned()
            } else {
                format!("{} · {}", ctrl.title(&item.host), container_name(item))
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let description = match (lang, items.len()) {
        (Language::Ru, 1) => format!("Fleet удалит {names}. Отменить удаление нельзя."),
        (Language::En, 1) => format!("Fleet will remove {names}. This cannot be undone."),
        (Language::Ru, _) => format!("Отменить удаление нельзя.\n{names}"),
        (Language::En, _) => format!("This cannot be undone.\n{names}"),
    };
    modal_backdrop("clean-confirm-backdrop", controller, theme)
        .child(
            modal_card("clean-confirm-card", 746., 480., theme)
                .child(
                    div()
                        .id("clean-confirm-scroll")
                        .min_h_0()
                        .overflow_y_scroll()
                        .px(px(design::GUTTER))
                        .pt(px(22.))
                        .pb(px(6.))
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(design::title(title, theme).flex_shrink_0())
                        .child(
                            design::hint(description, theme)
                                .text_size(px(14.))
                                .line_height(px(20.))
                                .flex_shrink_0(),
                        ),
                )
                .child(footer(controller, ctrl, theme)),
        )
        .into_any_element()
}

fn footer(controller: &Entity<FleetController>, ctrl: &FleetController, theme: &FleetTheme) -> Div {
    let lang = ctrl.language;
    let count = ctrl.cleanup.selected.len();
    let confirm = ctrl.cleanup.confirm_delete && count > 0;
    let cancel = controller.clone();
    let apply = controller.clone();
    let reason = block_reason(ctrl);
    let hint = if let Some(reason) = reason {
        reason.to_owned()
    } else if confirm && count == 1 {
        ctrl.cleanup
            .audit
            .stale_containers
            .iter()
            .find(|item| ctrl.cleanup.selected.contains(&item.key()))
            .map(|item| format!("{} · {}", container_image(ctrl, item), age(item, lang)))
            .unwrap_or_default()
    } else {
        format!("{} {count}", L10n::pick(lang, "Выбрано", "Selected"))
    };
    let selected = ctrl.cleanup.selected.clone();
    design::footer(theme)
        // The card clips its content to a rectangle, so a colored footer rounds its own corners.
        .rounded_b(px(CARD_RADIUS - 1.))
        .when(!confirm, |el| el.bg(theme.sidebar_bg))
        .when(confirm, |el| el.border_color(theme.surface))
        .child(
            design::hint(hint, theme)
                .flex_1()
                .min_w_0()
                .when(confirm && reason.is_none(), |el| {
                    el.font_family(MONO_FONT).truncate()
                }),
        )
        .child(
            design::button(
                if confirm {
                    "clean-cancel-confirm-btn"
                } else {
                    "clean-cancel-btn"
                },
                Action::Secondary,
                theme,
            )
            .child(L10n::pick(lang, "Отмена", "Cancel"))
            .on_click(move |_, _, cx| {
                cancel.update(cx, |c, cx| {
                    if confirm {
                        c.cancel_clean_confirm(cx)
                    } else {
                        c.close_modal(cx)
                    }
                })
            }),
        )
        .child(
            design::button(
                if confirm {
                    "clean-delete-btn"
                } else {
                    "clean-continue-btn"
                },
                if reason.is_some() {
                    Action::Disabled
                } else if confirm {
                    Action::ConfirmDanger
                } else {
                    Action::Primary
                },
                theme,
            )
            .debug_selector(|| "clean-apply-btn".into())
            .when(reason.is_none(), |el| {
                el.on_click(move |event, _, cx| {
                    apply.update(cx, |c, cx| {
                        if event.standard_click()
                            && c.cleanup.confirm_delete == confirm
                            && c.cleanup.selected == selected
                            && c.can_change_containers()
                        {
                            c.request_delete_selected_stale_containers(cx)
                        } else {
                            cx.notify();
                        }
                    })
                })
            })
            .child(if confirm && count == 1 {
                L10n::pick(lang, "Удалить контейнер", "Remove container").to_owned()
            } else if confirm {
                L10n::remove_containers_cta(lang, count)
            } else {
                L10n::pick(lang, "Продолжить", "Continue").to_owned()
            }),
        )
}

#[cfg(test)]
mod tests {
    use super::{Language, inspected_lines};
    #[test]
    fn mutagen_output_limits_preview_and_counts_remaining_lines() {
        let input = "строка\n".repeat(82);
        let short = inspected_lines(&input, Language::Ru);
        assert_eq!(short.lines().count(), 81);
        assert!(short.ends_with("ещё строк: 2)"));
        assert_eq!(
            inspected_lines("first\nsecond\n", Language::En),
            "first\nsecond"
        );
    }
}
