use super::*;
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
        format!("{:.1} {}", ms / 1000., L10n::pick(l, "с", "s"))
    }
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
                .child(
                    div()
                        .w(px(100.))
                        .h(px(5.))
                        .rounded(px(3.))
                        .bg(t.track_subtle)
                        .when_some(p.avg_ms, |bar, v| {
                            bar.child(div().h(px(5.)).rounded(px(3.)).bg(t.blue.fg).w(px(
                                if v > 0. {
                                    (100. * v / max).max(2.) as f32
                                } else {
                                    0.
                                },
                            )))
                        }),
                )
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
            let label = match agent.name.as_str() {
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
            };
            row()
                .text_size(px(11.))
                .child(name(label))
                .child(cell(
                    94.,
                    if agent.attempts == 0 {
                        "—".into()
                    } else {
                        format!("{}/{}", agent.accepted, agent.attempts)
                    },
                ))
                .child(cell(82., agent.jobs.to_string()))
                .child(cell(
                    74.,
                    if agent.jobs > 0 {
                        format!(
                            "{:.1}%",
                            100. * (agent.jobs - agent.failed) as f64 / agent.jobs as f64
                        )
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

fn limits(a: &Analytics, l: Language, t: &FleetTheme) -> Div {
    let mut body = card(t)
        .child(heading(
            t,
            L10n::pick(l, "Ограничения и ошибки", "Capacity and failures"),
        ))
        .child(note(
            t,
            format!(
                "{} {}   ·   {} {}   ·   {} {}",
                L10n::pick(l, "Принято", "Accepted"),
                if a.attempts > 0 {
                    format!("{}/{}", a.accepted, a.attempts)
                } else {
                    "—".into()
                },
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
                    "Одна машина свободна, другая занята полностью, мин",
                    "Idle and full on different workers, min"
                ),
                a.idle_and_full_minutes,
                a.capacity_minutes
            ),
        ));
    }
    if a.completed > 0 || a.pull.count > 0 {
        body = body.child(note(
            t,
            format!(
                "{} {}   ·   {} {:.1} {}",
                L10n::pick(l, "Время с активными задачами", "Busy time"),
                elapsed(a.busy_seconds, l),
                L10n::pick(l, "Получено", "Downloaded"),
                a.downloaded_bytes as f64 / 1048576.,
                L10n::pick(l, "МиБ", "MiB")
            ),
        ));
    }
    for (reason, count) in a.pressures.iter().chain(&a.outcomes) {
        let (ru, en) = match reason.as_str() {
            "accepted" => continue,
            "slots" => ("Нет свободных слотов", "All slots reserved"),
            "cpu" => ("Высокая загрузка CPU", "CPU limit"),
            "memory" => ("Недостаточно памяти", "Low memory"),
            "disk" => ("Недостаточно места", "Low disk space"),
            "capability" => ("Не выполнены требования", "Missing capabilities"),
            "policy" => ("Правила машины", "Worker policy"),
            "offline" => ("Нет связи", "Offline"),
            "no_worker" => ("Машина не выбрана", "No worker selected"),
            "sync_failed" => ("Ошибка синхронизации", "Sync failed"),
            "unconfirmed" => ("Запуск не подтверждён", "Launch unconfirmed"),
            "rejected" => ("Отказ при запуске", "Launch rejected"),
            "invalid" => ("Ошибка параметров", "Invalid request"),
            _ => ("Прочие ограничения", "Other constraints"),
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
            L10n::pick(l, "Ждали машину", "Waited for a worker"),
            if a.attempts > 0 {
                format!("{}/{}", a.waited, a.attempts)
            } else {
                "—".into()
            },
            format!(
                "{} {}",
                L10n::pick(l, "В среднем", "Mean"),
                a.wait
                    .avg_ms
                    .map_or_else(|| "—".to_string(), |v| duration(v, l))
            ),
        ));
    panel(t)
        .gap(px(8.))
        .child(top)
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
