mod reasons;
mod templates;

use super::controls::{close_button, modal_backdrop, modal_card, render_input_field, stale_banner};
use super::{
    Artwork, MainWindowView,
    design::{self, Action},
};
use crate::assets::icons;
use crate::controller::{ActiveModal, FleetController};
use crate::selection::ProjectAccess;
use crate::theme::FleetTheme;
use crate::views::{decimal, gib, reservation};
use fleet_core::monitor::{Requirements, valid_locks};
use fleet_core::settings::drafts::QueueDraft;
use fleet_core::{HostState, HostStatus, L10n, Language, RunTaskRequest};
use gpui_kit::component::input::InputState;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::rc::Rc;

pub struct RunTaskFormState {
    templates: templates::Panel,
    target_host: String,
    // Keep the accepted inputs in memory only. Edits leave the named target in place.
    forecast_choice: Option<Rc<RunTaskRequest>>,
    // Keep the form and its scroll position while viewing the read-only map.
    scroll: ScrollHandle,
    pub(super) forecast_map: Option<ForecastMapState>,
    pub groups: Vec<String>,
    pub label_input: Entity<InputState>,
    pub cwd_input: Entity<InputState>,
    pub cmd_input: Entity<InputState>,
    pub sync_dir_input: Entity<InputState>,
    pub locks_input: Entity<InputState>,
    pub bg_in_rex: bool,
    pub exclusive: bool,
    pub prefer_measured: bool,
    pub sync_before_run: bool,
    pub(super) project: ProjectAccess,
    reasons: Option<reasons::Panel>,
    pub capture_changes: bool,
    pub(super) queue_priority: Option<&'static str>,
    pub(super) restore: Option<QueueDraft>,
}

// Dropping the map on dismissal or a fresh task also drops the old focus target.
pub(super) struct ForecastMapState {
    pub scroll: ScrollHandle,
    pub previous_focus: Option<FocusHandle>,
}

pub(super) struct MapForecast<'a> {
    pub auto: &'a str,
    pub auto_ms: u64,
    pub recommended: &'a str,
    pub recommended_ms: u64,
    pub savings_ms: u64,
}

fn lock_names(text: &str) -> Vec<String> {
    if text.trim().is_empty() {
        return Vec::new();
    }
    // Keep empty entries and duplicates so the same validation runs as in the CLI.
    text.split(',').map(|s| s.trim().to_owned()).collect()
}

fn lock_error(requirements: &Requirements, lang: Language) -> Option<&'static str> {
    let names = &requirements.locks;
    if requirements.exclusive && !names.is_empty() {
        return Some(L10n::pick(
            lang,
            "Выберите всю машину или отдельные ресурсы.",
            "Choose either the entire worker or individual resources.",
        ));
    }
    if !valid_locks(names) {
        if names.len() > 16 {
            return Some(L10n::pick(
                lang,
                "Укажите не более 16 ресурсов.",
                "Enter up to 16 resources.",
            ));
        }
        if names
            .iter()
            .enumerate()
            .any(|(i, name)| names[..i].contains(name))
        {
            return Some(L10n::pick(
                lang,
                "Уберите повторяющиеся имена ресурсов.",
                "Remove duplicate resource names.",
            ));
        }
        return Some(L10n::pick(
            lang,
            "В имени ресурса от 1 до 64 знаков. Начните с a–z или 0–9. Далее допустимы также точка, дефис и подчёркивание.",
            "Use 1–64 characters per resource. Start with a–z or 0–9. You can also use dots, hyphens and underscores after that.",
        ));
    }
    None
}

impl RunTaskFormState {
    pub fn new(window: &mut Window, cx: &mut Context<MainWindowView>) -> Self {
        let label_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("vitest-import-time")
                .default_value("task")
        });
        let cwd_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("~/fleet-work/project"));
        let cmd_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("yarn test --run --maxWorkers=6"));
        let sync_dir_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("/path/to/my-repo"));
        let locks_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("test-db, port-5432"));
        Self {
            templates: templates::Panel::new(window, cx),
            target_host: "auto".to_string(),
            forecast_choice: None,
            scroll: ScrollHandle::new(),
            forecast_map: None,
            groups: Vec::new(),
            label_input,
            cwd_input,
            cmd_input,
            sync_dir_input,
            locks_input,
            bg_in_rex: true,
            exclusive: false,
            prefer_measured: false,
            sync_before_run: false,
            project: ProjectAccess::NoCopy,
            reasons: None,
            capture_changes: false,
            queue_priority: None,
            restore: None,
        }
    }

    pub(super) fn set_target(&mut self, host: String, forecast: Option<Rc<RunTaskRequest>>) {
        self.forecast_map = None;
        self.forecast_choice = forecast.filter(|_| host != "auto");
        self.target_host = host;
    }

    pub(super) fn clear_forecast_choice(&mut self) {
        self.forecast_choice = None;
    }

    pub(super) fn review(&mut self, draft: QueueDraft, window: &mut Window, cx: &mut App) {
        self.close_templates();
        self.clear_reasons();
        self.set_target(draft.host.clone(), None);
        self.groups = draft.groups.clone();
        self.exclusive = draft.exclusive;
        self.bg_in_rex = draft.bg;
        self.capture_changes = draft.capture_changes;
        self.prefer_measured = draft.prefer_measured;
        self.sync_before_run = draft.sync_local_dir.is_some();
        self.queue_priority = Some(match draft.priority.as_str() {
            "high" => "high",
            "low" => "low",
            _ => "normal",
        });
        for (input, value) in [
            (&self.label_input, draft.label.clone()),
            (&self.cmd_input, String::new()),
            (
                &self.sync_dir_input,
                draft.sync_local_dir.clone().unwrap_or_default(),
            ),
            (&self.cwd_input, draft.cwd.clone()),
            (&self.locks_input, draft.locks.join(", ")),
        ] {
            input.update(cx, |state, cx| state.set_value(value, window, cx));
        }
        if draft.forecast_choice {
            // A saved queue draft omits the command. Restore the original admission
            // checks while the user re-enters it, without persisting command text.
            self.forecast_choice = Some(Rc::new(self.build_request(cx)));
        }
        self.restore = Some(draft);
    }

    pub fn can_submit(&self, ctrl: &FleetController, cx: &App) -> bool {
        self.forecast_map.is_none() && self.ready(ctrl, cx)
    }

    fn ready(&self, ctrl: &FleetController, cx: &App) -> bool {
        ctrl.active_modal == ActiveModal::RunTask
            && !self.templates.open
            && self
                .block_reason(ctrl, cx, &self.requirements(cx))
                .is_none()
    }

    pub(super) fn requirements(&self, cx: &App) -> Requirements {
        Requirements {
            fast_single: true,
            groups: self.groups.clone(),
            exclusive: self.exclusive,
            locks: lock_names(&self.locks_input.read(cx).value()),
            ..Default::default()
        }
    }

    // Enter may precede the next render. Admission and submission must use
    // the same inputs, even while the old selection is still on screen.
    fn current_forecast_choice(&self, cx: &App, locks: &[String]) -> bool {
        self.forecast_choice.as_ref().is_some_and(|saved| {
            (saved.cmd.is_empty() || saved.cmd == self.cmd_input.read(cx).value().as_ref())
                && saved.cwd == self.cwd_input.read(cx).value().as_ref()
                && saved.groups == self.groups
                && saved.exclusive == self.exclusive
                && saved.locks == locks
                && saved.sync_local_dir.is_some() == self.sync_before_run
                && saved
                    .sync_local_dir
                    .as_deref()
                    .is_none_or(|dir| dir == self.sync_dir_input.read(cx).value().as_ref())
                && saved.capture_changes == (self.sync_before_run && self.capture_changes)
        })
    }

    fn sync_destination_conflict(&self, cx: &App, forecast_choice: bool) -> bool {
        (forecast_choice || (self.target_host == "auto" && self.prefer_measured))
            && self.sync_before_run
            && !self.cwd_input.read(cx).value().trim().is_empty()
    }

    fn block_reason(
        &self,
        ctrl: &FleetController,
        cx: &App,
        requirements: &Requirements,
    ) -> Option<&'static str> {
        let lang = ctrl.language;
        if ctrl.last_error.is_some() {
            return Some(L10n::pick(
                lang,
                "Обновите данные о машинах.",
                "Refresh worker status.",
            ));
        }
        if ctrl.busy_action || ctrl.queue_state.confirming_quit {
            return Some(L10n::pick(
                lang,
                "Дождитесь завершения операции.",
                "Wait for the current operation to finish.",
            ));
        }
        if let Some(draft) = &self.restore {
            if draft.remaining() == 0 {
                return Some(L10n::pick(
                    lang,
                    "Срок ожидания истёк.",
                    "The queue deadline has passed.",
                ));
            }
            if self.queue_priority.is_none() || !ctrl.queue_state.drafts.contains(draft) {
                return Some(L10n::pick(
                    lang,
                    "Черновик недоступен. Проверьте очередь.",
                    "Draft unavailable. Check the queue.",
                ));
            }
        }
        if let Some(reason) = lock_error(requirements, lang) {
            return Some(reason);
        }
        if self.sync_before_run && self.sync_dir_input.read(cx).value().trim().is_empty() {
            return Some(L10n::pick(
                lang,
                "Укажите папку проекта на этом Mac.",
                "Enter the project folder on this Mac.",
            ));
        }
        if let Some(reason) = self.project.error(lang) {
            return Some(reason);
        }
        let forecast_choice = self.current_forecast_choice(cx, &requirements.locks);
        if self.sync_destination_conflict(cx, forecast_choice) {
            return Some(if forecast_choice {
                L10n::pick(
                    lang,
                    "При выборе по прогнозу оставьте поле «Папка на машине» пустым.",
                    "Leave Folder on worker empty to copy a project to the recommended worker.",
                )
            } else {
                L10n::pick(
                    lang,
                    "Чтобы учесть время прошлых запусков, оставьте поле «Папка на машине» пустым.",
                    "Leave Folder on worker empty to use past run times when copying a project.",
                )
            });
        }
        let queued = self.queue_priority.is_some();
        if queued && self.sync_before_run && !self.cwd_input.read(cx).value().trim().is_empty() {
            return Some(L10n::pick(
                lang,
                "Для очереди оставьте поле «Папка на машине» пустым.",
                "Leave Folder on worker empty to queue a project sync.",
            ));
        }
        if self.target_host != "auto" {
            let Some(host) = ctrl.hosts.iter().find(|h| h.name == self.target_host) else {
                return Some(L10n::pick(
                    lang,
                    "Машина недоступна. Выберите «Авто».",
                    "Worker unavailable. Choose Auto.",
                ));
            };
            if let Some(reason) = worker_block(host, lang, requirements, &self.project, queued) {
                return Some(reason);
            }
            if !queued && forecast_choice && !free_for_forecast(host) {
                return Some(L10n::pick(
                    lang,
                    "Машина занята. Дождитесь её освобождения или выберите «Авто».",
                    "Worker busy. Wait for it to be free or choose Auto.",
                ));
            }
            if !queued && self.exclusive && host.occupied_slots() > 0 {
                return Some(L10n::pick(
                    lang,
                    "На машине есть задачи. Выберите «Авто» или отключите «Зарезервировать машину».",
                    "The worker has jobs. Choose Auto or turn off Reserve entire worker.",
                ));
            }
        } else if !ctrl.hosts.is_empty() && ctrl.hosts.iter().all(|h| self.project.denied(h)) {
            return Some(L10n::pick(
                lang,
                "Ни одна машина не разрешает копировать этот проект.",
                "No worker allows copying this project.",
            ));
        } else if queued
            && !ctrl
                .hosts
                .iter()
                .any(|h| worker_block(h, lang, requirements, &self.project, true).is_none())
        {
            return Some(L10n::pick(
                lang,
                "Нет подходящей машины в сети.",
                "No eligible worker online.",
            ));
        } else if !queued
            && !requirements.groups.is_empty()
            && self.project.pick(requirements, &ctrl.hosts).is_none()
        {
            return Some(L10n::pick(
                lang,
                "В выбранных группах нет подходящей машины.",
                "No eligible worker in the selected groups.",
            ));
        } else if !queued
            && !requirements.locks.is_empty()
            && self.project.pick(requirements, &ctrl.hosts).is_none()
        {
            return Some(L10n::pick(
                lang,
                "Сейчас ни одна машина не может предоставить все эти ресурсы.",
                "No worker can reserve all these resources right now.",
            ));
        }
        if self.cmd_input.read(cx).value().trim().is_empty() {
            return Some(L10n::pick(lang, "Введите команду.", "Enter a command."));
        }
        if self.capture_changes && !self.cwd_input.read(cx).value().trim().is_empty() {
            return Some(L10n::pick(
                lang,
                "Чтобы сохранить изменения, оставьте поле «Папка на машине» пустым.",
                "Leave Folder on worker empty to capture changes.",
            ));
        }
        None
    }

    pub fn build_request(&self, cx: &App) -> RunTaskRequest {
        let sync_dir = if self.sync_before_run {
            let v = self.sync_dir_input.read(cx).value().to_string();
            if v.trim().is_empty() { None } else { Some(v) }
        } else {
            None
        };
        let locks = lock_names(&self.locks_input.read(cx).value());
        RunTaskRequest {
            host: self.target_host.clone(),
            forecast_choice: self.current_forecast_choice(cx, &locks),
            groups: self.groups.clone(),
            label: self.label_input.read(cx).value().to_string(),
            cwd: self.cwd_input.read(cx).value().to_string(),
            cmd: self.cmd_input.read(cx).value().to_string(),
            bg: self.bg_in_rex,
            exclusive: self.exclusive,
            locks,
            sync_local_dir: sync_dir,
            capture_changes: self.sync_before_run && self.capture_changes,
            queue_priority: self.queue_priority.map(str::to_owned),
            prefer_measured: self.target_host == "auto"
                && self.sync_before_run
                && self.prefer_measured,
        }
    }
}

pub fn render_run_task_sheet(
    controller: &Entity<FleetController>,
    form: &RunTaskFormState,
    theme: &FleetTheme,
    cx: &mut Context<MainWindowView>,
) -> AnyElement {
    let ctrl = controller.read(cx);
    let lang = ctrl.language;

    if form.templates.open {
        return templates::sheet(controller, form, theme, cx);
    }

    let busy = ctrl.busy_action;
    let stale = ctrl.last_error.is_some();
    let demo = ctrl.client.is_demo();
    let request = form.build_request(cx);
    let preview = ctrl
        .client
        .preview_with_wait(&request, form.restore.as_ref().map(QueueDraft::remaining));
    let ctrl_cancel = controller.clone();
    let requirements = form.requirements(cx);
    let blocked = form.block_reason(ctrl, cx, &requirements);
    let enabled = ctrl.active_modal == ActiveModal::RunTask && blocked.is_none();
    let hint = blocked.unwrap_or_else(|| {
        if demo {
            L10n::pick(
                lang,
                "Демо. Fleet не запустит команду на машине.",
                "Demo. Fleet will not run the command on a worker.",
            )
        } else if form.restore.is_some() {
            L10n::pick(
                lang,
                "Проверьте параметры и подтвердите заявку.",
                "Review the options and confirm the request.",
            )
        } else if form.queue_priority.is_some() {
            L10n::pick(
                lang,
                "Fleet подождёт до 10 минут. Отменить можно в очереди.",
                "Wait up to 10 minutes. Cancel from the queue.",
            )
        } else if form.target_host == "auto" {
            L10n::pick(
                lang,
                "Fleet выберет машину при запуске.",
                "Fleet will choose a worker at launch.",
            )
        } else {
            L10n::pick(
                lang,
                "Fleet выполнит команду на выбранной машине.",
                "Fleet will run the command on the selected worker.",
            )
        }
    });
    modal_backdrop("run-modal-backdrop", controller, theme)
        .child(
            modal_card("run-modal-card", 694., 712., theme)
                .child(
                    design::header(theme)
                        .child(
                            design::title(if form.restore.is_some() {
                                L10n::pick(lang, "Черновик заявки", "Queue draft")
                            } else {
                                L10n::pick(lang, "Новая задача", "New task")
                            }, theme)
                                .flex_1(),
                        )
                        .when(form.restore.is_none(), |el| el.child(
                            design::choice("open-templates", false, theme)
                                .debug_selector(|| "open-templates".into())
                                .child(L10n::pick(lang, "Шаблоны", "Templates"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_templates(window, cx)
                                })),
                        ))
                        .child(
                            close_button("run-close-btn", controller, theme)
                                .border_color(theme.surface),
                        ),
                )
                .when(stale, |el| el.child(stale_banner(lang, theme)))
                .when_some(form.restore.as_ref(), |el, draft| {
                    let time = draft_time(draft);
                    let text = match lang {
                        Language::Ru => format!("Введите команду. Заявка получит новое место в очереди. Срок прежний — до {time}."),
                        Language::En => format!("Enter a command. You’ll get a new place in the queue. The deadline stays at {time}."),
                    };
                    el.child(design::hint(text, theme).bg(theme.blue.bg).text_color(theme.blue.fg)
                        .px(px(design::GUTTER)).py(px(8.)).flex_shrink_0())
                })
                .child(
                    div()
                        .id("run-modal-body")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .track_scroll(&form.scroll)
                        .px(px(design::GUTTER))
                        .py(px(16.))
                        .flex()
                        .flex_col()
                        .gap(px(14.))
                        .children(super::groups::selector(form, ctrl, theme, cx))
                        .when(!demo || form.queue_priority.is_some(), |el| {
                            el.child(priority_selector(form, lang, theme, cx))
                        })
                        .child(host_selector(form, &requirements, ctrl, theme, cx))
                        .when(
                            form.target_host == "auto"
                                && form.sync_before_run
                                && (!demo || form.prefer_measured),
                            |el| el.child(measured_option(form, lang, theme, cx)),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_shrink_0()
                                .gap(px(16.))
                                .child(div().w(px(258.)).flex().child(render_input_field(
                                    L10n::pick(lang, "Название задачи", "Task name"),
                                    &form.label_input,
                                    theme,
                                )))
                                .child(render_input_field(
                                    L10n::pick(lang, "Папка на машине", "Folder on worker"),
                                    &form.cwd_input,
                                    theme,
                                )),
                        )
                        .child(div().flex().flex_shrink_0().child(render_input_field(
                            L10n::pick(lang, "Команда", "Command"),
                            &form.cmd_input,
                            theme,
                        )))
                        .child(run_options(form, ctrl, theme, cx))
                        .when(form.sync_before_run && !demo, |el| {
                            el.child(
                                div()
                                    .id("toggle-capture-changes")
                                    .flex()
                                    .items_center()
                                    .flex_shrink_0()
                                    .gap(px(8.))
                                    .cursor_pointer()
                                    .child(design::switch(form.capture_changes, theme))
                                    .child(design::label(
                                        L10n::pick(
                                            lang,
                                            "Сохранить изменения исходников",
                                            "Capture source changes",
                                        ),
                                        theme,
                                    ))
                                    .child(design::hint(
                                        L10n::pick(
                                            lang,
                                            "Fleet создаст отдельную копию. Нужен агент.",
                                            "Uses a separate copy. Requires the agent.",
                                        ),
                                        theme,
                                    ))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.run_form.capture_changes =
                                            !this.run_form.capture_changes;
                                        cx.notify();
                                    })),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .flex_shrink_0()
                                .gap(px(16.))
                                .when(form.sync_before_run, |el| {
                                    el.child(div().w(px(258.)).flex().child(render_input_field(
                                        L10n::pick(
                                            lang,
                                            "Папка проекта на этом Mac",
                                            "Project folder on this Mac",
                                        ),
                                        &form.sync_dir_input,
                                        theme,
                                    )))
                                })
                                .child(render_input_field(
                                    L10n::pick(
                                        lang,
                                        "Ресурсы на одной машине · имена через запятую",
                                        "Resources on one worker · comma-separated names",
                                    ),
                                    &form.locks_input,
                                    theme,
                                )),
                        )
                        .when(!form.sync_destination_conflict(cx, request.forecast_choice), |el| {
                            el.child(command_preview(preview, lang, theme, controller))
                        }),
                )
                .child(
                    design::footer(theme)
                        .child(
                            div()
                                .flex()
                                .flex_1()
                                .min_w_0()
                                .items_center()
                                .gap(px(8.))
                                .child(div().size(px(7.)).flex_shrink_0().rounded_full().bg(
                                    if enabled {
                                        theme.green.bar
                                    } else {
                                        theme.amber.bar
                                    },
                                ))
                                .child(design::hint(hint, theme).flex_1()),
                        )
                        .child(
                            design::button("run-cancel-btn", Action::Secondary, theme)
                                .child(L10n::pick(lang, "Отмена", "Cancel"))
                                .on_click(move |_, _, cx| {
                                    ctrl_cancel.update(cx, |c, cx| c.close_modal(cx))
                                }),
                        )
                        .child(
                            design::button(
                                "run-submit-btn",
                                if enabled {
                                    Action::Primary
                                } else {
                                    Action::Disabled
                                },
                                theme,
                            )
                            .when(enabled, |el| {
                                el.on_click(
                                    cx.listener(|this, _, w, cx| this.submit_run_form(w, cx)),
                                )
                            })
                            .child(if busy {
                                L10n::pick(lang, "Подождите…", "Please wait…")
                            } else if demo {
                                L10n::pick(lang, "Запустить в демо", "Simulate run")
                            } else if form.queue_priority.is_some() {
                                L10n::pick(lang, "В очередь", "Queue task")
                            } else {
                                L10n::pick(lang, "▶  Запустить", "▶  Run")
                            }),
                        ),
                ),
        )
        .into_any_element()
}

pub(super) fn draft_time(draft: &QueueDraft) -> String {
    use chrono::TimeZone;
    chrono::Local
        .timestamp_opt(draft.expires_at as i64, 0)
        .single()
        .map_or_else(|| "—".into(), |time| time.format("%H:%M:%S").to_string())
}

fn command_preview(
    preview: String,
    lang: Language,
    theme: &FleetTheme,
    controller: &Entity<FleetController>,
) -> Div {
    let ctrl = controller.clone();
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .rounded(px(9.))
        .bg(rgb(design::CONSOLE))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .px(px(15.))
                .pt(px(11.))
                .text_size(px(12.))
                .text_color(rgb(0xC5CFDA))
                .child(L10n::pick(lang, "Команда Fleet", "Fleet command"))
                .child(
                    div()
                        .id("copy-run-preview")
                        .cursor_pointer()
                        .hover(|s| s.text_color(rgb(0xFFFFFF)))
                        .child(L10n::pick(lang, "Копировать", "Copy"))
                        .on_click({
                            let text = preview.clone();
                            move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                                ctrl.update(cx, |c, cx| {
                                    c.set_toast(
                                        L10n::pick(
                                            lang,
                                            "Предпросмотр скопирован.",
                                            "Preview copied.",
                                        ),
                                        false,
                                        cx,
                                    )
                                });
                            }
                        }),
                ),
        )
        .child(design::console(preview, theme))
}

fn priority_selector(
    form: &RunTaskFormState,
    lang: Language,
    theme: &FleetTheme,
    cx: &Context<MainWindowView>,
) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .flex_wrap()
        .items_center()
        .gap(px(8.))
        .child(design::label(L10n::pick(lang, "Приоритет", "Priority"), theme).w(px(144.)))
        .children(
            [
                (None, L10n::pick(lang, "Без очереди", "Skip queue")),
                (Some("low"), L10n::pick(lang, "Низкий", "Low")),
                (Some("normal"), L10n::pick(lang, "Обычный", "Normal")),
                (Some("high"), L10n::pick(lang, "Высокий", "High")),
            ]
            .into_iter()
            .enumerate()
            .filter(|(_, (priority, _))| priority.is_some() || form.restore.is_none())
            .map(|(i, (priority, text))| {
                design::choice(("run-priority", i), form.queue_priority == priority, theme)
                    .debug_selector(move || format!("run-priority-{i}"))
                    .child(text)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.run_form.queue_priority = priority;
                        cx.notify();
                    }))
            }),
        )
}

fn free_for_forecast(host: &HostStatus) -> bool {
    host.occupied_slots() == 0 && matches!(host.state, HostState::Idle | HostState::Light)
}

fn unavailable(
    host: &HostStatus,
    lang: Language,
    requirements: &Requirements,
    project: &ProjectAccess,
) -> Option<&'static str> {
    worker_block(host, lang, requirements, project, false)
}

fn worker_block(
    host: &HostStatus,
    lang: Language,
    requirements: &Requirements,
    project: &ProjectAccess,
    queued: bool,
) -> Option<&'static str> {
    if project.denied(host) {
        Some(L10n::pick(
            lang,
            "Эта машина не разрешает копировать проект. Выберите «Авто».",
            "This worker does not allow copying this project. Choose Auto.",
        ))
    } else if let Some(reason) = L10n::admission_hint(lang, host) {
        Some(reason)
    } else if !requirements.allows_group(&host.capabilities) {
        Some(L10n::pick(
            lang,
            "Эта машина не входит в выбранные группы.",
            "This worker is outside the selected groups.",
        ))
    } else if !host.reachable || host.state == HostState::Offline {
        Some(L10n::pick(
            lang,
            "Нет связи с машиной. Выберите «Авто».",
            "Worker offline. Choose Auto.",
        ))
    } else if queued {
        None
    } else if reservation::exclusive(host) {
        Some(L10n::pick(
            lang,
            "Машина зарезервирована. Выберите «Авто».",
            "Worker reserved. Choose Auto.",
        ))
    } else if requirements.conflicting_lock(host).is_some() {
        Some(L10n::pick(
            lang,
            "Ресурс занят. Выберите «Авто» или дождитесь его освобождения.",
            "Resource in use. Choose Auto or wait for the resource to become available.",
        ))
    } else if host.occupied_slots() >= host.effective_max_jobs() as usize {
        Some(L10n::pick(
            lang,
            "Нет свободных слотов. Выберите «Авто».",
            "No free slots. Choose Auto.",
        ))
    } else {
        None
    }
}

pub(super) fn preview_available(
    ctrl: &FleetController,
    req: &Requirements,
    project: &ProjectAccess,
) -> bool {
    ctrl.last_error.is_none()
        && lock_error(req, ctrl.language).is_none()
        && project.error(ctrl.language).is_none()
}

pub(super) fn selection_hint(
    el: Stateful<Div>,
    host: &HostStatus,
    lang: Language,
    req: Option<&Requirements>,
    project: &ProjectAccess,
    winner: Option<&HostStatus>,
) -> Stateful<Div> {
    let Some(req) = req.filter(|_| !reservation::exclusive(host)) else {
        return reservation::with_hint(el, host, lang);
    };
    let caption = L10n::pick(
        lang,
        "Авто · прогноз для новой задачи",
        "Auto · new task estimate",
    );
    let reason = crate::selection::candidate(lang, req, project, host, winner);
    el.tooltip(move |window, cx| {
        Tooltip::new(format!("{caption}\n{reason}"))
            .max_w(px(360.))
            .build(window, cx)
    })
}

fn host_selector(
    form: &RunTaskFormState,
    requirements: &Requirements,
    ctrl: &FleetController,
    theme: &FleetTheme,
    cx: &Context<MainWindowView>,
) -> Div {
    let lang = ctrl.language;
    let hosts = &ctrl.hosts;
    let auto = form.target_host == "auto";
    let forecast_choice = form.current_forecast_choice(cx, &requirements.locks);
    let project = &form.project;
    let available = auto && preview_available(ctrl, requirements, project);
    let winner = if available {
        project.pick(requirements, hosts)
    } else {
        None
    };
    let auto_hint = if let Some(hint) = form.reasons.as_ref().and_then(|panel| panel.hint(ctrl)) {
        hint
    } else if !available {
        L10n::pick(lang, "Прогноз недоступен", "Estimate unavailable").to_string()
    } else if let Some(h) = winner {
        format!(
            "{} → {} · {} {} · {} {} RAM",
            if ctrl.auto_refresh {
                L10n::pick(lang, "Прогноз", "Estimate")
            } else {
                L10n::pick(lang, "Последний опрос", "Last poll")
            },
            h.title(),
            L10n::pick(lang, "занято", "slots used"),
            h.slots_label(),
            decimal(lang, h.ram_avail_gb),
            gib(lang)
        )
    } else {
        L10n::pick(
            lang,
            "По последним данным нет подходящих машин",
            "No match in the latest status",
        )
        .to_string()
    };
    let pinned_busy = !auto
        && hosts.iter().any(|h| {
            h.name == form.target_host
                && (unavailable(h, lang, requirements, project).is_some()
                    || (forecast_choice && !free_for_forecast(h))
                    || (requirements.exclusive && h.occupied_slots() > 0))
        });
    let expanded = available && !hosts.is_empty() && (form.reasons.is_some() || winner.is_none());
    let art = cx.global::<Artwork>();
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .flex_shrink_0()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(14.))
                .child(
                    design::label(L10n::pick(lang, "Где запустить", "Run on"), theme)
                        .flex_shrink_0(),
                )
                .when(auto, |el| {
                    el.child(design::hint(auto_hint, theme).min_w_0().truncate())
                })
                .when(forecast_choice, |el| {
                    el.child(
                        design::hint(
                            L10n::pick(lang, "Выбор по прогнозу", "Forecast choice"),
                            theme,
                        )
                        .debug_selector(|| "forecast-selected".into()),
                    )
                })
                .when(pinned_busy, |el| {
                    let name = form.target_host.clone();
                    el.child(
                        design::hint(
                            L10n::pick(lang, "Открыть машину ↗", "Inspect worker ↗"),
                            theme,
                        )
                        .id("run-inspect-pinned")
                        .text_color(theme.blue.fg)
                        .cursor_pointer()
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.inspect_candidate(&name, window, cx);
                            },
                        )),
                    )
                })
                .when(available && !hosts.is_empty() && !ctrl.busy_action, |el| {
                    let label = if form.reasons.is_some() {
                        L10n::pick(lang, "Скрыть причины", "Hide reasons")
                    } else if winner.is_none() {
                        L10n::pick(lang, "Проверить выбор", "Check selection")
                    } else {
                        L10n::pick(lang, "Почему эта машина?", "Why this worker?")
                    };
                    el.child(
                        design::hint(label, theme)
                            .id("toggle-worker-reasons")
                            .debug_selector(|| "toggle-worker-reasons".into())
                            .flex_shrink_0()
                            .text_color(theme.blue.fg)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if this.run_form.reasons.take().is_none() {
                                    this.check_worker_choice(cx);
                                } else {
                                    cx.notify();
                                }
                            })),
                    )
                }),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(10.))
                .child(
                    design::choice("run-host-auto", auto, theme)
                        .debug_selector(|| "run-host-auto".into())
                        .h(px(60.))
                        .flex_1()
                        .min_w(px(144.))
                        .border_color(if auto {
                            theme.amber.fg
                        } else {
                            design::control_edge(theme)
                        })
                        .child(
                            svg()
                                .path(icons::AUTO_SPARK)
                                .size(px(18.))
                                .text_color(theme.amber.fg),
                        )
                        .child(L10n::pick(lang, "Авто", "Auto"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.run_form.set_target("auto".into(), None);
                            cx.notify();
                        })),
                )
                .children(hosts.iter().enumerate().map(|(i, h)| {
                    let selected = form.target_host == h.name;
                    let name = h.name.clone();
                    let enabled = worker_block(
                        h,
                        lang,
                        requirements,
                        project,
                        form.queue_priority.is_some(),
                    )
                    .is_none();
                    let max = h.effective_max_jobs() as usize;
                    let free = max.saturating_sub(h.occupied_slots());
                    let (status, color) = if project.denied(h) {
                        (
                            L10n::pick(lang, "Нет доступа к проекту", "Project access denied")
                                .into(),
                            theme.text_secondary,
                        )
                    } else if let Some(reason) = L10n::admission_hint(lang, h) {
                        (reason.into(), theme.text_secondary)
                    } else if !requirements.allows_group(&h.capabilities) {
                        (
                            L10n::pick(lang, "Другая группа", "Outside group").into(),
                            theme.text_secondary,
                        )
                    } else if !h.reachable || h.state == HostState::Offline {
                        (
                            L10n::pick(lang, "Нет связи", "Offline").into(),
                            theme.text_secondary,
                        )
                    } else if reservation::exclusive(h) {
                        (reservation::label(lang).into(), theme.amber.fg)
                    } else if requirements.conflicting_lock(h).is_some() {
                        (
                            L10n::pick(lang, "Ресурс занят", "Resource in use").into(),
                            theme.amber.fg,
                        )
                    } else {
                        let text = match lang {
                            Language::Ru => format!("Свободно {free} из {max}"),
                            Language::En => format!("{free} of {max} free"),
                        };
                        (
                            text,
                            if free == 0 {
                                theme.amber.fg
                            } else if free == max {
                                theme.green.fg
                            } else {
                                theme.text_secondary
                            },
                        )
                    };
                    div()
                        .id(("run-host-chip", i))
                        .debug_selector(move || format!("run-host-chip-{i}"))
                        .map(|el| {
                            selection_hint(
                                el,
                                h,
                                lang,
                                (available && form.reasons.is_none()).then_some(requirements),
                                project,
                                winner,
                            )
                        })
                        .h(px(60.))
                        .flex_1()
                        .min_w(px(148.))
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .px(px(6.))
                        .rounded(px(design::RADIUS))
                        .border_1()
                        .border_color(if selected {
                            theme.amber.fg
                        } else {
                            design::control_edge(theme)
                        })
                        .bg(if !enabled {
                            theme.sidebar_bg
                        } else if selected {
                            theme.amber.bg
                        } else {
                            theme.surface
                        })
                        .child(art.machine(ctrl, h, selected, 28.))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .gap(px(3.))
                                .child(design::label(h.title().to_owned(), theme).truncate())
                                .child(
                                    design::hint(status, theme)
                                        .text_size(px(11.))
                                        .truncate()
                                        .text_color(color),
                                ),
                        )
                        .when(enabled, |el| {
                            el.cursor_pointer()
                                .hover(|s| s.bg(theme.surface_hover))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.run_form.set_target(name.clone(), None);
                                    this.run_form.prefer_measured = false;
                                    cx.notify();
                                }))
                        })
                })),
        )
        .when(expanded, |el| {
            if let Some(panel) = &form.reasons
                && let Some(view) = panel.render(form, ctrl, theme, cx)
            {
                return el.child(view);
            }
            el.child(estimate_details(
                ctrl,
                requirements,
                project,
                winner,
                theme,
                cx,
            ))
        })
}

fn estimate_details(
    ctrl: &FleetController,
    requirements: &Requirements,
    project: &ProjectAccess,
    winner: Option<&HostStatus>,
    theme: &FleetTheme,
    cx: &Context<MainWindowView>,
) -> Div {
    let lang = ctrl.language;
    let note = if winner.is_some() {
        L10n::pick(
            lang,
            "Прогноз по последнему опросу. Для проверки введите команду. Если копируете проект, оставьте поле «Папка на машине» пустым.",
            "Estimate from the last poll. Enter a command to check the choice. When copying a project, leave Folder on worker empty.",
        )
    } else if ctrl.auto_refresh {
        L10n::pick(
            lang,
            "Fleet обновляет прогноз. Чтобы проверить занятые ресурсы, откройте машину.",
            "Fleet updates this estimate. Open a worker to inspect its resources.",
        )
    } else {
        L10n::pick(lang, "Автообновление отключено.", "Auto-refresh is off.")
    };
    design::panel(theme)
        .gap(px(6.))
        .child(design::hint(note, theme))
        .children(ctrl.hosts.iter().map(|h| {
            let name = h.name.clone();
            let reason = crate::selection::candidate(lang, requirements, project, h, winner);
            div()
                .id(format!("run-inspect-{name}"))
                .flex()
                .gap(px(10.))
                .py(px(3.))
                .cursor_pointer()
                .hover(|s| s.bg(theme.surface_hover))
                .child(
                    design::hint(format!("{} ↗", h.title()), theme)
                        .w(px(120.))
                        .flex_shrink_0()
                        .truncate()
                        .text_color(theme.blue.fg),
                )
                .child(design::hint(reason, theme).flex_1().min_w_0())
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.inspect_candidate(&name, window, cx);
                }))
        }))
}

fn measured_option(
    form: &RunTaskFormState,
    lang: Language,
    theme: &FleetTheme,
    cx: &Context<MainWindowView>,
) -> Stateful<Div> {
    let detail = if !form.prefer_measured {
        L10n::pick(
            lang,
            "Если включить эту настройку, Fleet создаст отдельную копию проекта для сравнения запусков.",
            "Turn this on to use an isolated copy of the project and compare run times.",
        )
    } else {
        L10n::pick(
            lang,
            "Fleet сменит машину, если три запуска на каждой машине покажут явный выигрыш по времени.",
            "Fleet switches workers only if three recent runs on each show a clear time saving.",
        )
    };
    div()
        .id("toggle-prefer-measured")
        .debug_selector(|| "toggle-prefer-measured".into())
        .flex()
        .flex_shrink_0()
        .gap(px(10.))
        .items_center()
        .cursor_pointer()
        .child(design::switch(form.prefer_measured, theme))
        .child(
            design::label(
                L10n::pick(
                    lang,
                    "Учитывать время прошлых запусков",
                    "Use past run times",
                ),
                theme,
            )
            .flex_shrink_0(),
        )
        .child(design::hint(detail, theme).min_w_0().flex_1())
        .on_click(cx.listener(|this, _, _, cx| {
            if this.run_form.target_host == "auto" {
                this.run_form.prefer_measured = !this.run_form.prefer_measured;
                cx.notify();
            }
        }))
}

fn run_options(
    form: &RunTaskFormState,
    ctrl: &FleetController,
    theme: &FleetTheme,
    cx: &Context<MainWindowView>,
) -> Div {
    let lang = ctrl.language;
    type Toggle = fn(&mut RunTaskFormState);
    let options: [(_, _, _, _, Toggle); 3] = [
        (
            "toggle-bg-rex",
            L10n::pick(lang, "В фоне через Rex", "Use Rex in background"),
            if form.bg_in_rex {
                L10n::pick(
                    lang,
                    "Fleet откроет вкладку, если Rex доступен.",
                    "Fleet opens a tab if Rex is available.",
                )
            } else {
                L10n::pick(
                    lang,
                    "Задача выполнится в фоне без Rex.",
                    "Run in the background without Rex.",
                )
            },
            form.bg_in_rex,
            |f| f.bg_in_rex = !f.bg_in_rex,
        ),
        (
            "toggle-exclusive",
            L10n::pick(lang, "Зарезервировать машину", "Reserve entire worker"),
            L10n::pick(
                lang,
                "До завершения задачи Fleet не запустит здесь другие задачи.",
                "Blocks other jobs on this worker until this one finishes.",
            ),
            form.exclusive,
            |f| f.exclusive = !f.exclusive,
        ),
        (
            "toggle-sync",
            L10n::pick(lang, "Скопировать проект", "Copy project"),
            if ctrl.client.is_demo() {
                L10n::pick(
                    lang,
                    "В деморежиме файлы останутся на этом Mac.",
                    "In demo mode files stay on this Mac.",
                )
            } else {
                L10n::pick(
                    lang,
                    "Fleet скопирует файлы на машину перед запуском.",
                    "Fleet copies files to the worker before launch.",
                )
            },
            form.sync_before_run,
            |f| {
                f.sync_before_run = !f.sync_before_run;
                if !f.sync_before_run {
                    f.prefer_measured = false;
                    f.capture_changes = false;
                }
            },
        ),
    ];
    div().flex().flex_shrink_0().gap(px(14.)).children(
        options
            .into_iter()
            .filter(|(id, ..)| ctrl.rex || *id != "toggle-bg-rex")
            .map(|(id, title, detail, checked, toggle)| {
                div()
                    .id(id)
                    .debug_selector(move || id.into())
                    .flex_1()
                    .when(
                        ctrl.rex && id == "toggle-exclusive" && lang == Language::Ru,
                        |el| el.flex_grow(1.2),
                    )
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .cursor_pointer()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(design::switch(checked, theme))
                            .child(design::label(title, theme)),
                    )
                    .child(
                        design::hint(detail, theme)
                            .text_size(px(11.))
                            .line_height(px(14.)),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        toggle(&mut this.run_form);
                        if id == "toggle-sync" {
                            this.check_project(true, cx);
                        }
                        cx.notify();
                    }))
            }),
    )
}

#[cfg(test)]
mod tests {
    use super::{
        HostState, HostStatus, Language, ProjectAccess, Requirements, lock_error, lock_names,
        unavailable,
    };
    use fleet_core::FleetJob;

    fn requirements(text: &str) -> Requirements {
        Requirements {
            locks: lock_names(text),
            ..Default::default()
        }
    }

    #[test]
    fn sync_preview_resolves_the_source_before_choosing_a_group() {
        use std::{fs, os::unix::fs::symlink};

        let root = std::env::temp_dir().join(format!("fleet-preview-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let folder = root.join("private-folder");
        fs::create_dir(&folder).unwrap();
        let link = root.join("alias");
        symlink(&folder, &link).unwrap();
        let catalog = root.join("hosts.json");
        let rows = serde_json::json!([
            {"name":"one","allowed_projects":[]},
            {"name":"two","allowed_projects":[folder.canonicalize().unwrap()]}
        ]);
        fs::write(&catalog, rows.to_string()).unwrap();
        let project = ProjectAccess::load(&catalog, link.to_str().unwrap());
        let worker = |name: &str, group: &str| HostStatus {
            name: name.into(),
            state: HostState::Idle,
            reachable: true,
            max_jobs: 1,
            capabilities: vec![format!("group:{group}")],
            ..Default::default()
        };
        let hosts = [worker("one", "home"), worker("two", "office")];
        let mut req = requirements("");
        req.groups.push("home".into());
        assert!(project.pick(&req, &hosts).is_none());
        req.groups.push("office".into());
        assert_eq!(
            ProjectAccess::NoCopy.pick(&req, &hosts).unwrap().name,
            "one"
        );
        let winner = project.pick(&req, &hosts);
        assert_eq!(winner.unwrap().name, "two");
        for (lang, reason) in [
            (Language::Ru, "Нет доступа к проекту"),
            (Language::En, "Project access denied"),
        ] {
            assert_eq!(
                crate::selection::candidate(lang, &req, &project, &hosts[0], winner),
                reason
            );
            assert!(unavailable(&hosts[0], lang, &req, &project).is_some());
            assert!(unavailable(&hosts[1], lang, &req, &project).is_none());
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn form_validates_whole_list_and_rejects_exclusive_conflicts() {
        assert!(lock_names("  ").is_empty());
        assert_eq!(lock_names(" db , port-5432 "), ["db", "port-5432"]);
        for lang in [Language::En, Language::Ru] {
            for value in ["db,", "db, db", "db,,port", "DB", "port/1"] {
                assert!(lock_error(&requirements(value), lang).is_some());
            }
            let mut req = requirements("db, port-5432");
            assert!(lock_error(&req, lang).is_none());
            req.exclusive = true;
            assert!(lock_error(&req, lang).is_some());
            req.locks.clear();
            assert!(lock_error(&req, lang).is_none());
        }
    }

    #[test]
    fn a_pinned_worker_must_belong_to_an_allowed_group_in_both_languages() {
        let host = HostStatus {
            reachable: true,
            state: HostState::Idle,
            capabilities: vec!["group:office".into()],
            max_jobs: 1,
            ..Default::default()
        };
        let mut req = requirements("");
        req.groups.push("home".into());
        assert_eq!(
            unavailable(&host, Language::Ru, &req, &ProjectAccess::NoCopy),
            Some("Эта машина не входит в выбранные группы.")
        );
        assert_eq!(
            unavailable(&host, Language::En, &req, &ProjectAccess::NoCopy),
            Some("This worker is outside the selected groups.")
        );
        req.groups.push("office".into());
        assert!(unavailable(&host, Language::En, &req, &ProjectAccess::NoCopy).is_none());
    }

    #[test]
    fn form_blocks_only_conflicting_workers_and_forecasts_the_other_one() {
        let worker = |name: &str, lock: &str| HostStatus {
            name: name.into(),
            state: HostState::Light,
            reachable: true,
            max_jobs: 2,
            jobs: vec![FleetJob {
                locks: vec![lock.into()],
                ..Default::default()
            }],
            ..Default::default()
        };
        let hosts = [worker("one", "test-db"), worker("two", "cache")];
        let req = requirements("port-5432, test-db");
        assert!(unavailable(&hosts[0], Language::En, &req, &ProjectAccess::NoCopy).is_some());
        assert!(unavailable(&hosts[1], Language::En, &req, &ProjectAccess::NoCopy).is_none());
        assert_eq!(req.pick(&hosts).unwrap().name, "two");
    }
}
