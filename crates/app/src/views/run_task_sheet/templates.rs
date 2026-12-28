//! A template only fills the draft. Launching always goes through the normal form checks.
use super::*;
use fleet_core::settings::templates::{self as storage, MAX_TEMPLATES, TaskTemplate};

#[derive(Default)]
pub(super) struct Panel {
    pub(super) open: bool,
    rows: Vec<TaskTemplate>,
    include_command: bool,
    confirm: Option<usize>,
    pending: Option<Task<()>>,
    failed: bool,
    saved: bool,
}

impl RunTaskFormState {
    pub(in crate::views) fn close_templates(&mut self) {
        self.templates.open = false;
        self.templates.include_command = false;
        self.templates.confirm = None;
        self.templates.pending = None;
    }

    fn apply_template(&mut self, item: TaskTemplate, window: &mut Window, cx: &mut App) {
        self.close_templates();
        self.target_host = item.host;
        self.groups = item.group.into_iter().collect();
        self.bg_in_rex = item.bg;
        self.exclusive = item.exclusive;
        self.sync_before_run = item.sync_local_dir.is_some();
        self.prefer_measured = false;
        self.capture_changes = false;
        self.queue_priority = None;
        self.reasons = None;
        for (input, value) in [
            (&self.label_input, item.name),
            (&self.cmd_input, item.command.unwrap_or_default()),
            (
                &self.sync_dir_input,
                item.sync_local_dir.unwrap_or_default(),
            ),
            (&self.cwd_input, item.cwd),
            (&self.locks_input, item.locks.join(", ")),
        ] {
            input.update(cx, |state, cx| state.set_value(value, window, cx));
        }
    }

    fn draft(&self, cx: &App) -> TaskTemplate {
        TaskTemplate::from_form(self.build_request(cx), self.templates.include_command)
    }
}

impl MainWindowView {
    pub(super) fn open_templates(&mut self, cx: &mut Context<Self>) {
        self.run_form.close_templates();
        self.run_form.templates.open = true;
        self.run_form.templates.failed = false;
        self.update_templates(None, cx);
    }

    // Only the live client may touch the user's library. A demo keeps its own in memory.
    fn update_templates(&mut self, change: Option<Vec<TaskTemplate>>, cx: &mut Context<Self>) {
        let client = &self.controller.read(cx).client;
        let panel = &mut self.run_form.templates;
        panel.saved = change
            .as_ref()
            .is_some_and(|rows| rows.len() > panel.rows.len());
        if client.is_demo() {
            if let Some(rows) = change {
                panel.rows = rows;
            }
        } else {
            let catalog = client.catalog().to_owned();
            let previous = panel.rows.clone();
            let operation = cx.background_spawn(async move {
                match change {
                    Some(rows) => storage::save(&catalog, &previous, &rows).map(|_| rows),
                    None => storage::load(&catalog),
                }
            });
            panel.pending = Some(cx.spawn(async move |this, cx| {
                let result = operation.await;
                let _ = this.update(cx, |view, cx| {
                    let panel = &mut view.run_form.templates;
                    panel.pending = None;
                    panel.failed = result.is_err();
                    panel.rows = result.unwrap_or_default();
                    cx.notify();
                });
            }));
        }
        panel.confirm = None;
        panel.include_command = false;
        cx.notify();
    }

    fn template_action(
        &mut self,
        index: usize,
        remove: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = &mut self.run_form.templates;
        if panel.pending.is_some() || !panel.open || index >= panel.rows.len() {
            return;
        }
        if panel.confirm == Some(index) {
            if remove {
                let mut next = panel.rows.clone();
                next.remove(index);
                self.update_templates(Some(next), cx);
            } else {
                panel.confirm = None;
            }
        } else if remove {
            panel.confirm = Some(index);
        } else {
            let item = panel.rows[index].clone();
            self.run_form.apply_template(item, window, cx);
            self.check_project(true, cx);
        }
        cx.notify();
    }

    #[cfg(feature = "screenshots")]
    pub(crate) fn fill_template_example(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.fill_example(window, cx);
        let lang = self.controller.read(cx).language;
        self.run_form.templates.rows = [
            (
                "Сборка проекта",
                "Build project",
                "auto",
                Some("cargo build"),
            ),
            (
                "Проверка сайта",
                "Check website",
                "studio",
                Some("npm test"),
            ),
            ("Обновление данных", "Refresh data", "auto", None),
        ]
        .into_iter()
        .map(|(ru, en, host, cmd)| TaskTemplate {
            name: L10n::pick(lang, ru, en).into(),
            host: host.into(),
            group: None,
            cwd: "~/fleet-work/catalog".into(),
            command: cmd.map(str::to_owned),
            sync_local_dir: None,
            locks: Vec::new(),
            exclusive: false,
            bg: true,
        })
        .collect();
        self.open_templates(cx);
    }
}

fn save_block(panel: &Panel, item: &TaskTemplate, lang: Language) -> Option<&'static str> {
    if !item.valid() {
        Some(L10n::pick(
            lang,
            "Укажите имя до 80 символов. Проверьте поля задачи.",
            "Use a name of up to 80 characters and check the task fields.",
        ))
    } else if item.looks_private() {
        Some(L10n::pick(
            lang,
            "В полях могут быть секреты. Уберите их перед сохранением.",
            "These fields may contain secrets. Remove them before saving.",
        ))
    } else if panel.rows.iter().any(|row| row.name == item.name) {
        Some(L10n::pick(
            lang,
            "Шаблон с этим именем уже есть. Измените название задачи.",
            "That name is taken. Change the task name to save a new template.",
        ))
    } else if panel.rows.len() >= MAX_TEMPLATES {
        Some(L10n::pick(
            lang,
            "Уже есть 32 шаблона. Удалите один, чтобы добавить новый.",
            "32 templates saved. Delete one to make room.",
        ))
    } else {
        None
    }
}

fn current(
    form: &RunTaskFormState,
    ctrl: &FleetController,
    t: &FleetTheme,
    cx: &Context<MainWindowView>,
) -> Div {
    let lang = ctrl.language;
    let panel = &form.templates;
    let item = form.draft(cx);
    let blocked = save_block(panel, &item, lang);
    let saved = panel.saved && panel.rows.first().is_some_and(|r| r.name == item.name);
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
                        el.on_click(cx.listener(|v, _, _, cx| {
                            let item = v.run_form.draft(cx);
                            let panel = &v.run_form.templates;
                            if panel.open
                                && panel.pending.is_none()
                                && !panel.failed
                                && save_block(panel, &item, v.controller.read(cx).language)
                                    .is_none()
                            {
                                let mut next = panel.rows.clone();
                                next.insert(0, item);
                                v.update_templates(Some(next), cx);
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

fn row(
    index: usize,
    item: &TaskTemplate,
    confirming: bool,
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
    div()
        .id(("template-row", index))
        .flex()
        .items_center()
        .flex_shrink_0()
        .gap(px(10.))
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
                .child(design::hint(
                    if confirming {
                        L10n::pick(
                            lang,
                            "Удалить шаблон с этого Mac?",
                            "Delete this template from this Mac?",
                        )
                        .into()
                    } else {
                        format!("{host} · {command}")
                    },
                    t,
                )),
        )
        .child(
            design::button(("template-use", index), Action::Secondary, t)
                .debug_selector(move || format!("template-use-{index}"))
                .child(if confirming {
                    L10n::pick(lang, "Отмена", "Cancel")
                } else {
                    L10n::pick(lang, "Выбрать", "Use template")
                })
                .on_click(cx.listener(move |v, _, w, cx| v.template_action(index, false, w, cx))),
        )
        .child(
            design::button(
                ("template-delete", index),
                if confirming {
                    Action::ConfirmDanger
                } else {
                    Action::Danger
                },
                t,
            )
            .debug_selector(move || format!("template-delete-{index}"))
            .child(if confirming {
                L10n::pick(lang, "Да, удалить", "Confirm delete")
            } else {
                L10n::pick(lang, "Удалить", "Delete")
            })
            .on_click(cx.listener(move |v, _, w, cx| v.template_action(index, true, w, cx))),
        )
}

pub(super) fn sheet(
    controller: &Entity<FleetController>,
    form: &RunTaskFormState,
    t: &FleetTheme,
    cx: &Context<MainWindowView>,
) -> AnyElement {
    let ctrl = controller.read(cx);
    let lang = ctrl.language;
    let panel = &form.templates;
    let body = div()
        .id("template-body")
        .min_h_0()
        .overflow_y_scroll()
        .px(px(design::GUTTER))
        .py(px(16.))
        .flex()
        .flex_col()
        .gap(px(15.));
    let body = if panel.pending.is_some() {
        body.child(design::hint(
            L10n::pick(lang, "Подождите…", "Please wait…"),
            t,
        ))
    } else if panel.failed {
        let error = L10n::pick(
            lang,
            "Не удалось открыть или изменить шаблоны. Проверьте файл и его права. Откройте шаблоны снова.",
            "Could not read or update templates. Check the file and its permissions, then reopen templates.",
        );
        body.child(design::hint(error, t).text_color(t.orange.fg))
    } else {
        body.child(current(form, ctrl, t, cx)).child(
            div()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .gap(px(4.))
                .child(design::label(
                    L10n::pick(lang, "Сохранённые шаблоны", "Saved templates"),
                    t,
                ))
                .when(panel.rows.is_empty(), |el| {
                    el.child(design::hint(
                        L10n::pick(
                            lang,
                            "Здесь появятся шаблоны из сохранённых задач.",
                            "Save your first template from the current task.",
                        ),
                        t,
                    ))
                })
                .children(
                    panel
                        .rows
                        .iter()
                        .enumerate()
                        .map(|(i, item)| row(i, item, panel.confirm == Some(i), lang, t, cx)),
                ),
        )
    };
    modal_backdrop("templates-backdrop", controller, t)
        .child(
            modal_card("templates-card", 654., 620., t)
                .child(
                    design::header(t)
                        .child(
                            design::title(L10n::pick(lang, "Шаблоны задач", "Task templates"), t)
                                .flex_1(),
                        )
                        .child(close_button("templates-close", controller, t)),
                )
                .child(body)
                .child(
                    design::footer(t)
                        .child(
                            design::hint(
                                L10n::pick(
                                    lang,
                                    "Выбор заполнит форму. Задача не запустится.",
                                    "Selecting a template fills the form without running the task.",
                                ),
                                t,
                            )
                            .flex_1(),
                        )
                        .child(
                            design::button("template-back", Action::Secondary, t)
                                .debug_selector(|| "template-back".into())
                                .child(L10n::pick(lang, "К задаче", "Back to task"))
                                .on_click(cx.listener(|v, _, _, cx| {
                                    v.run_form.close_templates();
                                    cx.notify();
                                })),
                        ),
                ),
        )
        .into_any_element()
}
