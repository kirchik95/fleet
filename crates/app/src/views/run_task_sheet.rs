use super::controls::{close_button, modal_backdrop, modal_card, render_input_field, stale_banner};
use super::{
    Artwork,
    design::{self, Action},
};
use crate::assets::icons;
use crate::controller::{ActiveModal, FleetController};
use crate::theme::FleetTheme;
use crate::views::reservation;
use fleet_core::{
    HostState, HostStatus, L10n, Language, RunTaskRequest, pick_auto_host_preview_for,
};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

pub struct RunTaskFormState {
    pub target_host: String,
    pub label_input: Entity<InputState>,
    pub cwd_input: Entity<InputState>,
    pub cmd_input: Entity<InputState>,
    pub sync_dir_input: Entity<InputState>,
    pub bg_in_rex: bool,
    pub exclusive: bool,
    pub sync_before_run: bool,
    pub fast_single: bool,
}

impl RunTaskFormState {
    pub fn new(window: &mut Window, cx: &mut App) -> Self {
        let label_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("vitest-import-time")
                .default_value("task")
        });
        let cwd_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("~/fleet-work/project")
                .default_value("")
        });
        let cmd_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("yarn test --run --maxWorkers=6")
                .default_value("")
        });
        let sync_dir_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("/path/to/my-repo")
                .default_value("")
        });
        Self {
            target_host: "auto".to_string(),
            label_input,
            cwd_input,
            cmd_input,
            sync_dir_input,
            bg_in_rex: true,
            exclusive: false,
            sync_before_run: false,
            fast_single: true,
        }
    }

    pub fn can_submit(&self, ctrl: &FleetController, cx: &App) -> bool {
        ctrl.active_modal == ActiveModal::RunTask && self.block_reason(ctrl, cx).is_none()
    }

    fn block_reason(&self, ctrl: &FleetController, cx: &App) -> Option<&'static str> {
        let lang = ctrl.language;
        if ctrl.last_error.is_some() {
            return Some(L10n::pick(
                lang,
                "Обновите данные о машинах.",
                "Refresh worker status.",
            ));
        }
        if ctrl.busy_action {
            return Some(L10n::pick(
                lang,
                "Дождитесь завершения операции.",
                "Wait for the current operation to finish.",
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
            if let Some(reason) = unavailable(host, lang) {
                return Some(reason);
            }
            if self.exclusive && host.occupied_slots() > 0 {
                return Some(L10n::pick(
                    lang,
                    "На машине есть задачи. Выберите «Авто» или отключите «Зарезервировать машину».",
                    "The worker has jobs. Choose Auto or turn off Reserve entire worker.",
                ));
            }
        }
        if self.cmd_input.read(cx).value().trim().is_empty() {
            return Some(L10n::pick(lang, "Введите команду.", "Enter a command."));
        }
        if self.sync_before_run && self.sync_dir_input.read(cx).value().trim().is_empty() {
            return Some(L10n::pick(
                lang,
                "Укажите папку проекта на этом Mac.",
                "Enter the project folder on this Mac.",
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
        RunTaskRequest {
            host: self.target_host.clone(),
            label: self.label_input.read(cx).value().to_string(),
            cwd: self.cwd_input.read(cx).value().to_string(),
            cmd: self.cmd_input.read(cx).value().to_string(),
            bg: self.bg_in_rex,
            exclusive: self.exclusive,
            fast_single: self.fast_single,
            sync_local_dir: sync_dir,
        }
    }
}

pub fn subscribe_run_task_inputs<V: 'static>(
    form: &RunTaskFormState,
    window: &mut Window,
    cx: &mut Context<V>,
    on_submit: impl Fn(&mut V, &mut Window, &mut Context<V>) + Copy + 'static,
) -> Vec<Subscription> {
    let mut subs = Vec::new();
    for input in [
        &form.label_input,
        &form.cwd_input,
        &form.cmd_input,
        &form.sync_dir_input,
    ] {
        subs.push(cx.subscribe_in(
            input,
            window,
            move |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } => on_submit(this, window, cx),
                _ => {}
            },
        ));
    }
    subs
}

pub struct RunTaskCallbacks<V: 'static> {
    pub on_select_host: fn(&mut V, String, &mut Context<V>),
    pub on_toggle_bg: fn(&mut V, &mut Context<V>),
    pub on_toggle_excl: fn(&mut V, &mut Context<V>),
    pub on_toggle_sync: fn(&mut V, &mut Context<V>),
    pub on_submit: fn(&mut V, &mut Window, &mut Context<V>),
}

pub fn render_run_task_sheet<V: 'static>(
    controller: &Entity<FleetController>,
    form: &RunTaskFormState,
    theme: &FleetTheme,
    cx: &mut Context<V>,
    cb: RunTaskCallbacks<V>,
) -> AnyElement {
    let ctrl = controller.read(cx);
    let lang = ctrl.language;

    let busy = ctrl.busy_action;
    let stale = ctrl.last_error.is_some();
    let demo = ctrl.client.is_demo();
    let preview = ctrl.client.preview(&form.build_request(cx));
    let ctrl_cancel = controller.clone();
    let on_submit = cb.on_submit;
    let enabled = form.can_submit(ctrl, cx);
    let hint = form.block_reason(ctrl, cx).unwrap_or_else(|| {
        if demo {
            L10n::pick(
                lang,
                "Демо. Fleet не запустит команду на машине.",
                "Demo. Fleet will not run the command on a worker.",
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
                            design::title(L10n::pick(lang, "Новая задача", "New task"), theme)
                                .flex_1(),
                        )
                        .child(
                            close_button("run-close-btn", controller, theme)
                                .border_color(theme.surface),
                        ),
                )
                .when(stale, |el| el.child(stale_banner(lang, theme)))
                .child(
                    div()
                        .id("run-modal-body")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px(px(design::GUTTER))
                        .py(px(16.))
                        .flex()
                        .flex_col()
                        .gap(px(14.))
                        .child(host_selector(form, ctrl, theme, cx, cb.on_select_host))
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
                        .child(run_options(form, ctrl, theme, cx, &cb))
                        .when(form.sync_before_run, |el| {
                            el.child(div().flex().flex_shrink_0().child(render_input_field(
                                L10n::pick(
                                    lang,
                                    "Папка проекта на этом Mac",
                                    "Project folder on this Mac",
                                ),
                                &form.sync_dir_input,
                                theme,
                            )))
                        })
                        .child(command_preview(preview, lang, theme, controller)),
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
                                    cx.listener(move |this, _, w, cx| on_submit(this, w, cx)),
                                )
                            })
                            .child(if busy {
                                L10n::pick(lang, "Запуск…", "Launching…")
                            } else if demo {
                                L10n::pick(lang, "Запустить в демо", "Simulate run")
                            } else {
                                L10n::pick(lang, "▶  Запустить", "▶  Run")
                            }),
                        ),
                ),
        )
        .into_any_element()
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

fn unavailable(host: &HostStatus, lang: Language) -> Option<&'static str> {
    if let Some(reason) = L10n::admission_hint(lang, host) {
        Some(reason)
    } else if !host.reachable || host.state == HostState::Offline {
        Some(L10n::pick(
            lang,
            "Нет связи с машиной. Выберите «Авто».",
            "Worker offline. Choose Auto.",
        ))
    } else if reservation::exclusive(host) {
        Some(L10n::pick(
            lang,
            "Машина зарезервирована. Выберите «Авто».",
            "Worker reserved. Choose Auto.",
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

fn host_selector<V: 'static>(
    form: &RunTaskFormState,
    ctrl: &FleetController,
    theme: &FleetTheme,
    cx: &Context<V>,
    on_select_host: fn(&mut V, String, &mut Context<V>),
) -> Div {
    let lang = ctrl.language;
    let hosts = &ctrl.hosts;
    let auto_pick = pick_auto_host_preview_for(hosts, form.fast_single, form.exclusive);
    let auto_hint = if ctrl.last_error.is_some() {
        L10n::pick(lang, "Прогноз недоступен", "Estimate unavailable").to_string()
    } else if let Some(h) = auto_pick {
        format!(
            "{} → {} · CPU {}%",
            L10n::pick(lang, "Прогноз", "Estimate"),
            h.name,
            h.display_cpu_pct()
        )
    } else {
        L10n::pick(
            lang,
            "Сейчас нет свободных машин",
            "No free workers right now",
        )
        .to_string()
    };
    let art = cx.global::<Artwork>();
    let auto = form.target_host == "auto";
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
                }),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(10.))
                .child(
                    design::choice("run-host-auto", auto, theme)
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
                        .on_click(cx.listener(move |this, _, _, cx| {
                            on_select_host(this, "auto".into(), cx)
                        })),
                )
                .children(hosts.iter().enumerate().map(|(i, h)| {
                    let selected = form.target_host == h.name;
                    let name = h.name.clone();
                    let enabled = unavailable(h, lang).is_none();
                    let max = h.effective_max_jobs() as usize;
                    let free = max.saturating_sub(h.occupied_slots());
                    let (status, color) = if let Some(reason) = L10n::admission_hint(lang, h) {
                        (reason.into(), theme.text_secondary)
                    } else if !h.reachable || h.state == HostState::Offline {
                        (
                            L10n::pick(lang, "Нет связи", "Offline").into(),
                            theme.text_secondary,
                        )
                    } else if reservation::exclusive(h) {
                        (reservation::label(lang).into(), theme.amber.fg)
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
                        .map(|el| reservation::with_hint(el, h, lang))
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
                                .child(design::label(name.clone(), theme).truncate())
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
                                    on_select_host(this, name.clone(), cx)
                                }))
                        })
                })),
        )
}

fn run_options<V: 'static>(
    form: &RunTaskFormState,
    ctrl: &FleetController,
    theme: &FleetTheme,
    cx: &Context<V>,
    cb: &RunTaskCallbacks<V>,
) -> Div {
    let lang = ctrl.language;
    let options = [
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
            cb.on_toggle_bg,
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
            cb.on_toggle_excl,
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
            cb.on_toggle_sync,
        ),
    ];
    div()
        .flex()
        .flex_shrink_0()
        .gap(px(14.))
        .children(
            options
                .into_iter()
                .map(|(id, title, detail, checked, toggle)| {
                    div()
                        .id(id)
                        .flex_1()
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
                        .on_click(cx.listener(move |this, _, _, cx| toggle(this, cx)))
                }),
        )
}
