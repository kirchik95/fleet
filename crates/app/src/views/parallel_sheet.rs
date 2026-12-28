use super::{
    controls::{close_button, modal_backdrop, modal_card, render_input_field},
    design::{self, Action},
};
use crate::controller::{ActiveModal, FleetController};
use crate::theme::{FleetTheme, MONO_FONT};
use fleet_core::{L10n, Language, ParallelRequest, ParallelState, ParallelTarget, cli::JobIssue};
use gpui_kit::component::{input::InputState, tooltip::Tooltip};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

pub(super) struct ParallelForm {
    pub project: Entity<InputState>,
    pub command: Entity<InputState>,
    pub targets: Entity<InputState>,
}

impl ParallelForm {
    pub(super) fn new(window: &mut Window, cx: &mut App) -> Self {
        Self {
            project: cx.new(|cx| InputState::new(window, cx).placeholder("~/Projects/catalog")),
            command: cx
                .new(|cx| InputState::new(window, cx).placeholder("cargo test --locked --test")),
            targets: cx
                .new(|cx| InputState::new(window, cx).placeholder("checkout, payments, catalog")),
        }
    }

    pub(super) fn request(&self, cx: &App) -> ParallelRequest {
        ParallelRequest {
            project: self.project.read(cx).value().trim().into(),
            command: self.command.read(cx).value().trim().into(),
            targets: self
                .targets
                .read(cx)
                .value()
                .split(',')
                .map(|s| s.trim().to_owned())
                .collect(),
        }
    }

    fn fields(&self, lang: Language, theme: &FleetTheme) -> Div {
        let fields = [
            (
                L10n::pick(
                    lang,
                    "Папка проекта на этом Mac",
                    "Project folder on this Mac",
                ),
                &self.project,
            ),
            (L10n::pick(lang, "Команда", "Command"), &self.command),
            (
                L10n::pick(lang, "Наборы через запятую", "Comma-separated targets"),
                &self.targets,
            ),
        ];
        let hint = L10n::pick(
            lang,
            "Fleet добавит имя набора в конец команды. Каждый набор получит отдельную копию проекта на своей машине.",
            "Fleet appends each target to the command. Each target gets its own project copy on a separate worker.",
        );
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(14.))
            .children(fields.into_iter().map(|(label, field)| {
                div()
                    .flex()
                    .flex_shrink_0()
                    .child(render_input_field(label, field, theme))
            }))
            .child(design::hint(hint, theme))
    }
}

pub(super) fn render(
    controller: &Entity<FleetController>,
    form: &ParallelForm,
    theme: &FleetTheme,
    cx: &App,
) -> AnyElement {
    let ctrl = controller.read(cx);
    let lang = ctrl.language;
    let batch = &ctrl.parallel;
    let preview = batch.preview.as_ref();
    let summary = batch.request.is_some() && preview.is_none();
    let refresh = controller.clone();
    let mut body = div()
        .id("parallel-body")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .px(px(design::GUTTER))
        .py(px(16.))
        .flex()
        .flex_col()
        .gap(px(14.));
    if let Some((request, rows)) = preview {
        body = body.child(report(request, rows, true, lang, theme));
    } else if let Some(request) = &batch.request {
        body = body.child(report(request, &batch.rows, false, lang, theme));
    } else if batch.busy {
        body = body.child(design::hint(
            L10n::pick(lang, "Ищем свободные машины…", "Finding available workers…"),
            theme,
        ));
    } else {
        body = body.child(form.fields(lang, theme));
    }
    if let Some(error) = &batch.error {
        body = body.child(design::hint(error.clone(), theme).text_color(theme.orange.fg));
    }

    modal_backdrop("parallel-backdrop", controller, theme)
        .child(
            modal_card("parallel-card", 694., 576., theme)
                .child(
                    design::header(theme)
                        .child(
                            design::title(
                                L10n::pick(lang, "Параллельные тесты", "Parallel tests"),
                                theme,
                            )
                            .flex_1(),
                        )
                        .when(summary, |el| {
                            el.child(
                                design::button("parallel-refresh", Action::Secondary, theme)
                                    .child(L10n::pick(lang, "Обновить", "Refresh"))
                                    .on_click(move |_, _, cx| {
                                        refresh.update(cx, |c, cx| c.refresh_status(cx))
                                    }),
                            )
                        })
                        .child(
                            close_button("parallel-close", controller, theme)
                                .border_color(theme.surface),
                        ),
                )
                .child(body)
                .child(footer(controller, ctrl, form.request(cx), theme)),
        )
        .into_any_element()
}

fn footer(
    controller: &Entity<FleetController>,
    ctrl: &FleetController,
    request: ParallelRequest,
    theme: &FleetTheme,
) -> Div {
    let lang = ctrl.language;
    let batch = &ctrl.parallel;
    let plan = batch.preview.is_some();
    let demo = ctrl.client.is_demo();
    let cancel = controller.clone();
    let submit = controller.clone();
    if !plan && batch.request.is_some() {
        let enabled = !batch.busy;
        let can_retry = enabled && !demo && !ctrl.updates.applying;
        let hint = if batch.busy {
            L10n::pick(lang, "Проверка плана…", "Checking the plan…")
        } else {
            L10n::pick(
                lang,
                "Нажмите ID задачи, чтобы скопировать команду проверки.",
                "Click a job ID to copy its status command.",
            )
        };
        return design::footer(theme)
            .child(design::hint(hint, theme).flex_1().min_w_0())
            .when_some(batch.retry_request(), |footer, failed| {
                footer.child(
                    design::button(
                        "parallel-retry",
                        if can_retry {
                            Action::Primary
                        } else {
                            Action::Disabled
                        },
                        theme,
                    )
                    .debug_selector(|| "parallel-retry".into())
                    .child(L10n::pick(
                        lang,
                        "Повторить наборы с ошибками",
                        "Retry failed",
                    ))
                    .when(can_retry, |el| {
                        el.on_click(move |_, _, cx| {
                            submit.update(cx, |c, cx| c.preview_parallel(failed.clone(), cx))
                        })
                    }),
                )
            })
            .child(
                design::button(
                    "parallel-new",
                    if enabled {
                        Action::Secondary
                    } else {
                        Action::Disabled
                    },
                    theme,
                )
                .debug_selector(|| "parallel-new".into())
                .child(L10n::pick(lang, "Новый запуск", "New run"))
                .when(enabled, |el| {
                    el.on_click(move |event, _, cx| {
                        if event.click_count() != 1 {
                            return;
                        }
                        cancel.update(cx, |c, cx| {
                            if !c.parallel.busy
                                && c.parallel.preview.is_none()
                                && c.active_modal == ActiveModal::ParallelTests
                            {
                                c.parallel = Default::default();
                                cx.notify();
                            }
                        })
                    })
                }),
            );
    }
    let enabled = !demo && !batch.busy && !ctrl.updates.applying;
    let retry = plan && batch.request.is_some();
    let hint = if demo {
        L10n::pick(
            lang,
            "Запуск доступен только в Fleet Next Live.",
            "Launches require Fleet Next Live.",
        )
    } else if retry {
        L10n::pick(
            lang,
            "Только наборы с ошибками. Fleet скопирует текущие файлы проекта.",
            "Only failed targets. Fleet will copy your current project files.",
        )
    } else if plan {
        L10n::pick(
            lang,
            "Fleet скопирует текущие файлы проекта.",
            "Fleet will copy your current project files.",
        )
    } else {
        L10n::pick(
            lang,
            "Проверка не копирует файлы.",
            "Checking the plan does not copy files.",
        )
    };
    let label = match (plan, batch.busy) {
        (true, true) => L10n::pick(lang, "Запуск…", "Starting…"),
        (true, false) if retry => L10n::pick(lang, "Повторить", "Retry"),
        (true, false) => L10n::pick(lang, "Запустить", "Run"),
        (false, true) => L10n::pick(lang, "Проверка…", "Checking…"),
        (false, false) => L10n::pick(lang, "Проверить план", "Check plan"),
    };
    design::footer(theme)
        .child(design::hint(hint, theme).flex_1())
        .when(!batch.busy, |f| {
            f.child(
                design::button("parallel-cancel", Action::Secondary, theme)
                    .debug_selector(|| "parallel-cancel".into())
                    .child(if retry {
                        L10n::pick(lang, "Назад", "Back")
                    } else if plan {
                        L10n::pick(lang, "Изменить", "Edit")
                    } else {
                        L10n::pick(lang, "Отмена", "Cancel")
                    })
                    .on_click(move |_, _, cx| {
                        cancel.update(cx, |c, cx| {
                            if !c.parallel.busy {
                                if plan {
                                    c.parallel.preview = None;
                                    c.parallel.error = None;
                                    cx.notify();
                                } else {
                                    c.close_modal(cx);
                                }
                            }
                        })
                    }),
            )
        })
        .child(
            design::button(
                if plan {
                    "parallel-launch"
                } else {
                    "parallel-preview"
                },
                if enabled {
                    Action::Primary
                } else {
                    Action::Disabled
                },
                theme,
            )
            .debug_selector(|| {
                if plan {
                    "parallel-launch"
                } else {
                    "parallel-preview"
                }
                .into()
            })
            .child(label)
            .when(enabled, |el| {
                el.on_click(move |event, _, cx| {
                    // A fast preview must not turn a double-click into permission to launch.
                    if event.click_count() != 1 {
                        return;
                    }
                    submit.update(cx, |c, cx| {
                        if plan {
                            c.launch_parallel(cx);
                        } else {
                            c.preview_parallel(request.clone(), cx);
                        }
                    });
                })
            }),
        )
}

fn report(
    request: &ParallelRequest,
    rows: &[ParallelTarget],
    preview: bool,
    lang: Language,
    theme: &FleetTheme,
) -> Div {
    let mut body = div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .flex_shrink_0()
        .child(design::hint(request.project.clone(), theme))
        .child(design::console(request.command.clone(), theme));
    if preview {
        body = body.child(design::hint(
            L10n::pick(
                lang,
                "Fleet выберет доступные машины заново при запуске.",
                "Fleet will select available workers again at launch.",
            ),
            theme,
        ));
    } else {
        let mut counts = [0; 6];
        for row in rows {
            counts[match row.state {
                ParallelState::Passed => 0,
                ParallelState::Submitted | ParallelState::Running => 1,
                ParallelState::Failed(_) => 2,
                ParallelState::Unknown | ParallelState::Planned => 3,
                ParallelState::Interrupted => 4,
                ParallelState::Rejected => 5,
            }] += 1;
        }
        let labels = [
            L10n::pick(lang, "Успешно", "Passed"),
            L10n::pick(lang, "В работе", "Active"),
            L10n::pick(lang, "Ошибки", "Failed"),
            L10n::pick(lang, "Неизвестно", "Unknown"),
            L10n::pick(lang, "Прервано", "Interrupted"),
            L10n::pick(lang, "Не запущено", "Not started"),
        ];
        let totals = labels
            .into_iter()
            .zip(counts)
            .filter(|(_, count)| *count != 0)
            .map(|(label, n)| format!("{label} {n}"))
            .collect::<Vec<_>>()
            .join("  ·  ");
        body = body.child(design::label(totals, theme));
        if counts[3] > 0 {
            body = body.child(
                design::hint(
                    L10n::pick(
                        lang,
                        "Проверьте задачи с неизвестным результатом перед новым запуском.",
                        "Check jobs with unknown results before starting another run.",
                    ),
                    theme,
                )
                .text_color(theme.orange.fg),
            );
        }
    }
    body.child(
        design::panel(theme).gap(px(0.)).py(px(2.)).children(
            rows.iter()
                .enumerate()
                .map(|(i, row)| target_row(i, row, lang, theme)),
        ),
    )
}

fn target_row(index: usize, row: &ParallelTarget, lang: Language, theme: &FleetTheme) -> Div {
    use ParallelState::*;
    let (label, palette) = match row.state {
        Planned => (L10n::pick(lang, "В плане", "Planned"), theme.neutral),
        Submitted => (L10n::pick(lang, "Отправлено", "Submitted"), theme.blue),
        Running => (L10n::pick(lang, "В работе", "Running"), theme.amber),
        Passed => (L10n::pick(lang, "Успешно", "Passed"), theme.green),
        Failed(_) => (L10n::pick(lang, "Ошибка", "Failed"), theme.orange),
        Interrupted => (L10n::pick(lang, "Прервано", "Interrupted"), theme.orange),
        Rejected => (L10n::pick(lang, "Не запущено", "Not started"), theme.orange),
        Unknown => (L10n::pick(lang, "Неизвестно", "Unknown"), theme.neutral),
    };
    let status = if let Failed(code) = row.state {
        format!("{label} · {code}")
    } else {
        label.to_owned()
    };
    let worker = if row.host.is_empty() {
        "—"
    } else {
        &row.host
    };
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .py(px(11.))
        .flex_shrink_0()
        .when(index > 0, |el| el.border_t_1().border_color(theme.border))
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .flex_1()
                .gap(px(4.))
                .child(design::label(row.target.clone(), theme).truncate())
                .when_some(
                    row.error.as_deref().or_else(|| {
                        (row.state == Rejected && row.job_id.is_some())
                            .then(|| JobIssue::Setup.message(lang))
                    }),
                    |el, reason| {
                        el.child(design::hint(reason.to_owned(), theme).text_color(theme.orange.fg))
                    },
                )
                .when_some(
                    row.job_id.as_ref().filter(|_| !row.host.is_empty()),
                    |el, id| {
                        let cmd = JobIssue::ResultUnknown.next_step(&row.host, id);
                        let copy = cmd.clone();
                        el.child(
                            design::hint(id.clone(), theme)
                                .truncate()
                                .font_family(MONO_FONT)
                                .id(("parallel-id", index))
                                .cursor_pointer()
                                .tooltip(move |window, cx| {
                                    Tooltip::new(cmd.clone()).build(window, cx)
                                })
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()))
                                }),
                        )
                    },
                ),
        )
        .child(
            design::label(worker.to_owned(), theme)
                .w(px(144.))
                .truncate(),
        )
        .child(
            div().w(px(116.)).flex().justify_end().child(
                design::label(status, theme)
                    .text_color(palette.fg)
                    .bg(palette.bg)
                    .rounded(px(6.))
                    .px(px(8.))
                    .py(px(4.)),
            ),
        )
}
