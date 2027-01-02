mod delay;
mod forecast;
mod submit;
mod workers;
use super::*;
use crate::{
    controller::comparison::{Mode, Side, State},
    views::{controls::render_input_field, design, duration},
};
use fleet_core::{
    HistoryJob,
    monitor::{
        daemon::statistics::{JobTiming, latest_worker_finish},
        timestamp,
    },
};
use gpui_kit::component::input::Enter;

fn fields(owner: &Owner, form: &ComparisonForm, mode: Mode, l: Language, t: &FleetTheme) -> Div {
    let choice = |target, id: &'static str, label: &'static str| {
        let owner = owner.clone();
        let form = form.clone();
        design::choice(id, mode == target, t)
            .debug_selector(move || id.into())
            .child(label)
            .when(mode != target, |button| {
                button.on_click(move |_, window, cx| {
                    owner.update(cx, |c, cx| {
                        c.stats.comparison.clear();
                        c.stats.comparison.mode = target;
                        cx.notify();
                    });
                    // A may change while the other baseline is hidden.
                    form.local
                        .update(cx, |input, cx| input.set_value("", window, cx));
                    form.fill_worker(Side::B, "", "", window, cx);
                })
            })
    };
    let worker = L10n::pick(l, "Машина", "Worker");
    let id = L10n::pick(l, "ID задачи", "Job ID");
    let (hint, inputs) = match mode {
        Mode::Single => (
            L10n::pick(
                l,
                "Выберите задачу или укажите машину и ID. Локальное время не нужно.",
                "Choose a job or enter the worker and job ID. No local time is needed.",
            ),
            row()
                .child(render_input_field(worker, &form.host, t))
                .child(render_input_field(id, &form.job, t)),
        ),
        Mode::Local => (
            L10n::pick(
                l,
                "Укажите время той же задачи на этом Mac. Включите подготовку.",
                "Enter the runtime of the same job on this Mac, including setup.",
            ),
            row()
                .child(render_input_field(worker, &form.host, t))
                .child(render_input_field(id, &form.job, t))
                .child(render_input_field(
                    L10n::pick(l, "Локальное время, с", "Local time, s"),
                    &form.local,
                    t,
                )),
        ),
        Mode::Workers => {
            let mut fields = row();
            for (side, host, job) in [
                ("A", &form.host, &form.job),
                ("B", &form.host_b, &form.job_b),
            ] {
                let machine = render_input_field(&format!("{worker} {side}"), host, t);
                fields = fields
                    .child(div().w(px(108.)).flex().child(machine))
                    .child(render_input_field(&format!("{id} {side}"), job, t));
            }
            (
                L10n::pick(
                    l,
                    "Выберите два запуска одной задачи на разных машинах.",
                    "Choose two runs of the same job on different workers.",
                ),
                fields,
            )
        }
    };
    let submit = form.clone();
    let owner = owner.clone();
    card(t)
        // Single-line inputs emit PressEnter, then propagate Enter to the parent.
        // Consume it here so a second text edit cannot clear the submitted comparison.
        .on_action(|_: &Enter, _, cx| cx.stop_propagation())
        .child(
            row()
                .child(choice(
                    Mode::Local,
                    "comparison-local",
                    L10n::pick(l, "С этим Mac", "This Mac"),
                ))
                .child(choice(
                    Mode::Workers,
                    "comparison-workers",
                    L10n::pick(l, "Две машины", "Two workers"),
                ))
                .child(choice(
                    Mode::Single,
                    "comparison-single",
                    L10n::pick(l, "Один запуск", "One run"),
                ))
                .child(note(t, hint).flex_1().min_w_0()),
        )
        .child(
            inputs.items_end().child(
                design::button("compare-job", design::Action::Primary, t)
                    .debug_selector(|| "compare-job".into())
                    .w(px(96.))
                    .child(if mode == Mode::Single {
                        L10n::pick(l, "Показать", "Show")
                    } else {
                        L10n::pick(l, "Сравнить", "Compare")
                    })
                    .on_click(move |_, _, cx| submit.submit(&owner, cx)),
            ),
        )
}

fn outcome(ms: i64, l: Language) -> &'static str {
    match ms.cmp(&0) {
        std::cmp::Ordering::Greater => L10n::pick(l, "Оценка экономии", "Estimated time saved"),
        std::cmp::Ordering::Less => L10n::pick(l, "Оценка потери времени", "Estimated time lost"),
        std::cmp::Ordering::Equal => L10n::pick(l, "Время совпадает", "Same time"),
    }
}

fn result(job: &JobTiming, local: u64, l: Language, t: &FleetTheme) -> Div {
    let Some(comparison) = job.compare_local(local) else {
        return warning(t, message(&State::Unsuccessful(Side::A), Mode::Local, l));
    };
    let execution = format!(
        "{} {:+} {}",
        L10n::pick(l, "Без накладных расходов", "Execution-only savings"),
        comparison.execution_delta_s,
        L10n::pick(l, "с", "s")
    );
    let identity = format!("{} · {}", job.host, job.job_id);
    let (Some(net), Some(overhead), Some(total)) = (
        comparison.estimated_savings_ms,
        comparison.overhead_ms,
        job.observed_total_ms,
    ) else {
        return card(t)
            .child(heading(t, L10n::pick(l, "Нет оценки экономии", "Savings unavailable")))
            .child(note(t, identity))
            .child(execution)
            .child(note(t, L10n::pick(
                l,
                "Для оценки нужен один успешный запуск с синхронизацией и замерами всех этапов. Проверьте период.",
                "An estimate needs one successful synced run with complete timings. Check the selected period.",
            )));
    };
    let ink = if net > 0 {
        t.green.fg
    } else if net < 0 {
        t.orange.fg
    } else {
        t.text
    };
    let local_ms = local * 1000;
    let scale = local_ms.max(total) as f32;
    let bar = |label: &'static str, ms: u64, extra: u64, color: Hsla| {
        row()
            .child(div().w(px(90.)).child(label))
            .child(
                div()
                    .flex_1()
                    .h(px(7.))
                    .flex()
                    .rounded_full()
                    .overflow_hidden()
                    .bg(t.track_subtle)
                    .child(
                        div()
                            .h_full()
                            .bg(color)
                            .w(relative((ms - extra) as f32 / scale)),
                    )
                    .child(
                        div()
                            .h_full()
                            .bg(t.amber.bar)
                            .w(relative(extra as f32 / scale)),
                    ),
            )
            .child(cell(100., duration(ms, l)))
    };
    let key = |color: Hsla, label: &'static str, ms| {
        row()
            .child(div().size(px(8.)).rounded_full().bg(color))
            .child(format!("{label} {}", duration(ms, l)))
    };
    let phases = [
        (L10n::pick(l, "Выбор", "Selection"), job.select_ms),
        (L10n::pick(l, "Ожидание", "Wait"), job.wait_ms),
        (L10n::pick(l, "Синхронизация", "Sync"), job.sync_ms),
        (L10n::pick(l, "Отправка", "Submission"), job.submit_ms),
        (L10n::pick(l, "Получение файлов", "Download"), job.pull_ms),
    ];
    card(t)
        .gap(px(7.))
        .child(
            row()
                .child(heading(t, outcome(net, l)))
                .child(note(t, identity).flex_1().min_w_0().truncate())
                .child(
                    div()
                        .id("comparison-result")
                        .debug_selector(|| "comparison-result".into())
                        .text_size(px(19.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(ink)
                        .child(duration(net.unsigned_abs(), l)),
                ),
        )
        .child(bar(
            L10n::pick(l, "Локально", "Local"),
            local_ms,
            0,
            t.neutral.bar,
        ))
        .child(bar("Fleet", total, overhead, t.blue.bar))
        .child(
            row()
                .gap(px(16.))
                .child(key(
                    t.blue.bar,
                    L10n::pick(l, "Выполнение", "Execution"),
                    total - overhead,
                ))
                .child(key(
                    t.amber.bar,
                    L10n::pick(l, "Накладные расходы", "Overhead"),
                    overhead,
                ))
                .child(div().flex_1())
                .child(note(t, execution)),
        )
        .child(
            row()
                .border_t_1()
                .border_color(t.border)
                .pt(px(6.))
                .children(phases.into_iter().map(|(label, value)| {
                    div()
                        .flex_1()
                        .child(note(t, label))
                        .child(value.map_or_else(|| "—".into(), |ms| duration(ms, l)))
                })),
        )
        .child(note(
            t,
            if job.pull_ms.is_some() {
                L10n::pick(
                    l,
                    "Fleet суммирует этапы и учитывает первое подтверждённое скачивание.",
                    "Fleet adds up the recorded phases, including the first verified download.",
                )
            } else {
                L10n::pick(
                    l,
                    "Fleet суммирует этапы до конца выполнения. Данных о скачивании нет.",
                    "Fleet adds up the phases through execution. No download was recorded.",
                )
            },
        ))
}

fn recent_jobs(history: &[HistoryJob], mode: Mode, days: u32, now: i64) -> Vec<&HistoryJob> {
    const LIMIT: usize = 5;
    let from = now - i64::from(days) * 86_400;
    let mut eligible = history.iter().filter(|j| {
        j.finished_at > from
            && j.finished_at <= latest_worker_finish(now)
            && (mode == Mode::Single || j.issue().is_none())
    });
    // History is newest first. Keep the four latest runs even when one worker
    // fills the list, and offer the most recent alternative in the last slot.
    let mut jobs: Vec<_> = eligible.by_ref().take(LIMIT).collect();
    if mode == Mode::Workers
        && jobs.len() == LIMIT
        && jobs.iter().all(|j| j.host == jobs[0].host)
        && let Some(other) = eligible.find(|j| j.host != jobs[0].host)
    {
        jobs[LIMIT - 1] = other;
    }
    jobs
}

fn recent(
    owner: &Owner,
    ctrl: &FleetController,
    form: &ComparisonForm,
    t: &FleetTheme,
) -> Option<Div> {
    let l = ctrl.language;
    let mode = ctrl.stats.comparison.mode;
    let jobs = recent_jobs(&ctrl.history, mode, ctrl.stats.days, timestamp());
    if jobs.is_empty() {
        return None;
    }
    Some(
        card(t)
            .gap(px(5.))
            .child(
                row()
                    .child(heading(
                        t,
                        if mode == Mode::Single {
                            L10n::pick(l, "Недавние задачи", "Recent jobs")
                        } else {
                            L10n::pick(l, "Недавние успешные задачи", "Recent successful jobs")
                        },
                    ))
                    .child(div().flex_1())
                    .child(note(
                        t,
                        match mode {
                            Mode::Workers => L10n::pick(
                                l,
                                "Нажмите A или B в строке задачи.",
                                "Choose A or B next to a job.",
                            ),
                            Mode::Single => L10n::pick(
                                l,
                                "Выберите задачу, чтобы увидеть замеры.",
                                "Select a job to see its timings.",
                            ),
                            Mode::Local => L10n::pick(
                                l,
                                "Выберите задачу, чтобы заполнить поля.",
                                "Select a job to fill in the fields.",
                            ),
                        },
                    )),
            )
            .children(jobs.iter().enumerate().map(|(index, job)| {
                // Two stops at the same time can leave two records of one job.
                let newer = jobs[..index].iter();
                let copy = newer
                    .filter(|o| o.id == job.id && o.host == job.host)
                    .count();
                let select = |side| {
                    let owner = owner.clone();
                    let form = form.clone();
                    let host = job.host.clone();
                    let id = job.id.clone();
                    move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                        if mode == Mode::Single {
                            form.fill(&host, &id, "", window, cx);
                            form.submit(&owner, cx);
                            return;
                        }
                        // Programmatic field updates do not emit InputEvent::Change.
                        owner.update(cx, |c, cx| {
                            c.stats.comparison.clear();
                            cx.notify();
                        });
                        let next = if mode == Mode::Local {
                            form.fill(&host, &id, "", window, cx);
                            &form.local
                        } else {
                            form.fill_worker(side, &host, &id, window, cx);
                            match side {
                                Side::A => &form.host_b,
                                Side::B => &form.job_b,
                            }
                        };
                        window.focus(&next.read(cx).focus_handle(cx), cx);
                    }
                };
                row()
                    .id(format!("comparison-recent-{}/{}/{copy}", job.host, job.id))
                    .debug_selector(move || format!("comparison-recent-{index}"))
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(6.))
                    .bg(t.surface)
                    .font_family(MONO_FONT)
                    .text_size(px(11.))
                    .child(div().w(px(132.)).truncate().child(job.host.clone()))
                    .child(name(job.id.clone()).text_color(t.blue.fg))
                    .child(name(job.project.clone()))
                    .child(cell(
                        90.,
                        format!("{} {}", job.duration_s, L10n::pick(l, "с", "s")),
                    ))
                    .when(mode == Mode::Workers, |r| {
                        r.children(
                            [
                                (Side::A, "A", "comparison-a"),
                                (Side::B, "B", "comparison-b"),
                            ]
                            .map(|(side, label, key)| {
                                design::button(key, design::Action::Secondary, t)
                                    .h(px(24.))
                                    .px(px(10.))
                                    .debug_selector(move || format!("{key}-{index}"))
                                    .child(label)
                                    .on_click(select(side))
                            }),
                        )
                    })
                    .when(mode != Mode::Workers, |r| {
                        r.cursor_pointer()
                            .hover(|s| s.bg(t.surface_hover))
                            .on_click(select(Side::A))
                    })
            })),
    )
}

fn message(state: &State, mode: Mode, l: Language) -> String {
    let text = match state {
        State::InvalidJob(_) => L10n::pick(
            l,
            "Укажите машину и корректный ID задачи.",
            "Enter a worker and a valid job ID.",
        ),
        State::InvalidTime => L10n::pick(
            l,
            "Укажите целое число секунд больше нуля.",
            "Enter a positive whole number of seconds.",
        ),
        State::UnknownWorker(_) => L10n::pick(
            l,
            "Проверьте имя машины. Оно должно соответствовать одной машине из каталога.",
            "Check the worker name. It must match one worker in the catalog.",
        ),
        State::SameWorker => L10n::pick(
            l,
            "Оба запуска относятся к одной машине. Выберите другую машину для B.",
            "Both runs refer to the same worker. Choose a different worker for B.",
        ),
        State::NoData(_) => L10n::pick(
            l,
            "За этот период нет замеров для этой задачи. Проверьте машину, ID и период.",
            "No observations for this job. Check the worker, job ID and period.",
        ),
        State::Unsuccessful(_) => L10n::pick(
            l,
            "Выберите задачу, которая завершилась успешно.",
            "Select a job that completed successfully.",
        ),
        State::ReadError => L10n::pick(
            l,
            "Fleet не смог прочитать каталог или статистику. Повторите попытку.",
            "Fleet could not read the catalog or statistics. Try again.",
        ),
        _ => "",
    };
    match state {
        State::InvalidJob(side)
        | State::UnknownWorker(side)
        | State::NoData(side)
        | State::Unsuccessful(side)
            if mode == Mode::Workers =>
        {
            format!("{side:?} · {text}")
        }
        _ => text.to_owned(),
    }
}

pub(super) fn render(
    owner: &Owner,
    ctrl: &FleetController,
    form: &ComparisonForm,
    t: &FleetTheme,
) -> Div {
    let l = ctrl.language;
    let mode = ctrl.stats.comparison.mode;
    let mut body = panel(t).gap(px(8.)).child(fields(owner, form, mode, l, t));
    if let State::Single { job } = &ctrl.stats.comparison.state
        && let Some(result) = &job.forecast_result
    {
        return body
            .child(forecast::card_for_job(job, result, l, t))
            .children(delay::details(&ctrl.stats.comparison.state, l, t))
            .children(submit::details(job, None, l, t))
            .children(recent(owner, ctrl, form, t));
    }
    body = match &ctrl.stats.comparison.state {
        State::Empty => body,
        State::Reading => body.child(note(t, L10n::pick(l, "Читаем замеры…", "Reading timings…"))),
        State::Single { job } => body
            .child(submit::single(job, l, t))
            .children(submit::details(job, None, l, t)),
        State::Ready { job, local_seconds } => body
            .child(result(job, *local_seconds, l, t))
            .children(submit::details(job, None, l, t)),
        State::Pair { a, b } => body
            .child(workers::result(a, b, l, t))
            .children(submit::details(a, Some(b), l, t)),
        error => body.child(warning(t, message(error, mode, l))),
    };
    body.children(delay::details(&ctrl.stats.comparison.state, l, t))
        .children(recent(owner, ctrl, form, t))
}

#[cfg(test)]
mod tests {
    use super::{HistoryJob, Language, Mode, duration, outcome, recent_jobs};

    #[test]
    fn only_worker_comparison_reserves_a_slot_for_another_successful_worker_in_period() {
        let now = 100_000;
        let mut history: Vec<_> = ["a", "a", "a", "a", "a", "a", "b", "c", "d"]
            .into_iter()
            .enumerate()
            .map(|(i, host)| HistoryJob {
                host: host.into(),
                id: i.to_string(),
                finished_at: now - i as i64,
                ..Default::default()
            })
            .collect();
        history[6].exit_code = 1;
        history[8].finished_at = now - 86_400;
        let ids = |history: &[HistoryJob], mode| {
            recent_jobs(history, mode, 1, now)
                .into_iter()
                .map(|j| j.id.clone())
                .collect::<Vec<_>>()
        };
        let first = ["0", "1", "2", "3", "4"];
        assert_eq!(ids(&history, Mode::Local), first);
        assert_eq!(ids(&history, Mode::Workers), ["0", "1", "2", "3", "7"]);
        history[7].stopped = Some(true);
        assert_eq!(ids(&history, Mode::Workers), first);
        history[1].host = "e".into();
        history[7].stopped = None;
        assert_eq!(ids(&history, Mode::Workers), first);
        history[0].finished_at = now + 2;
        assert_eq!(ids(&history, Mode::Single), first);
        history[0].finished_at = now + 6;
        assert_eq!(ids(&history, Mode::Single), ["1", "2", "3", "4", "5"]);
    }

    #[test]
    fn exact_milliseconds_and_direction_survive_localization() {
        assert_eq!(duration(47_500, Language::Ru), "47,5 с");
        assert_eq!(duration(47_005, Language::En), "47.005 s");
        assert_eq!(duration(100, Language::En), "100 ms");
        assert_eq!(duration(0, Language::Ru), "0 с");
        assert_eq!(duration(150_000, Language::En), "150 s");
        for language in [Language::En, Language::Ru] {
            assert_ne!(outcome(-1, language), outcome(0, language));
            assert_ne!(outcome(1, language), outcome(0, language));
            assert_ne!(outcome(1, language), outcome(-1, language));
        }
    }
}
