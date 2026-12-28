//! Keep template inputs separate from the task. Enter must never submit a launch or a save.
use super::*;
use fleet_core::monitor::valid_groups;
use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Command {
    Omit,
    Keep,
    Edit,
}

pub(super) struct Editor {
    original: TaskTemplate,
    pub(super) duplicate: bool,
    // At capacity, only a different, unchanged row may be explicitly replaced.
    eligible: HashSet<String>,
    choosing: bool,
    replacement: Option<TaskTemplate>,
    name: Entity<InputState>,
    host: Entity<InputState>,
    group: Entity<InputState>,
    cwd: Entity<InputState>,
    sync: Entity<InputState>,
    locks: Entity<InputState>,
    bg: bool,
    exclusive: bool,
    command: Entity<InputState>,
    mode: Command,
    _subscriptions: Vec<Subscription>,
}

pub(super) fn copy_name(name: &str, rows: &[TaskTemplate], lang: Language) -> String {
    let copy = L10n::pick(lang, "копия", "copy");
    for n in 1.. {
        let suffix = if n == 1 {
            format!(" ({copy})")
        } else {
            format!(" ({copy} {n})")
        };
        let prefix: String = name
            .chars()
            .take(storage::MAX_NAME_CHARS - suffix.chars().count())
            .collect();
        let candidate = format!("{}{suffix}", prefix.trim_end());
        if !rows.iter().any(|row| row.name == candidate) {
            return candidate;
        }
    }
    unreachable!()
}

// A catalog can contain legacy names which cannot be entered when adding a worker.
// Keep an existing target even when it is offline or missing from this catalog.
pub(super) fn worker_name(value: &str, original: &str, hosts: &[HostConfig]) -> Option<String> {
    let name = value.trim();
    if name.eq_ignore_ascii_case("auto") {
        return Some("auto".into());
    }
    if value == original {
        return Some(original.to_owned());
    }
    let mut matching = hosts.iter().filter(|host| host.matches(name));
    match (matching.next(), matching.next()) {
        (Some(host), None) => Some(host.name.clone()),
        _ => None,
    }
}

impl Editor {
    pub(super) fn new(
        original: &TaskTemplate,
        duplicate: bool,
        rows: &[TaskTemplate],
        lang: Language,
        window: &mut Window,
        cx: &mut Context<MainWindowView>,
    ) -> Self {
        let name = if duplicate {
            copy_name(&original.name, rows, lang)
        } else {
            original.name.clone()
        };
        let mut subscriptions = Vec::new();
        let mut field = |value: String| {
            let input = cx.new(|cx| InputState::new(window, cx).default_value(value));
            subscriptions.push(cx.subscribe_in(
                &input,
                window,
                |_, _, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                },
            ));
            input
        };
        Self {
            original: original.clone(),
            duplicate,
            eligible: rows
                .iter()
                .filter(|row| row.name != original.name)
                .map(|row| row.name.clone())
                .collect(),
            choosing: false,
            replacement: None,
            name: field(name),
            host: field(original.host.clone()),
            group: field(original.group.clone().unwrap_or_default()),
            cwd: field(original.cwd.clone()),
            sync: field(original.sync_local_dir.clone().unwrap_or_default()),
            locks: field(original.locks.join(", ")),
            bg: original.bg,
            exclusive: original.exclusive,
            command: field(original.command.clone().unwrap_or_default()),
            mode: if duplicate || original.command.is_none() {
                Command::Omit
            } else {
                Command::Keep
            },
            _subscriptions: subscriptions,
        }
    }

    // A rename or deletion elsewhere must not turn this edit into an overwrite of another row.
    pub(super) fn recover(&mut self, previous: &[TaskTemplate], rows: &[TaskTemplate]) -> bool {
        self.choosing = false;
        self.replacement = None;
        self.eligible.retain(|name| {
            previous
                .iter()
                .find(|row| &row.name == name)
                .is_some_and(|row| rows.contains(row))
        });
        if previous.contains(&self.original) && !rows.contains(&self.original) {
            self.duplicate = true;
            self.mode = Command::Omit;
            return true;
        }
        false
    }

    fn change(
        &self,
        panel: &Panel,
        lang: Language,
        cx: &App,
    ) -> Result<(TaskTemplate, Option<usize>), &'static str> {
        let target = if self.duplicate {
            self.replacement.as_ref()
        } else {
            Some(&self.original)
        };
        let replacing = target
            .map(|expected| {
                panel
                    .rows
                    .iter()
                    .position(|row| row == expected)
                    .ok_or_else(|| {
                        L10n::pick(
                            lang,
                            "Шаблон изменился. Откройте его снова.",
                            "This template changed. Reopen it.",
                        )
                    })
            })
            .transpose()?;
        let host = worker_name(
            &self.host.read(cx).value(),
            &self.original.host,
            &panel.hosts,
        )
        .ok_or_else(|| {
            L10n::pick(
                lang,
                "Укажите однозначное имя машины из списка или auto.",
                "Enter an unambiguous worker name from the list or auto.",
            )
        })?;
        let group = self.group.read(cx).value().trim().to_owned();
        let sync = self.sync.read(cx).value().to_string();
        let item = TaskTemplate {
            name: self.name.read(cx).value().trim().to_owned(),
            host,
            group: (!group.is_empty()).then_some(group),
            cwd: self.cwd.read(cx).value().to_string(),
            sync_local_dir: (!sync.trim().is_empty()).then_some(sync),
            locks: lock_names(&self.locks.read(cx).value()),
            bg: self.bg,
            exclusive: self.exclusive,
            command: match self.mode {
                Command::Omit => None,
                Command::Keep => self.original.command.clone(),
                Command::Edit => {
                    let text = self.command.read(cx).value().to_string();
                    if text.trim().is_empty() {
                        return Err(L10n::pick(
                            lang,
                            "Введите команду или уберите её.",
                            "Enter a command or omit it.",
                        ));
                    }
                    Some(text)
                }
            },
        };
        if !valid_groups(item.group.as_slice()) {
            return Err(L10n::pick(
                lang,
                "Проверьте имя группы или очистите поле.",
                "Check the group name or clear the field.",
            ));
        }
        if let Some(reason) = lock_error(
            &Requirements {
                locks: item.locks.clone(),
                exclusive: item.exclusive,
                ..Default::default()
            },
            lang,
        ) {
            return Err(reason);
        }
        if let Some(reason) = save_block(&panel.rows, &item, replacing, lang) {
            return Err(reason);
        }
        Ok((item, replacing))
    }

    pub(super) fn fields(
        &self,
        panel: &Panel,
        ctrl: &FleetController,
        t: &FleetTheme,
        cx: &Context<MainWindowView>,
    ) -> Div {
        let lang = ctrl.language;
        if self.choosing {
            return self.candidates(panel, lang, t, cx);
        }
        let field = |label, state: &Entity<InputState>, id: &'static str| {
            render_input_field(label, state, t).debug_selector(move || id.into())
        };
        let line = || div().flex().flex_shrink_0().items_center().gap(px(14.));
        let toggle = |id: &'static str, text: &'static str, state: bool, action: fn(&mut Self)| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .flex()
                .items_center()
                .gap(px(8.))
                .cursor_pointer()
                .child(design::switch(state, t))
                .child(design::label(text, t))
                .on_click(cx.listener(move |view, _, _, cx| {
                    if let Some(editor) = &mut view.run_form.templates.editor {
                        action(editor);
                        cx.notify();
                    }
                }))
        };
        let hint = L10n::pick(
            lang,
            "Для автовыбора машины укажите auto. Чтобы не копировать проект, оставьте папку на этом Mac пустой.",
            "Enter auto to pick a worker automatically. Leave the local folder empty to skip copying the project.",
        );
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(15.))
            .child(
                line()
                    .child(
                        field(
                            L10n::pick(lang, "Название шаблона", "Template name"),
                            &self.name,
                            "template-name",
                        )
                        .flex_grow(1.6),
                    )
                    .child(field(
                        L10n::pick(lang, "Машина", "Worker"),
                        &self.host,
                        "template-host",
                    ))
                    .child(field(
                        L10n::pick(lang, "Группа", "Group"),
                        &self.group,
                        "template-group",
                    )),
            )
            .child(
                line()
                    .child(field(
                        L10n::pick(lang, "Папка на машине", "Folder on worker"),
                        &self.cwd,
                        "template-cwd",
                    ))
                    .child(field(
                        L10n::pick(
                            lang,
                            "Папка проекта на этом Mac",
                            "Project folder on this Mac",
                        ),
                        &self.sync,
                        "template-sync",
                    )),
            )
            .child(design::hint(hint, t))
            .child(line().child(field(
                L10n::pick(lang, "Ресурсы через запятую", "Comma-separated resources"),
                &self.locks,
                "template-locks",
            )))
            .child(
                line()
                    .gap(px(28.))
                    .child(toggle(
                        "template-exclusive",
                        L10n::pick(lang, "Зарезервировать машину", "Reserve entire worker"),
                        self.exclusive,
                        |editor| editor.exclusive = !editor.exclusive,
                    ))
                    .child(toggle(
                        "template-bg",
                        L10n::pick(lang, "В фоне через Rex", "Use Rex in background"),
                        self.bg,
                        |editor| editor.bg = !editor.bg,
                    )),
            )
            .child(self.command_options(ctrl, t, cx))
    }

    fn command_options(
        &self,
        ctrl: &FleetController,
        t: &FleetTheme,
        cx: &Context<MainWindowView>,
    ) -> Div {
        let lang = ctrl.language;
        let keep = if self.duplicate {
            L10n::pick(lang, "Скопировать", "Copy command")
        } else {
            L10n::pick(lang, "Оставить", "Keep")
        };
        let edit = if self.original.command.is_some() {
            L10n::pick(lang, "Изменить", "Edit")
        } else {
            L10n::pick(lang, "Добавить", "Add")
        };
        let omit = if self.original.command.is_some() && !self.duplicate {
            L10n::pick(lang, "Убрать", "Remove")
        } else {
            L10n::pick(lang, "Без команды", "No command")
        };
        let choices = [
            ("template-keep-command", Command::Keep, keep),
            ("template-edit-command", Command::Edit, edit),
            ("template-omit-command", Command::Omit, omit),
        ];
        let hint = if ctrl.client.is_demo() {
            L10n::pick(
                lang,
                "Демо. Шаблоны доступны до закрытия окна приложения.",
                "Demo templates last only while the app window is open.",
            )
        } else {
            L10n::pick(
                lang,
                "Fleet хранит шаблоны на этом Mac открытым текстом. Не сохраняйте секреты.",
                "Fleet stores templates in plain text on this Mac. Leave out secrets.",
            )
        };
        design::panel(t)
            .bg(t.sidebar_bg)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(design::label(L10n::pick(lang, "Команда", "Command"), t).flex_1())
                    .children(
                        choices
                            .into_iter()
                            .filter(|(_, mode, _)| {
                                *mode != Command::Keep || self.original.command.is_some()
                            })
                            .map(|(id, mode, text)| {
                                design::choice(id, mode == self.mode, t)
                                    .debug_selector(move || id.into())
                                    .child(text)
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        if let Some(editor) = &mut view.run_form.templates.editor {
                                            editor.mode = mode;
                                            cx.notify();
                                        }
                                    }))
                            }),
                    ),
            )
            .when(self.mode == Command::Edit, |el| {
                el.child(
                    div().flex().child(
                        render_input_field(
                            L10n::pick(lang, "Сохранить команду", "Include command"),
                            &self.command,
                            t,
                        )
                        .debug_selector(|| "template-command-text".into()),
                    ),
                )
            })
            .child(design::hint(hint, t))
    }

    fn candidates(
        &self,
        panel: &Panel,
        lang: Language,
        t: &FleetTheme,
        cx: &Context<MainWindowView>,
    ) -> Div {
        let prompt = if self.eligible.is_empty() {
            L10n::pick(
                lang,
                "Не осталось неизменённых шаблонов. Освободите место в другом окне и обновите список.",
                "No unchanged templates remain. Free a slot in another window and refresh this list.",
            )
        } else {
            L10n::pick(
                lang,
                "Выберите шаблон для замены. Здесь видны только другие шаблоны, которые не изменились.",
                "Choose a template to replace. This list shows only other templates that have not changed.",
            )
        };
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(8.))
            .child(design::hint(prompt, t))
            .children(
                panel
                    .rows
                    .iter()
                    .enumerate()
                    .filter(|(_, row)| self.eligible.contains(&row.name))
                    .map(|(index, row)| {
                        let expected = row.clone();
                        div()
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(12.))
                            .border_t_1()
                            .border_color(t.border)
                            .pt(px(8.))
                            .child(design::label(row.name.clone(), t).flex_1().min_w_0())
                            .child(design::hint(row.host.clone(), t).max_w(px(140.)).truncate())
                            .child(
                                design::button(("template-candidate", index), Action::Secondary, t)
                                    .debug_selector(move || format!("template-candidate-{index}"))
                                    .child(L10n::pick(lang, "Выбрать", "Choose"))
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        let panel = &mut view.run_form.templates;
                                        if panel.ready()
                                            && panel.rows.get(index) == Some(&expected)
                                            && let Some(editor) = &mut panel.editor
                                            && editor.choosing
                                            && editor.eligible.contains(&expected.name)
                                        {
                                            editor.replacement = Some(expected.clone());
                                            editor.choosing = false;
                                            cx.notify();
                                        }
                                    })),
                            )
                    }),
            )
    }

    pub(super) fn footer(
        &self,
        panel: &Panel,
        lang: Language,
        t: &FleetTheme,
        cx: &Context<MainWindowView>,
    ) -> Div {
        if self.choosing {
            return design::footer(t)
                .child(
                    design::button("template-refresh", Action::Secondary, t)
                        .debug_selector(|| "template-refresh".into())
                        .child(L10n::pick(lang, "Обновить список", "Refresh list"))
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.update_templates(Operation::Load, window, cx);
                        })),
                )
                .child(
                    design::button("template-return", Action::Secondary, t)
                        .debug_selector(|| "template-return".into())
                        .child(L10n::pick(lang, "К правкам", "Back to edits"))
                        .on_click(cx.listener(|view, _, _, cx| {
                            if let Some(editor) = &mut view.run_form.templates.editor {
                                editor.choosing = false;
                                cx.notify();
                            }
                        })),
                );
        }
        let full = self.duplicate && panel.rows.len() >= MAX_TEMPLATES;
        let blocked = if full && self.replacement.is_none() {
            Some(L10n::pick(
                lang,
                "В списке 32 шаблона. Выберите один для замены.",
                "32 templates saved. Choose one to replace.",
            ))
        } else {
            self.change(panel, lang, cx).err()
        };
        let hint = blocked.unwrap_or_else(|| {
            L10n::pick(
                lang,
                "Текущая задача не изменится.",
                "The current task will stay unchanged.",
            )
        });
        let replacing = self.replacement.is_some();
        let save = if replacing {
            L10n::pick(lang, "Заменить", "Replace")
        } else if self.duplicate {
            L10n::pick(lang, "Сохранить копию", "Save copy")
        } else {
            L10n::pick(lang, "Сохранить", "Save")
        };
        design::footer(t)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .when_some(self.replacement.as_ref(), |el, row| {
                        let warning = match lang {
                            Language::Ru => format!("Копия заменит шаблон «{}».", row.name),
                            Language::En => format!("The copy will replace “{}”.", row.name),
                        };
                        el.child(design::label(warning, t).text_color(t.orange.fg))
                    })
                    .child(
                        design::hint(hint, t)
                            .flex_1()
                            .when(blocked.is_some(), |el| {
                                el.text_color(t.amber.fg)
                                    .debug_selector(|| "template-blocked".into())
                            }),
                    ),
            )
            .when(full, |el| {
                el.child(
                    design::button("template-free-space", Action::Secondary, t)
                        .debug_selector(|| "template-free-space".into())
                        .child(L10n::pick(lang, "Выбрать замену", "Choose replacement"))
                        .on_click(cx.listener(|view, _, _, cx| {
                            if let Some(editor) = &mut view.run_form.templates.editor {
                                editor.choosing = true;
                                editor.replacement = None;
                                cx.notify();
                            }
                        })),
                )
            })
            .child(
                design::button("template-cancel", Action::Secondary, t)
                    .debug_selector(|| "template-cancel".into())
                    .child(L10n::pick(lang, "Отмена", "Cancel"))
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.run_form.templates.reset();
                        cx.notify();
                    })),
            )
            .child(
                design::button(
                    if replacing {
                        "template-replace"
                    } else {
                        "template-commit"
                    },
                    if blocked.is_some() || !panel.ready() {
                        Action::Disabled
                    } else if replacing {
                        Action::ConfirmDanger
                    } else {
                        Action::Primary
                    },
                    t,
                )
                .debug_selector(move || {
                    if replacing {
                        "template-replace".into()
                    } else {
                        "template-commit".into()
                    }
                })
                .child(save)
                .when(blocked.is_none() && panel.ready(), |el| {
                    let selected = self.replacement.clone();
                    el.on_click(cx.listener(move |view, _, window, cx| {
                        let panel = &view.run_form.templates;
                        let ctrl = view.controller.read(cx);
                        if !panel.ready() || ctrl.active_modal != ActiveModal::RunTask {
                            return;
                        }
                        let Some(editor) = &panel.editor else { return };
                        if editor.choosing || editor.replacement != selected {
                            return;
                        }
                        let Ok((item, replacing)) = editor.change(panel, ctrl.language, cx) else {
                            return;
                        };
                        let mut next = panel.rows.clone();
                        if let Some(index) = replacing {
                            next[index] = item;
                        } else {
                            next.insert(0, item);
                        }
                        view.update_templates(Operation::Write(next), window, cx);
                    }))
                }),
            )
    }
}
