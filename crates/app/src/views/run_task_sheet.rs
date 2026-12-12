use super::controls::{
    close_button, modal_backdrop, modal_card, render_input_field, render_toggle_row, stale_banner,
};
use crate::assets::icons;
use crate::controller::FleetController;
use crate::theme::{FleetTheme, MONO_FONT};
use crate::views::host_icon_path;
use fleet_core::{L10n, RunTaskRequest, pick_auto_host_preview_for};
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
    let subtitle = if demo {
        L10n::pick(
            lang,
            "Демо. Команда не выполняется на реальной машине.",
            "Demo mode. The command will not run on a real machine.",
        )
    } else {
        L10n::pick(
            lang,
            "LIVE · Команда запустится на рабочей машине.",
            "LIVE · This command will run on a real worker.",
        )
    };
    modal_backdrop("run-modal-backdrop", controller, theme)
        .child(
            modal_card("run-modal-card", 640.0, 660.0, theme)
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
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .text_size(px(16.0))
                                        .font_weight(FontWeight::BOLD)
                                        .line_height(px(20.0))
                                        .child(L10n::pick(lang, "Запуск задачи", "Run Task")),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(theme.text_muted)
                                        .child(subtitle),
                                ),
                        )
                        .child(close_button("run-close-btn", controller, theme)),
                )
                .when(stale, |el| el.child(stale_banner(lang, theme)))
                // Body
                .child(
                    div()
                        .id("run-modal-body")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px(px(22.0))
                        .py(px(16.0))
                        .flex()
                        .flex_col()
                        .gap(px(14.0))
                        .child(host_selector(form, ctrl, theme, cx, cb.on_select_host))
                        // Label + Remote CWD row
                        .child(
                            div()
                                .flex()
                                .gap(px(12.0))
                                .child(render_input_field(
                                    L10n::pick(lang, "МЕТКА (LABEL)", "LABEL"),
                                    &form.label_input,
                                    theme,
                                ))
                                .child(render_input_field(
                                    L10n::pick(lang, "РАБОЧАЯ ПАПКА", "REMOTE CWD"),
                                    &form.cwd_input,
                                    theme,
                                )),
                        )
                        // Command input
                        .child(render_input_field(
                            L10n::pick(lang, "КОМАНДА", "COMMAND"),
                            &form.cmd_input,
                            theme,
                        ))
                        // Optional Local Sync Dir input when sync toggle is on
                        .when(form.sync_before_run, |el| {
                            el.child(render_input_field(
                                L10n::pick(
                                    lang,
                                    "ЛОКАЛЬНАЯ ПАПКА (FLEET SYNC)",
                                    "LOCAL DIR (FLEET SYNC)",
                                ),
                                &form.sync_dir_input,
                                theme,
                            ))
                        })
                        .child(run_options(form, ctrl, theme, cx, &cb))
                        // CLI Preview box
                        .child(
                            div()
                                .p(px(10.0))
                                .rounded(px(7.0))
                                .bg(theme.surface_code)
                                .border_1()
                                .border_color(theme.border)
                                .font_family(MONO_FONT)
                                .text_size(px(11.0))
                                .line_height(px(16.0))
                                .text_color(theme.text_secondary)
                                .child(preview),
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
                                .id("run-cancel-btn")
                                .px(px(14.0))
                                .py(px(7.0))
                                .rounded(px(7.0))
                                .bg(theme.surface)
                                .border_1()
                                .border_color(theme.border)
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.surface_hover))
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.text_secondary)
                                .child(L10n::pick(lang, "Отмена", "Cancel"))
                                .on_click(move |_, _, cx| {
                                    ctrl_cancel.update(cx, |c, cx| c.close_modal(cx));
                                }),
                        )
                        .child(
                            div()
                                .id("run-submit-btn")
                                .px(px(16.0))
                                .py(px(7.0))
                                .rounded(px(7.0))
                                .bg(if busy || stale {
                                    theme.track_subtle
                                } else {
                                    theme.cta_bg
                                })
                                .when(!busy && !stale, |el| {
                                    el.cursor_pointer().on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            on_submit(this, window, cx);
                                        },
                                    ))
                                })
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .text_size(px(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if busy || stale {
                                    theme.text_muted
                                } else {
                                    theme.cta_fg
                                })
                                .child(if busy {
                                    L10n::pick(lang, "Запуск…", "Launching…")
                                } else if !demo {
                                    L10n::pick(lang, "Запустить по SSH", "Run on worker")
                                } else {
                                    L10n::pick(lang, "Запустить имитацию", "Simulate run")
                                }),
                        ),
                ),
        )
        .into_any_element()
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
            "{} → {} ({} · {:.1}G RAM · {:.0}G SSD)",
            L10n::pick(lang, "Прогноз", "Estimate"),
            h.name,
            h.slots_label(),
            h.ram_avail_gb,
            h.disk_free_gb
        )
    } else {
        L10n::pick(lang, "Сейчас нет свободных машин", "No free machines yet").to_string()
    };
    div()
        .flex()
        .flex_col()
        .gap(px(8.0))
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
                        .child(L10n::pick(lang, "ЦЕЛЕВОЙ ХОСТ", "TARGET HOST")),
                )
                .child(
                    div()
                        .font_family(MONO_FONT)
                        .text_size(px(11.0))
                        .text_color(if auto_pick.is_none() || ctrl.last_error.is_some() {
                            theme.text_muted
                        } else {
                            theme.green.fg
                        })
                        .child(auto_hint),
                ),
        )
        .child(
            div()
                .flex()
                .gap(px(8.0))
                .child({
                    let selected = form.target_host == "auto";
                    div()
                        .id("run-host-auto")
                        .flex_1()
                        .h(px(32.0))
                        .rounded(px(7.0))
                        .bg(if selected {
                            theme.orange.bg
                        } else {
                            theme.surface_card
                        })
                        .border_1()
                        .border_color(if selected {
                            theme.orange.fg
                        } else {
                            theme.border
                        })
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(6.0))
                        .child(svg().path(icons::AUTO_SPARK).size(px(13.0)).text_color(
                            if selected {
                                theme.orange.fg
                            } else {
                                theme.text_secondary
                            },
                        ))
                        .child(
                            div()
                                .font_family(MONO_FONT)
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if selected {
                                    theme.text
                                } else {
                                    theme.text_secondary
                                })
                                .child(L10n::pick(lang, "Авто", "Auto")),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            on_select_host(this, "auto".to_string(), cx);
                        }))
                })
                .children(hosts.iter().enumerate().map(|(idx, h)| {
                    let selected = form.target_host == h.name;
                    let name_click = h.name.clone();
                    let stroke = match h.state {
                        fleet_core::HostState::Exclusive => theme.orange.fg,
                        fleet_core::HostState::Light => theme.blue.fg,
                        fleet_core::HostState::Busy => theme.amber.fg,
                        _ => theme.icon_neutral,
                    };
                    div()
                        .id(("run-host-chip", idx))
                        .flex_1()
                        .h(px(32.0))
                        .rounded(px(7.0))
                        .bg(if selected {
                            theme.orange.bg
                        } else {
                            theme.surface_card
                        })
                        .border_1()
                        .border_color(if selected {
                            theme.orange.fg
                        } else {
                            theme.border
                        })
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(6.0))
                        .child(
                            svg()
                                .path(host_icon_path(h))
                                .size(px(13.0))
                                .text_color(stroke),
                        )
                        .child(
                            div()
                                .font_family(MONO_FONT)
                                .text_size(px(11.0))
                                .font_weight(if selected {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(if selected {
                                    theme.text
                                } else if !h.reachable {
                                    theme.text_muted
                                } else {
                                    theme.text_secondary
                                })
                                .child(h.name.clone()),
                        )
                        .when(h.reachable, |el| {
                            el.child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(9.5))
                                    .text_color(theme.text_muted)
                                    .child(h.slots_label()),
                            )
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            on_select_host(this, name_click.clone(), cx);
                        }))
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
    let on_toggle_bg = cb.on_toggle_bg;
    let on_toggle_excl = cb.on_toggle_excl;
    let on_toggle_sync = cb.on_toggle_sync;
    div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(render_toggle_row(
            "toggle-bg-rex",
            L10n::pick(lang, "Фоновая вкладка Rex", "Background Rex tab"),
            if form.bg_in_rex {
                L10n::pick(
                    lang,
                    "Через Rex, если доступен (--bg)",
                    "Prefer Rex when available (--bg)",
                )
            } else {
                L10n::pick(
                    lang,
                    "В фоне без Rex (--bg --no-rex)",
                    "In background without Rex (--bg --no-rex)",
                )
            },
            form.bg_in_rex,
            theme,
            cx.listener(move |this, _, _, cx| on_toggle_bg(this, cx)),
        ))
        .child(render_toggle_row(
            "toggle-exclusive",
            L10n::pick(
                lang,
                "Эксклюзивная блокировка (--exclusive)",
                "Exclusive host lock (--exclusive)",
            ),
            L10n::pick(
                lang,
                "Запретит другим агентам запускать задачи на этом хосте",
                "Prevents other agents from running jobs on this host",
            ),
            form.exclusive,
            theme,
            cx.listener(move |this, _, _, cx| on_toggle_excl(this, cx)),
        ))
        .child(render_toggle_row(
            "toggle-sync",
            L10n::pick(
                lang,
                "Синхронизировать код перед запуском (fleet sync)",
                "Sync code before running (fleet sync)",
            ),
            if ctrl.client.is_demo() {
                L10n::pick(
                    lang,
                    "В деморежиме файлы остаются на ноутбуке.",
                    "Demo mode keeps files on this computer.",
                )
            } else {
                L10n::pick(
                    lang,
                    "Fleet скопирует файлы проекта на рабочую машину.",
                    "Fleet will copy project files to the worker.",
                )
            },
            form.sync_before_run,
            theme,
            cx.listener(move |this, _, _, cx| on_toggle_sync(this, cx)),
        ))
}
