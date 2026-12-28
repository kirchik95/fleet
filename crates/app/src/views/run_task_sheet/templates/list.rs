use super::*;
use gpui_kit::component::input::Input;

pub(super) fn current(
    form: &RunTaskFormState,
    ctrl: &FleetController,
    t: &FleetTheme,
    cx: &Context<MainWindowView>,
) -> Div {
    let lang = ctrl.language;
    let panel = &form.templates;
    let item = form.draft(cx);
    let blocked = save_block(&panel.rows, &item, None, lang);
    let saved = panel.notice == Some(Notice::Saved);
    let hint = if ctrl.client.is_demo() {
        L10n::pick(
            lang,
            "Демо. Шаблоны доступны до закрытия окна приложения.",
            "Demo templates last only while the app window is open.",
        )
    } else if panel.include_command {
        L10n::pick(
            lang,
            "Команда сохранится на этом Mac открытым текстом. Не сохраняйте пароли и токены.",
            "Fleet will save the command in plain text on this Mac. Leave out passwords and tokens.",
        )
    } else {
        L10n::pick(
            lang,
            "Fleet сохранит имя, пути и параметры на этом Mac. Не сохраняйте секреты.",
            "Fleet saves the name, paths and options on this Mac. Leave out secrets.",
        )
    };
    design::panel(t)
        .bg(t.sidebar_bg)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(design::hint(
                            L10n::pick(lang, "Текущая задача", "Current task"),
                            t,
                        ))
                        .child(design::label(item.name, t).truncate()),
                )
                .when(
                    !saved && !form.cmd_input.read(cx).value().trim().is_empty(),
                    |el| {
                        el.child(
                            div()
                                .id("template-command")
                                .debug_selector(|| "template-command".into())
                                .flex()
                                .items_center()
                                .gap(px(7.))
                                .cursor_pointer()
                                .child(design::switch(panel.include_command, t))
                                .child(design::label(
                                    L10n::pick(lang, "Сохранить команду", "Include command"),
                                    t,
                                ))
                                .on_click(cx.listener(|v, _, _, cx| {
                                    let panel = &mut v.run_form.templates;
                                    panel.include_command = !panel.include_command;
                                    cx.notify();
                                })),
                        )
                    },
                )
                .child(
                    design::button(
                        "template-save",
                        if blocked.is_none() {
                            Action::Primary
                        } else {
                            Action::Disabled
                        },
                        t,
                    )
                    .debug_selector(|| "template-save".into())
                    .child(L10n::pick(lang, "Сохранить", "Save"))
                    .when(blocked.is_none(), |el| {
                        el.on_click(cx.listener(|v, _, window, cx| {
                            let item = v.run_form.draft(cx);
                            let panel = &v.run_form.templates;
                            if panel.ready()
                                && panel.editor.is_none()
                                && v.controller.read(cx).active_modal == ActiveModal::RunTask
                                && save_block(
                                    &panel.rows,
                                    &item,
                                    None,
                                    v.controller.read(cx).language,
                                )
                                .is_none()
                            {
                                let mut next = panel.rows.clone();
                                next.insert(0, item);
                                v.update_templates(Operation::Write(next), window, cx);
                            }
                        }))
                    }),
                ),
        )
        .child(if saved {
            design::hint(L10n::pick(lang, "Шаблон сохранён.", "Template saved."), t)
                .text_color(t.green.fg)
        } else {
            design::hint(blocked.unwrap_or(hint), t)
                .when(blocked.is_some() || panel.include_command, |el| {
                    el.text_color(t.amber.fg)
                })
        })
}

// Only search what is displayed. Neither a path nor a command should be discoverable by probing.
pub(super) fn matches(item: &TaskTemplate, query: &str, lang: Language) -> bool {
    query.is_empty()
        || [&item.name, &item.host]
            .into_iter()
            .chain(item.group.iter())
            .any(|value| value.to_lowercase().contains(query))
        || (item.host == "auto" && L10n::pick(lang, "авто", "auto").contains(query))
}

fn row(
    index: usize,
    item: &TaskTemplate,
    panel: &Panel,
    lang: Language,
    t: &FleetTheme,
    cx: &Context<MainWindowView>,
) -> Stateful<Div> {
    let host = if item.host == "auto" {
        L10n::pick(lang, "Авто", "Auto")
    } else {
        &item.host
    };
    let command = if item.command.is_some() {
        L10n::pick(lang, "С командой", "With command")
    } else {
        L10n::pick(lang, "Без команды", "Without command")
    };
    let confirming = panel.confirm == Some(index);
    let details = if confirming {
        L10n::pick(
            lang,
            "Удалить шаблон с этого Mac?",
            "Delete this template from this Mac?",
        )
        .into()
    } else if let Some(group) = &item.group {
        format!("{host} · {group} · {command}")
    } else {
        format!("{host} · {command}")
    };
    let expected = std::rc::Rc::new(item.clone());
    let button = |id: &'static str, text: &'static str, style: Action, action: RowAction| {
        let expected = expected.clone();
        design::button((id, index), style, t)
            .debug_selector(move || format!("{id}-{index}"))
            .px(px(10.))
            .child(text)
            .when(!matches!(style, Action::Disabled), |el| {
                el.on_click(cx.listener(move |view, _, window, cx| {
                    view.template_action(index, &expected, action, window, cx)
                }))
            })
    };
    div()
        .id(("template-row", index))
        .flex()
        .items_center()
        .flex_shrink_0()
        .gap(px(8.))
        .py(px(10.))
        .border_t_1()
        .border_color(t.border)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(design::label(item.name.clone(), t).truncate())
                .child(design::hint(details, t).truncate()),
        )
        .map(|row| {
            if confirming {
                row.child(button(
                    "template-use",
                    L10n::pick(lang, "Отмена", "Cancel"),
                    Action::Secondary,
                    RowAction::Cancel,
                ))
                .child(button(
                    "template-delete",
                    L10n::pick(lang, "Да, удалить", "Confirm delete"),
                    Action::ConfirmDanger,
                    RowAction::Delete,
                ))
            } else {
                let copy_style = if panel.rows.len() < MAX_TEMPLATES {
                    Action::Secondary
                } else {
                    Action::Disabled
                };
                row.child(button(
                    "template-use",
                    L10n::pick(lang, "Выбрать", "Use template"),
                    Action::Secondary,
                    RowAction::Use,
                ))
                .child(button(
                    "template-edit",
                    L10n::pick(lang, "Изменить", "Edit"),
                    Action::Secondary,
                    RowAction::Edit,
                ))
                .child(button(
                    "template-duplicate",
                    L10n::pick(lang, "Дублировать", "Duplicate"),
                    copy_style,
                    RowAction::Duplicate,
                ))
                .child(button(
                    "template-delete",
                    L10n::pick(lang, "Удалить", "Delete"),
                    Action::Danger,
                    RowAction::AskDelete,
                ))
            }
        })
}

fn search(
    panel: &Panel,
    lang: Language,
    t: &FleetTheme,
    cx: &Context<MainWindowView>,
) -> Stateful<Div> {
    let empty = panel.query.read(cx).value().is_empty();
    div()
        .id("template-search")
        .debug_selector(|| "template-search".into())
        .w(px(288.))
        .h(px(design::CONTROL))
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(10.))
        .bg(t.surface_subtle)
        .rounded(px(design::RADIUS))
        .border_1()
        .border_color(design::control_edge(t))
        .child(
            svg()
                .path(icons::SEARCH)
                .size(px(15.))
                .text_color(t.text_secondary),
        )
        .child(
            div()
                .relative()
                .flex()
                .items_center()
                .flex_1()
                .min_w_0()
                .when(empty, |el| {
                    el.child(
                        design::hint(
                            L10n::pick(lang, "Имя, машина или группа", "Name, worker or group"),
                            t,
                        )
                        .absolute()
                        .line_height(px(18.)),
                    )
                })
                .child(
                    Input::new(&panel.query)
                        .flex_1()
                        .appearance(false)
                        .px_0()
                        .py_0()
                        .text_size(px(13.))
                        .line_height(px(18.)),
                ),
        )
        .when(!empty, |el| {
            el.child(
                div()
                    .id("template-search-clear")
                    .debug_selector(|| "template-search-clear".into())
                    .cursor_pointer()
                    .child(
                        svg()
                            .path(icons::CLOSE)
                            .size(px(14.))
                            .text_color(t.text_secondary),
                    )
                    .on_click(cx.listener(|v, _, window, cx| {
                        v.run_form.templates.clear_query(window, cx);
                        cx.notify();
                    })),
            )
        })
}

pub(super) fn rows(
    panel: &Panel,
    lang: Language,
    t: &FleetTheme,
    cx: &Context<MainWindowView>,
) -> Div {
    let query = panel.query.read(cx).value().trim().to_lowercase();
    // Keep the original indices through filtering, including on the confirmation screen.
    let results: Vec<_> = panel
        .rows
        .iter()
        .enumerate()
        .filter(|(_, item)| matches(item, &query, lang))
        .collect();
    div()
        .flex()
        .flex_col()
        .min_h_0()
        .gap(px(8.))
        .child(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(10.))
                .child(design::label(
                    L10n::pick(lang, "Сохранённые шаблоны", "Saved templates"),
                    t,
                ))
                .child(design::hint(format!("{} / {MAX_TEMPLATES}", panel.rows.len()), t).flex_1())
                .child(search(panel, lang, t, cx)),
        )
        .when(results.is_empty(), |el| {
            let text = if panel.rows.is_empty() {
                L10n::pick(
                    lang,
                    "Здесь появятся шаблоны из сохранённых задач.",
                    "Save your first template from the current task.",
                )
            } else {
                L10n::pick(
                    lang,
                    "Шаблонов по этому запросу нет.",
                    "No matching templates.",
                )
            };
            el.child(design::hint(text, t).debug_selector(|| "template-empty".into()))
        })
        .child(
            div()
                .id("template-results")
                .min_h_0()
                .max_h(px(300.))
                .overflow_y_scroll()
                .track_scroll(&panel.scroll)
                .flex()
                .flex_col()
                .children(
                    results
                        .into_iter()
                        .map(|(i, item)| row(i, item, panel, lang, t, cx)),
                ),
        )
}
