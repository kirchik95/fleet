mod forecasts;
use super::*;
use crate::views::decimal;
use fleet_core::monitor::daemon::statistics::Analytics;

fn metric(t: &FleetTheme, label: &str, value: String, caption: String) -> Div {
    card(t)
        .flex_1()
        .min_w_0()
        .gap(px(4.))
        .child(note(t, label.to_owned()))
        .child(
            div()
                .text_size(px(19.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text)
                .child(value),
        )
        .child(note(t, caption))
}

fn duration(ms: f64, l: Language) -> String {
    if ms < 1000. {
        format!("{ms:.0} {}", L10n::pick(l, "мс", "ms"))
    } else {
        format!("{} {}", decimal(l, ms / 1000.), L10n::pick(l, "с", "s"))
    }
}

fn wait_time(ms: u64, l: Language) -> String {
    if ms >= 60_000 {
        elapsed(ms / 1000, l)
    } else {
        duration(ms as f64, l)
    }
}

fn time_bar(t: &FleetTheme, value: Option<f64>, max: f64) -> Div {
    div()
        .w(px(100.))
        .h(px(5.))
        .rounded(px(3.))
        .bg(t.track_subtle)
        .when_some(value.filter(|v| *v > 0.), |bar, v| {
            bar.child(
                div()
                    .h(px(5.))
                    .rounded(px(3.))
                    .bg(t.blue.fg)
                    .w(px((100. * v / max).max(2.) as f32)),
            )
        })
}

fn offload(a: &Analytics, l: Language, t: &FleetTheme) -> Div {
    let mut body = card(t).gap(px(6.)).child(
        row()
            .child(heading(
                t,
                L10n::pick(l, "Удалённые запуски", "Remote runs"),
            ))
            .child(div().flex_1())
            .child(note(
                t,
                format!(
                    "{} · {}",
                    L10n::pick(
                        l,
                        "Присоединения через --join",
                        "Observed --join attachments"
                    ),
                    a.joined_requests
                ),
            )),
    );
    if let Some(s) = &a.offload {
        body = body
            .child(
                row()
                    .child(name(L10n::pick(
                        l,
                        "Успешные задачи с синхронизацией",
                        "Successful synced jobs",
                    )))
                    .child(cell(94., L10n::pick(l, "Ожидание", "Wait")))
                    .child(cell(116., L10n::pick(l, "Синхронизация", "Sync")))
                    .child(cell(106., L10n::pick(l, "Выполнение", "Execution"))),
            )
            .child(
                row()
                    .text_size(px(11.))
                    .child(name(format!(
                        "{} · {}",
                        L10n::pick(l, "Среднее по задачам", "Mean across jobs"),
                        s.jobs
                    )))
                    .child(cell(94., duration(s.avg_wait_ms, l)))
                    .child(cell(116., duration(s.avg_sync_ms, l)))
                    .child(cell(106., duration(s.avg_remote_ms, l))),
            );
    } else {
        body = body.child(note(
            t,
            L10n::pick(
                l,
                "Нет успешных задач с замерами всех трёх этапов.",
                "No successful jobs with all three phases recorded.",
            ),
        ));
    }
    if a.completed > 0 {
        body = body.child(note(
            t,
            format!(
                "{} · {}",
                L10n::pick(
                    l,
                    "Время с активными задачами без двойного учёта",
                    "Busy time across all jobs, counting overlaps once"
                ),
                elapsed(a.busy_seconds, l)
            ),
        ));
    }
    body.child(note(
        t,
        L10n::pick(
            l,
            "Чтобы оценить экономию, откройте «Сравнение» и укажите локальное время одной задачи.",
            "Open Compare and enter a local runtime for one job to estimate savings.",
        ),
    ))
    .child(note(t, "fleet stats HOST --job ID --local-seconds N"))
}

fn timing(a: &Analytics, l: Language, t: &FleetTheme) -> Div {
    let phases = [
        (L10n::pick(l, "Выбор машины", "Selection"), &a.select),
        (L10n::pick(l, "Ожидание", "Wait"), &a.wait),
        (L10n::pick(l, "Синхронизация", "Sync"), &a.sync),
        (L10n::pick(l, "Запуск", "Submission"), &a.submit),
        (L10n::pick(l, "На машине", "Remote job"), &a.remote),
        (L10n::pick(l, "↳ Подготовка", "↳ Setup"), &a.setup),
        (L10n::pick(l, "Получение файлов", "Download"), &a.pull),
    ];
    let max = phases
        .iter()
        .filter_map(|(_, p)| p.avg_ms)
        .fold(1., f64::max);
    card(t)
        .child(
            row()
                .child(heading(
                    t,
                    L10n::pick(l, "Время по этапам", "Time by phase"),
                ))
                .child(div().flex_1())
                .child(cell(66., L10n::pick(l, "Замеры", "Samples")))
                .child(cell(78., L10n::pick(l, "Среднее", "Mean")))
                .child(cell(72., "P95")),
        )
        .children(phases.into_iter().map(|(label, p)| {
            let time = |v: Option<f64>| v.map_or_else(|| "—".into(), |ms| duration(ms, l));
            row()
                .text_size(px(11.))
                .child(name(label))
                .child(time_bar(t, p.avg_ms, max))
                .child(cell(66., p.count.to_string()))
                .child(cell(78., time(p.avg_ms)))
                .child(cell(72., time(p.p95_ms.map(|x| x as f64))))
        }))
        .child(note(
            t,
            L10n::pick(
                l,
                "Подготовка входит во время на машине. 95% замеров не превышают P95.",
                "Remote time includes setup. 95% of observations are at or below P95.",
            ),
        ))
}

fn caller_label(caller: &str, l: Language) -> &str {
    match caller {
        "user" => L10n::pick(l, "Вручную", "Manual"),
        "unknown" => L10n::pick(l, "Нет данных", "Unknown"),
        "other" => L10n::pick(l, "Другие", "Other"),
        "omp" => "Oh My Pi",
        "agy" => "Antigravity",
        "codex" => "Codex",
        "claude" => "Claude",
        "cursor" => "Cursor",
        "gemini" => "Gemini",
        "opencode" => "OpenCode",
        "pi" => "Pi",
        s => s,
    }
}

fn agents(a: &Analytics, l: Language, t: &FleetTheme) -> Div {
    card(t)
        .child(
            row()
                .child(heading(
                    t,
                    L10n::pick(l, "Кто запускает задачи", "Job source"),
                ))
                .child(div().flex_1())
                .child(cell(94., L10n::pick(l, "Принято", "Accepted")))
                .child(cell(82., L10n::pick(l, "Завершено", "Completed")))
                .child(cell(74., L10n::pick(l, "Успешно", "Success")))
                .child(cell(70., L10n::pick(l, "Ошибки", "Nonzero")))
                .child(cell(96., L10n::pick(l, "Время", "Compute"))),
        )
        .children(a.agents.iter().map(|agent| {
            row()
                .text_size(px(11.))
                .child(name(caller_label(&agent.name, l)))
                .child(cell(94., ratio(agent.accepted, agent.attempts)))
                .child(cell(82., agent.jobs.to_string()))
                .child(cell(
                    74.,
                    if agent.jobs > 0 {
                        let success = 100. * (agent.jobs - agent.failed) as f64 / agent.jobs as f64;
                        format!("{}%", decimal(l, success))
                    } else {
                        "—".into()
                    },
                ))
                .child(
                    cell(70., agent.failed.to_string())
                        .when(agent.failed > 0, |x| x.text_color(t.orange.fg)),
                )
                .child(cell(96., elapsed(agent.seconds, l)))
        }))
        .child(note(
            t,
            L10n::pick(
                l,
                "Запуски этого Mac и завершения за период считаются отдельно.",
                "Local submissions and observed completions are counted separately.",
            ),
        ))
}

fn pressure_label(reason: &str, l: Language) -> &'static str {
    let (ru, en) = match reason {
        "exclusive" => ("Резервирование всей машины", "Whole worker reservation"),
        "resource" => ("Ресурс занят", "Resource in use"),
        "slots_full" => ("Нет свободных слотов", "All slots in use"),
        "slots" => (
            "Слоты или резервирование (старые записи)",
            "Slots or reservation (legacy)",
        ),
        "cpu" => ("Высокая загрузка CPU", "CPU limit"),
        "memory" => ("Недостаточно памяти", "Low memory"),
        "disk" => ("Недостаточно места", "Low disk space"),
        "capability" => ("Не выполнены требования", "Missing capabilities"),
        "policy" => ("Правила машины", "Worker policy"),
        "offline" => ("Нет связи", "Offline"),
        _ => ("Прочие ограничения", "Other constraints"),
    };
    L10n::pick(l, ru, en)
}

fn pressures(a: &Analytics, l: Language, t: &FleetTheme) -> Div {
    let mut rows = a
        .pressures
        .iter()
        .map(|(key, count)| (key, count, a.pressure_wait_ms.get(key).copied()))
        .collect::<Vec<_>>();
    rows.sort_by_key(|(_, _, ms)| std::cmp::Reverse(*ms));
    let max = rows.first().and_then(|row| row.2).unwrap_or(0).max(1) as f64;
    card(t)
        .gap(px(6.))
        .child(
            row()
                .child(heading(
                    t,
                    L10n::pick(l, "Что мешало запуску", "Launch constraints"),
                ))
                .child(div().flex_1())
                .child(cell(90., L10n::pick(l, "Попытки", "Attempts")))
                .child(cell(116., L10n::pick(l, "Ожидание", "Total wait"))),
        )
        .children(rows.into_iter().map(|(key, count, ms)| {
            row()
                .text_size(px(11.))
                .child(name(pressure_label(key, l)))
                .child(time_bar(t, ms.map(|n| n as f64), max))
                .child(cell(90., count.to_string()))
                .child(cell(
                    116.,
                    ms.map_or_else(|| "—".into(), |n| wait_time(n, l)),
                ))
        }))
        .child(note(
            t,
            L10n::pick(
                l,
                "Для каждой попытки Fleet относит всё время ожидания к последней причине.",
                "Fleet counts each attempt’s entire wait under its last constraint.",
            ),
        ))
}

fn reservations(a: &Analytics, l: Language, t: &FleetTheme) -> Div {
    let title = heading(
        t,
        L10n::pick(l, "Кто резервировал", "Reservations by source"),
    );
    if a.reservation_samples == 0 {
        return card(t).child(title).child(note(
            t,
            L10n::pick(
                l,
                "В записях о завершённых задачах нет данных о резервировании.",
                "Completed jobs have no reservation data for this period.",
            ),
        ));
    }
    let coverage = match l {
        Language::Ru => format!(
            "Данные о резервировании есть для {} из {} завершённых задач.",
            a.reservation_samples, a.completed
        ),
        Language::En => format!(
            "Reservation data covers {} of {} completed jobs.",
            a.reservation_samples, a.completed
        ),
    };
    card(t)
        .gap(px(6.))
        .child(
            row()
                .child(title)
                .child(div().flex_1())
                .child(cell(160., L10n::pick(l, "Что резервировали", "Scope")))
                .child(cell(90., L10n::pick(l, "Задачи", "Jobs")))
                .child(cell(116., L10n::pick(l, "Время задач", "Total runtime"))),
        )
        .children(a.reservations.iter().map(|item| {
            let scope = match item.kind.as_str() {
                "exclusive" => L10n::pick(l, "Вся машина", "Whole worker"),
                "resource" => L10n::pick(l, "Отдельные ресурсы", "Named resources"),
                _ => "—",
            };
            row()
                .text_size(px(11.))
                .child(name(caller_label(&item.caller, l)))
                .child(cell(160., scope))
                .child(cell(90., item.jobs.to_string()))
                .child(cell(116., elapsed(item.seconds, l)))
        }))
        .when(a.reservations.is_empty(), |body| {
            body.child(note(
                t,
                L10n::pick(
                    l,
                    "Fleet не зафиксировал резервирований.",
                    "No reservations recorded.",
                ),
            ))
        })
        .child(note(t, coverage))
}

fn limits(a: &Analytics, l: Language, t: &FleetTheme) -> Div {
    let mut body = card(t)
        .child(heading(
            t,
            L10n::pick(l, "Загрузка и ошибки", "Capacity and failures"),
        ))
        .child(note(
            t,
            format!(
                "{} {}   ·   {} {}   ·   {} {}",
                L10n::pick(l, "Принято", "Accepted"),
                ratio(a.accepted, a.attempts),
                L10n::pick(l, "Ошибки подготовки", "Setup failures"),
                a.setup_failures,
                L10n::pick(l, "Тайм-ауты", "Timeouts"),
                a.timeouts
            ),
        ));
    if a.capacity_minutes > 0 {
        body = body.child(note(
            t,
            format!(
                "{} {}/{}",
                L10n::pick(
                    l,
                    "Одна машина свободна, на другой заняты все слоты или действует резерв, мин",
                    "One worker idle, another at capacity or reserved, min"
                ),
                a.idle_and_full_minutes,
                a.capacity_minutes
            ),
        ));
    }
    if a.pull.count > 0 {
        body = body.child(note(
            t,
            format!(
                "{} {}",
                L10n::pick(l, "Получено", "Downloaded"),
                mebibytes(l, a.downloaded_bytes)
            ),
        ));
    }
    for (reason, count) in &a.outcomes {
        let (ru, en) = match reason.as_str() {
            "accepted" => continue,
            "no_worker" => ("Машина не выбрана", "No worker selected"),
            "sync_failed" => ("Ошибка синхронизации", "Sync failed"),
            "unconfirmed" => ("Запуск не подтверждён", "Launch unconfirmed"),
            "rejected" => ("Отказ при запуске", "Launch rejected"),
            "invalid" => ("Ошибка параметров", "Invalid request"),
            _ => ("Прочие ошибки", "Other failures"),
        };
        body = body.child(
            row()
                .child(name(L10n::pick(l, ru, en)))
                .child(cell(65., count.to_string())),
        );
    }
    body
}

pub(super) fn overview(a: &Analytics, l: Language, t: &FleetTheme) -> Div {
    let top = row()
        .child(metric(
            t,
            L10n::pick(l, "Завершено", "Completed"),
            a.completed.to_string(),
            format!(
                "{} {}",
                L10n::pick(l, "С ошибкой", "Nonzero exit"),
                a.failed
            ),
        ))
        .child(metric(
            t,
            L10n::pick(l, "Вычисления", "Compute time"),
            elapsed(a.compute_seconds, l),
            format!(
                "{} {}",
                L10n::pick(l, "Пик параллельных задач", "Peak concurrency"),
                a.peak_parallel
            ),
        ))
        .child(metric(
            t,
            L10n::pick(l, "Попытки с ожиданием", "Attempts with a wait"),
            ratio(a.waited, a.attempts),
            format!(
                "{} {}",
                L10n::pick(l, "Всего ждали", "Total wait"),
                if a.attempts > 0 {
                    wait_time(a.pressure_wait_ms.values().sum(), l)
                } else {
                    "—".into()
                }
            ),
        ));
    panel(t)
        .gap(px(8.))
        .child(top)
        .child(forecasts::accuracy(a.forecast_accuracy.as_ref(), l, t))
        .children(forecasts::comparison(a.pick_comparison.as_ref(), l, t))
        .child(offload(a, l, t))
        .when(!a.pressures.is_empty(), |p| p.child(pressures(a, l, t)))
        .when(a.completed > 0, |p| p.child(reservations(a, l, t)))
        .child(timing(a, l, t))
        .when(!a.agents.is_empty(), |p| p.child(agents(a, l, t)))
        .child(limits(a, l, t))
        .child(note(
            t,
            L10n::pick(
                l,
                "Вычисления — сумма длительности задач. Прочерк означает отсутствие данных.",
                "Compute time is the sum of job durations. Dashes indicate missing data.",
            ),
        ))
}

#[cfg(test)]
mod tests {
    use super::{Language, duration, mebibytes, pressure_label, wait_time};

    #[test]
    fn statistics_use_the_selected_decimal_separator_and_units() {
        assert_eq!(duration(3_200., Language::Ru), "3,2 с");
        assert_eq!(duration(119_200., Language::Ru), "119,2 с");
        assert_eq!(duration(119_200., Language::En), "119.2 s");
        assert_eq!(mebibytes(Language::Ru, 524_288), "0,5 МиБ");
        assert_eq!(mebibytes(Language::En, 524_288), "0.5 MiB");
    }

    #[test]
    fn separate_legacy_and_current_causes_in_both_languages() {
        for l in [Language::En, Language::Ru] {
            let labels = ["slots", "slots_full", "exclusive", "resource", "other"]
                .map(|key| pressure_label(key, l));
            for (i, label) in labels.iter().enumerate() {
                assert!(!labels[..i].contains(label));
            }
        }
        assert_eq!(wait_time(42, Language::Ru), "42 мс");
        assert_eq!(wait_time(61_000, Language::En), "1m 01s");
    }
}
