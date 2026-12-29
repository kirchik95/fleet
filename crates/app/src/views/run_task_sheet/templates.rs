//! A template only fills the draft. Launching always goes through the normal form checks.
use super::*;
use fleet_core::HostConfig;
use fleet_core::settings::templates::{self as storage, MAX_TEMPLATES, TaskTemplate};

mod editor;
mod list;
#[cfg(test)]
mod tests;

use editor::Editor;
use gpui_kit::component::input::InputEvent;

pub(super) struct Panel {
    pub(super) open: bool,
    rows: Vec<TaskTemplate>,
    hosts: Vec<HostConfig>,
    query: Entity<InputState>,
    _subscription: Subscription,
    scroll: ScrollHandle,
    editor: Option<Editor>,
    include_command: bool,
    confirm: Option<usize>,
    pending: Option<Task<()>>,
    notice: Option<Notice>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Notice {
    Saved,
    Edited,
    RecoveredCopy,
    ReadFailed,
    WriteFailed,
    TooLarge,
    Changed,
}

impl Panel {
    pub(super) fn new(window: &mut Window, cx: &mut Context<MainWindowView>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx));
        let subscription = cx.subscribe_in(&query, window, |view, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                let panel = &mut view.run_form.templates;
                panel.confirm = None;
                panel.scroll.scroll_to_item(0);
                cx.notify();
            }
        });
        Self {
            open: false,
            rows: Vec::new(),
            hosts: Vec::new(),
            query,
            _subscription: subscription,
            scroll: ScrollHandle::new(),
            editor: None,
            include_command: false,
            confirm: None,
            pending: None,
            notice: None,
        }
    }

    fn reset(&mut self) {
        self.editor = None;
        self.confirm = None;
        self.include_command = false;
        self.pending = None;
        self.notice = None;
    }

    fn ready(&self) -> bool {
        self.open && self.pending.is_none() && self.notice != Some(Notice::ReadFailed)
    }

    fn clear_query(&mut self, window: &mut Window, cx: &mut App) {
        self.query
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.confirm = None;
        self.scroll.scroll_to_item(0);
    }
}

impl RunTaskFormState {
    pub(in crate::views) fn close_templates(&mut self) {
        self.templates.open = false;
        self.templates.reset();
    }

    fn apply_template(&mut self, item: TaskTemplate, window: &mut Window, cx: &mut App) {
        self.close_templates();
        self.set_target(item.host, false);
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

fn save_block(
    rows: &[TaskTemplate],
    item: &TaskTemplate,
    replacing: Option<usize>,
    lang: Language,
) -> Option<&'static str> {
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
    } else if replacing.is_none() && rows.len() >= MAX_TEMPLATES {
        Some(L10n::pick(
            lang,
            "Уже есть 32 шаблона. Удалите один, чтобы добавить новый.",
            "32 templates saved. Delete one to make room.",
        ))
    } else if rows
        .iter()
        .enumerate()
        .any(|(i, row)| Some(i) != replacing && row.name == item.name)
    {
        Some(L10n::pick(
            lang,
            "Шаблон с этим именем уже есть. Выберите другое имя.",
            "That name is taken. Choose a different name.",
        ))
    } else {
        None
    }
}

impl MainWindowView {
    #[cfg(feature = "screenshots")]
    pub(crate) fn fill_template_example(
        &mut self,
        edit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
        let first = &mut self.run_form.templates.rows[0];
        first.group = Some("home".into());
        first.sync_local_dir = Some("~/Projects/catalog".into());
        first.locks.push("test-db".into());
        self.open_templates(window, cx);
        if edit {
            let item = self.run_form.templates.rows[0].clone();
            self.template_action(0, &item, RowAction::Edit, window, cx);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RowAction {
    Use,
    Edit,
    Duplicate,
    AskDelete,
    Delete,
    Cancel,
}

enum Operation {
    Load,
    Use(usize),
    Write(Vec<TaskTemplate>),
}

enum Outcome {
    Loaded(Vec<TaskTemplate>, Vec<HostConfig>),
    Rows(Vec<TaskTemplate>, Option<Notice>),
    Use(usize),
    Error(Notice),
}

// Re-read before applying a template, too. Never silently substitute a newly changed command.
fn perform(
    catalog: Option<&std::path::Path>,
    previous: &[TaskTemplate],
    operation: Operation,
) -> Outcome {
    let read = || match catalog {
        Some(path) => storage::load(path),
        None => Ok(previous.to_vec()),
    };
    match operation {
        Operation::Load => match read() {
            Ok(rows) => Outcome::Loaded(
                rows,
                catalog
                    .and_then(|path| fleet_core::load_host_configs_from(path).ok())
                    .unwrap_or_default(),
            ),
            Err(_) => Outcome::Error(Notice::ReadFailed),
        },
        Operation::Use(index) => match read() {
            Ok(rows) if rows == previous => Outcome::Use(index),
            Ok(rows) => Outcome::Rows(rows, Some(Notice::Changed)),
            Err(_) => Outcome::Error(Notice::ReadFailed),
        },
        Operation::Write(rows) => {
            if let Some(path) = catalog {
                if storage::save(path, previous, &rows).is_err() {
                    return match read() {
                        Ok(current) if current != previous => {
                            Outcome::Rows(current, Some(Notice::Changed))
                        }
                        _ if !storage::fits_file(&rows) => Outcome::Error(Notice::TooLarge),
                        _ => Outcome::Error(Notice::WriteFailed),
                    };
                }
            } else if !storage::fits_file(&rows) {
                return Outcome::Error(Notice::TooLarge);
            }
            let saved = (rows.len() >= previous.len()).then_some(Notice::Saved);
            Outcome::Rows(rows, saved)
        }
    }
}

impl MainWindowView {
    pub(super) fn open_templates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panel = &mut self.run_form.templates;
        panel.reset();
        panel.open = true;
        panel.clear_query(window, cx);
        self.update_templates(Operation::Load, window, cx);
    }

    // Only the live client may touch the user's library. A demo keeps its own in memory.
    fn update_templates(
        &mut self,
        operation: Operation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let client = &self.controller.read(cx).client;
        let panel = &mut self.run_form.templates;
        panel.confirm = None;
        panel.notice = None;
        if client.is_demo() {
            let result = perform(None, &panel.rows, operation);
            self.finish_templates(result, window, cx);
        } else {
            let catalog = client.catalog().to_owned();
            let previous = panel.rows.clone();
            let work =
                cx.background_spawn(async move { perform(Some(&catalog), &previous, operation) });
            panel.pending = Some(cx.spawn_in(window, async move |this, cx| {
                let result = work.await;
                let _ = this.update_in(cx, |view, window, cx| {
                    view.finish_templates(result, window, cx)
                });
            }));
            cx.notify();
        }
    }

    fn finish_templates(&mut self, result: Outcome, window: &mut Window, cx: &mut Context<Self>) {
        let panel = &mut self.run_form.templates;
        panel.pending = None;
        if !panel.open || self.controller.read(cx).active_modal != ActiveModal::RunTask {
            return;
        }
        match result {
            Outcome::Loaded(rows, hosts) => {
                if let Some(editor) = &mut panel.editor {
                    editor.recover(&panel.rows, &rows);
                }
                panel.rows = rows;
                let ctrl = self.controller.read(cx);
                panel.hosts = if ctrl.client.is_demo() {
                    ctrl.hosts
                        .iter()
                        .map(|host| HostConfig {
                            name: host.name.clone(),
                            display_name: host.display_name.clone(),
                            ssh: host.ssh.clone(),
                            rex: host.rex.clone().unwrap_or_default(),
                            ..Default::default()
                        })
                        .collect()
                } else {
                    hosts
                };
            }
            Outcome::Rows(rows, notice) => {
                panel.notice = notice;
                if let Some(editor) = &mut panel.editor
                    && notice == Some(Notice::Changed)
                    && editor.recover(&panel.rows, &rows)
                {
                    panel.notice = Some(Notice::RecoveredCopy);
                }
                panel.rows = rows;
                if notice == Some(Notice::Saved) {
                    panel.clear_query(window, cx);
                    if panel.editor.take().is_some() {
                        panel.notice = Some(Notice::Edited);
                    }
                }
                panel.include_command = false;
            }
            Outcome::Error(notice) => panel.notice = Some(notice),
            Outcome::Use(index) => {
                let Some(item) = panel.rows.get(index).cloned() else {
                    return;
                };
                self.run_form.apply_template(item, window, cx);
                self.check_project(true, cx);
            }
        }
        cx.notify();
    }

    fn template_action(
        &mut self,
        index: usize,
        expected: &TaskTemplate,
        action: RowAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ctrl = self.controller.read(cx);
        let panel = &mut self.run_form.templates;
        if ctrl.active_modal != ActiveModal::RunTask
            || !panel.ready()
            || panel.editor.is_some()
            || panel.rows.get(index) != Some(expected)
            || (panel.confirm == Some(index))
                != matches!(action, RowAction::Delete | RowAction::Cancel)
        {
            return;
        }
        match action {
            RowAction::Use => self.update_templates(Operation::Use(index), window, cx),
            RowAction::AskDelete => panel.confirm = Some(index),
            RowAction::Cancel => panel.confirm = None,
            RowAction::Delete => {
                let mut next = panel.rows.clone();
                next.remove(index);
                self.update_templates(Operation::Write(next), window, cx);
            }
            RowAction::Edit | RowAction::Duplicate => {
                let duplicate = action == RowAction::Duplicate;
                if duplicate && panel.rows.len() >= MAX_TEMPLATES {
                    return;
                }
                let lang = ctrl.language;
                panel.reset();
                panel.editor = Some(Editor::new(
                    expected,
                    duplicate,
                    &panel.rows,
                    lang,
                    window,
                    cx,
                ));
            }
        }
        cx.notify();
    }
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
    let title = match &panel.editor {
        Some(editor) if editor.duplicate => L10n::pick(lang, "Копия шаблона", "Duplicate template"),
        Some(_) => L10n::pick(lang, "Изменить шаблон", "Edit template"),
        None => L10n::pick(lang, "Шаблоны задач", "Task templates"),
    };
    let waiting = panel.pending.is_some();
    let mut body = div()
        .id("template-body")
        .min_h_0()
        .overflow_y_scroll()
        .px(px(design::GUTTER))
        .py(px(16.))
        .flex()
        .flex_col()
        .gap(px(15.));
    if waiting {
        body = body.child(design::hint(
            L10n::pick(lang, "Подождите…", "Please wait…"),
            t,
        ));
    } else {
        let error = match panel.notice {
            Some(Notice::ReadFailed) => Some(L10n::pick(
                lang,
                "Не удалось открыть шаблоны. Проверьте файл и его права. Откройте шаблоны снова.",
                "Could not read templates. Check the file and its permissions, then reopen templates.",
            )),
            Some(Notice::WriteFailed) => Some(L10n::pick(
                lang,
                "Не удалось сохранить изменения. Проверьте файл и его права. Повторите попытку.",
                "Could not save changes. Check the file and its permissions, then try again.",
            )),
            Some(Notice::TooLarge) => Some(L10n::pick(
                lang,
                "Файл шаблонов превысит 512 КиБ. Сократите поля или удалите лишний шаблон.",
                "The file would exceed 512 KiB. Shorten the fields or delete a template.",
            )),
            Some(Notice::RecoveredCopy) => Some(L10n::pick(
                lang,
                "Исходный шаблон изменили или удалили. Сохраните правки как копию. При необходимости снова выберите команду.",
                "The original changed or was deleted. Save your edits as a copy. Select the command again if needed.",
            )),
            Some(Notice::Changed) => Some(L10n::pick(
                lang,
                "Файл изменился. Fleet обновил список. Проверьте данные и повторите действие.",
                "The file changed. Fleet refreshed the list. Review the data and try again.",
            )),
            _ => None,
        };
        if let Some(error) = error {
            body = body.child(
                design::hint(error, t)
                    .text_color(t.orange.fg)
                    .debug_selector(|| "template-error".into()),
            );
        }
        if panel.ready() || panel.editor.is_some() {
            body = if let Some(editor) = &panel.editor {
                body.child(editor.fields(panel, ctrl, t, cx))
            } else {
                body.child(list::current(form, ctrl, t, cx))
                    .child(list::rows(panel, lang, t, cx))
            };
        }
    }
    let footer = if waiting {
        design::footer(t)
    } else if let Some(editor) = &panel.editor {
        editor.footer(panel, lang, t, cx)
    } else {
        let edited = panel.notice == Some(Notice::Edited);
        let hint = if edited {
            L10n::pick(
                lang,
                "Шаблон сохранён. Текущая задача не изменилась.",
                "Template saved. The current task is unchanged.",
            )
        } else {
            L10n::pick(
                lang,
                "Выбор заполнит форму. Задача не запустится.",
                "Selecting a template fills the form without running the task.",
            )
        };
        design::footer(t)
            .child(
                design::hint(hint, t)
                    .flex_1()
                    .when(edited, |el| el.text_color(t.green.fg)),
            )
            .child(
                design::button("template-back", Action::Secondary, t)
                    .debug_selector(|| "template-back".into())
                    .child(L10n::pick(lang, "К задаче", "Back to task"))
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.run_form.close_templates();
                        cx.notify();
                    })),
            )
    };
    modal_backdrop("templates-backdrop", controller, t)
        .child(
            modal_card("templates-card", 744., 640., t)
                .child(
                    design::header(t)
                        .child(design::title(title, t).flex_1())
                        .child(close_button("templates-close", controller, t)),
                )
                .child(body)
                .child(footer),
        )
        .into_any_element()
}
