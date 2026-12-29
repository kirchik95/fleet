mod analytics;
mod performance;
mod savings;
use super::*;
use crate::controller::comparison::StatsTab;
use crate::views::hosts_sheet::ComparisonForm;
use crate::views::mebibytes;
use fleet_core::{
    Language, format_duration,
    monitor::daemon::statistics::{Report, Worker},
};

fn elapsed(seconds: u64, l: Language) -> String {
    let text = format_duration(seconds);
    if l == Language::Ru {
        text.replace('h', " ч")
            .replace('m', " мин")
            .replace('s', " с")
    } else {
        text
    }
}

fn pct(v: Option<f64>) -> String {
    v.map_or_else(|| "—".into(), |x| format!("{x:.0}%"))
}

fn ratio(n: u64, total: u64) -> String {
    if total > 0 {
        format!("{n}/{total}")
    } else {
        "—".into()
    }
}

fn cell(width: f32, text: impl Into<String>) -> Div {
    div().w(px(width)).text_right().child(text.into())
}

fn name(text: impl Into<String>) -> Div {
    div().flex_1().min_w_0().truncate().child(text.into())
}

fn chart(title: &'static str, series: &[Option<f64>], color: Hsla, t: &FleetTheme) -> Div {
    row()
        .child(
            div()
                .w(px(42.))
                .font_family(MONO_FONT)
                .text_color(color)
                .child(title),
        )
        .child(
            div()
                .flex()
                .flex_1()
                .items_end()
                .gap(px(3.))
                .children(series.iter().map(|value| {
                    div()
                        .flex_1()
                        .h(px(38.))
                        .rounded(px(3.))
                        .flex()
                        .items_end()
                        .bg(t.track_subtle)
                        .when_some(*value, |col, n| {
                            col.child(
                                div()
                                    .w_full()
                                    .h(px((n.clamp(0., 100.) as f32 * 0.38).max(2.)))
                                    .rounded(px(3.))
                                    .bg(color),
                            )
                        })
                })),
        )
}

fn detail(ctrl: &FleetController, w: &Worker, days: u32, l: Language, t: &FleetTheme) -> Div {
    let span = match days {
        1 => L10n::pick(l, "24 часа · шаг 1 ч", "24 hours · 1h intervals"),
        7 => L10n::pick(l, "7 дней · шаг 6 ч", "7 days · 6h intervals"),
        _ => L10n::pick(l, "30 дней · шаг 1 день", "30 days · daily"),
    };
    let stream = mebibytes(l, w.stream_bytes);
    let label = format!(
        "{} {}   ·   {} {}",
        L10n::pick(l, "Замеры", "Samples"),
        w.samples,
        L10n::pick(l, "Поток демона", "Daemon stream"),
        stream
    );
    let mut body = card(t)
        .child(
            row()
                .child(heading(t, ctrl.title(&w.name)))
                .child(note(t, span))
                .child(div().flex_1())
                .child(note(t, label)),
        )
        .child(chart("CPU", &w.cpu_series, t.blue.fg, t))
        .child(chart("RAM", &w.ram_series, t.green.fg, t))
        .child(note(
            t,
            format!(
                "{} {}/{}   ·   {} {}   ·   {} {}",
                L10n::pick(l, "Интервалы с CPU", "CPU intervals"),
                w.cpu_series.iter().flatten().count(),
                w.cpu_series.len(),
                L10n::pick(
                    l,
                    "Все слоты заняты или машина зарезервирована, мин",
                    "All slots in use or worker reserved, min",
                ),
                ratio(w.full_minutes, w.capacity_minutes),
                L10n::pick(l, "Пик задач", "Peak jobs"),
                if w.capacity_minutes > 0 {
                    w.peak_jobs.to_string()
                } else {
                    "—".into()
                }
            ),
        ));
    let failures = w
        .failures
        .iter()
        .map(|(code, n)| format!("{code} × {n}"))
        .collect::<Vec<_>>()
        .join(", ");
    body = body.child(
        row()
            .justify_between()
            .child(note(
                t,
                L10n::pick(
                    l,
                    "Пустые столбцы — нет замеров. Справа последние данные.",
                    "Empty bars indicate missing samples. Latest on the right.",
                ),
            ))
            .when(!failures.is_empty(), |r| {
                r.child(
                    div()
                        .text_size(px(11.))
                        .text_color(t.orange.fg)
                        .child(format!(
                            "{}  {failures}",
                            L10n::pick(l, "Коды ошибок", "Exit codes")
                        )),
                )
            }),
    );
    body
}

fn table(owner: &Owner, ctrl: &FleetController, report: &Report, t: &FleetTheme) -> Div {
    let l = ctrl.language;
    let header = row()
        .px(px(9.))
        .text_color(t.text_muted)
        .text_size(px(11.))
        .child(name(L10n::pick(l, "Машина", "Machine")))
        .child(cell(48., "CPU"))
        .child(cell(48., "RAM"))
        .child(cell(56., L10n::pick(l, "Диск", "Disk")))
        .child(cell(68., L10n::pick(l, "Простой", "Idle")))
        .child(cell(58., L10n::pick(l, "Задачи", "Jobs")))
        .child(cell(62., L10n::pick(l, "Ошибки", "Failed")))
        .child(cell(96., L10n::pick(l, "Ср. время", "Avg. duration")));
    div().flex().flex_col().gap(px(3.)).child(header).children(
        report.workers.iter().enumerate().map(|(i, w)| {
            let owner = owner.clone();
            row()
                .id(("stats-worker", i))
                .px(px(9.))
                .py(px(6.))
                .rounded(px(6.))
                .font_family(MONO_FONT)
                .text_size(px(11.))
                .text_color(t.text)
                .bg(if ctrl.stats.selected == i {
                    t.surface_selected
                } else {
                    t.surface_card
                })
                .cursor_pointer()
                .hover(|s| s.bg(t.surface_hover))
                .child(name(ctrl.title(&w.name)))
                .child(cell(48., pct(w.cpu)))
                .child(cell(48., pct(w.ram)))
                .child(cell(56., pct(w.disk)))
                .child(cell(68., pct(w.idle_pct)))
                .child(cell(58., w.jobs.to_string()))
                .child(
                    cell(62., w.failed.to_string())
                        .when(w.failed > 0, |x| x.text_color(t.orange.fg)),
                )
                .child(cell(
                    96.,
                    w.avg_seconds
                        .map_or_else(|| "—".into(), |s| elapsed(s.round() as u64, l)),
                ))
                .on_click(move |_, _, cx| {
                    owner.update(cx, |c, cx| {
                        c.stats.selected = i;
                        cx.notify();
                    })
                })
        }),
    )
}

fn projects(report: &Report, l: Language, t: &FleetTheme) -> Div {
    let title = L10n::pick(l, "Проекты на всех машинах", "Projects across all machines");
    card(t)
        .child(
            row()
                .text_color(t.text_muted)
                .child(heading(t, title))
                .child(div().flex_1())
                .child(cell(82., L10n::pick(l, "Задачи", "Jobs")))
                .child(cell(86., L10n::pick(l, "Успешно", "Succeeded")))
                .child(cell(86., L10n::pick(l, "Ошибки", "Failed")))
                .child(cell(96., L10n::pick(l, "Ср. время", "Avg. duration"))),
        )
        .children(report.projects.iter().map(|p| {
            row()
                .font_family(MONO_FONT)
                .text_size(px(11.))
                .child(name(if p.name.is_empty() { "—" } else { &p.name }))
                .child(cell(82., p.jobs.to_string()))
                .child(cell(86., (p.jobs - p.failed).to_string()))
                .child(
                    cell(86., p.failed.to_string())
                        .when(p.failed > 0, |x| x.text_color(t.orange.fg)),
                )
                .child(cell(96., elapsed(p.avg_seconds.round() as u64, l)))
        }))
}

pub(in crate::views::hosts_sheet) fn statistics(
    owner: &Owner,
    ctrl: &FleetController,
    form: &ComparisonForm,
    t: &FleetTheme,
) -> Div {
    let l = ctrl.language;
    let s = &ctrl.stats;
    let mut top = row().gap(px(5.)).flex_wrap();
    for (tab, id, label) in [
        (
            StatsTab::Load,
            "stats-resources",
            L10n::pick(l, "Нагрузка", "Load"),
        ),
        (
            StatsTab::Analytics,
            "stats-analytics",
            L10n::pick(l, "Аналитика", "Analytics"),
        ),
        (
            StatsTab::Performance,
            "stats-performance",
            L10n::pick(l, "Отправка", "Submission"),
        ),
        (
            StatsTab::Compare,
            "stats-compare",
            L10n::pick(l, "Сравнение", "Compare"),
        ),
    ] {
        top = top.child(
            action(owner, t, id, label, tab == s.tab, move |c, cx| {
                if c.stats.tab != tab {
                    c.stats.comparison.clear();
                    c.stats.tab = tab;
                    cx.notify();
                }
            })
            .px(px(7.))
            .debug_selector(move || id.into()),
        );
    }
    top = top.child(div().flex_1());
    for (days, id, label) in [
        (1, "stats-day", L10n::pick(l, "24 часа", "24 hours")),
        (7, "stats-week", L10n::pick(l, "7 дней", "7 days")),
        (30, "stats-month", L10n::pick(l, "30 дней", "30 days")),
    ] {
        top = top.child(
            action(owner, t, id, label, days == s.days, move |c, cx| {
                c.load_stats(days, cx)
            })
            .px(px(7.))
            .debug_selector(move || id.into()),
        );
    }
    let mut page = panel(t).gap(px(8.)).child(top.when(!s.loading, |r| {
        r.child(
            action(
                owner,
                t,
                "stats-refresh",
                L10n::pick(l, "Обновить", "Refresh"),
                false,
                |c, cx| c.load_stats(c.stats.days, cx),
            )
            .px(px(7.))
            .debug_selector(|| "stats-refresh".into()),
        )
    }));
    if s.tab == StatsTab::Compare {
        return page.child(savings::render(owner, ctrl, form, t));
    }
    if let Some(msg) = &s.error {
        return page.child(warning(t, msg));
    }
    if s.tab == StatsTab::Performance
        && let Some(report) = &s.report
    {
        return page.child(performance::render(owner, ctrl, report, t));
    }
    let Some(report) = s.report.as_ref().filter(|r| {
        !r.workers.is_empty()
            || r.analytics.attempts > 0
            || r.analytics.pull.count > 0
            || r.analytics.joined_requests > 0
            || r.analytics.forecast_accuracy.is_some()
            || r.analytics.pick_comparison.is_some()
    }) else {
        let text = if s.loading {
            L10n::pick(l, "Читаем историю…", "Reading history…")
        } else if ctrl.client.is_demo() {
            L10n::pick(
                l,
                "История доступна в Fleet Next Live.",
                "History is available in Fleet Next Live.",
            )
        } else {
            L10n::pick(
                l,
                "За этот период данных нет. Оставьте Fleet открытым или включите фоновый мониторинг.",
                "No samples for this period. Leave Fleet open or enable background monitoring.",
            )
        };
        return page.child(card(t).child(text));
    };
    if s.tab == StatsTab::Analytics || report.workers.is_empty() {
        return page.child(analytics::overview(&report.analytics, l, t));
    }
    page = page.child(table(owner, ctrl, report, t));
    if let Some(w) = report.workers.get(s.selected) {
        page = page.child(detail(ctrl, w, report.days, l, t));
    }
    if !report.projects.is_empty() {
        page = page.child(projects(report, l, t));
    }
    let hint = L10n::pick(
        l,
        "Простой — доля замеров без задач Fleet. В отчёт входят задачи, которые увидел этот Mac.",
        "Idle is the share of samples without Fleet jobs. Only jobs observed by this Mac are counted.",
    );
    page.child(note(t, hint))
}
