use super::*;
use crate::controller::comparison::SubmissionFilter;
use crate::views::number;
use fleet_core::monitor::daemon::statistics::{SubmissionSamples, WorkerSubmissions};

const MACHINE: f32 = 120.;
const SAMPLES: f32 = 71.;
const VALUE: f32 = 71.;

impl SubmissionFilter {
    fn count(self, rows: &[WorkerSubmissions]) -> usize {
        rows.iter().map(|r| self.samples(r).count).sum()
    }

    fn most_common(rows: &[WorkerSubmissions]) -> Self {
        // On ties prefer a known method, then the agent.
        [Self::Unknown, Self::Script, Self::Agent]
            .into_iter()
            .max_by_key(|method| method.count(rows))
            .unwrap_or(Self::Agent)
    }

    fn samples(self, row: &WorkerSubmissions) -> &SubmissionSamples {
        match self {
            Self::Agent => &row.agent,
            Self::Script => &row.script,
            Self::Unknown => &row.unknown,
        }
    }
}

/// One linear scale, rounded up to the first significant digit. Include the
/// medians of small samples even though they have no P95 to plot.
fn scale(rows: &[WorkerSubmissions], filter: SubmissionFilter) -> f64 {
    let peak = rows
        .iter()
        .map(|r| filter.samples(r))
        .filter_map(|r| r.p95_ms.map(|n| n as f64).or(r.median_ms))
        .fold(1., f64::max);
    let step = 10_f64.powf(peak.log10().floor());
    (peak / step).ceil() * step
}

fn whisker(t: &FleetTheme) -> Div {
    div()
        .relative()
        .h(px(14.))
        .child(
            div()
                .absolute()
                .top(px(6.))
                .w_full()
                .h(px(2.))
                .bg(t.amber.fg),
        )
        .child(
            div()
                .absolute()
                .right(px(0.))
                .w(px(2.))
                .h_full()
                .bg(t.amber.fg),
        )
}

fn plot(r: &SubmissionSamples, limit: f64, t: &FleetTheme) -> Div {
    let area = div().relative().flex_1().min_w_0().h(px(18.));
    let Some(median) = r.median_ms else {
        return area;
    };
    area.child(
        div()
            .absolute()
            .top(px(8.))
            .w_full()
            .h(px(2.))
            .bg(t.track_subtle),
    )
    .when_some(r.p95_ms, |chart, p95| {
        chart.child(
            whisker(t)
                .absolute()
                .top(px(2.))
                .w(relative((p95 as f64 / limit) as f32)),
        )
    })
    .child(
        div()
            .absolute()
            .top(px(5.))
            .w(relative((median / limit) as f32))
            .h(px(8.))
            .rounded(px(2.))
            .bg(t.blue.bar),
    )
}

fn guide(l: Language, t: &FleetTheme) -> Div {
    let min = SubmissionSamples::MIN_MEDIAN_COUNT;
    let p95 = SubmissionSamples::MIN_P95_COUNT;
    card(t)
        .gap(px(7.))
        .child(heading(t, L10n::pick(l, "Как читать график", "Reading the chart")))
        .child(L10n::pick(l,
            "Медиана делит замеры пополам. Не менее 95% замеров укладываются в P95.",
            "The median splits the samples in half. At least 95% of samples are at or below P95.",
        ))
        .child(match l {
            Language::Ru => format!("Для медианы нужно {min} замеров. Для P95 и разницы нужно {p95}. Прочерк означает, что данных недостаточно."),
            Language::En => format!("The median requires {min} samples. P95 and the gap require {p95}. A dash means there is not enough data."),
        })
        .child(div().border_t_1().border_color(t.border).pt(px(7.)).child(L10n::pick(l,
            "Fleet исключает запуски с ограничениями, смешанным способом отправки или повторным ID на одной машине.",
            "Fleet excludes launches with constraints, mixed submission methods or repeated job IDs on the same worker.",
        )))
        .child(L10n::pick(l,
            "Замер включает подготовку запроса и обмен по SSH. Очередь, синхронизация и выполнение команды в него не входят.",
            "The measurement includes request preparation and SSH. It excludes queueing, sync and command execution.",
        ))
}

fn details(
    worker: &WorkerSubmissions,
    samples: &SubmissionSamples,
    index: usize,
    l: Language,
    t: &FleetTheme,
) -> Div {
    let mut hints = Vec::new();
    if samples.p95_ms.is_none() {
        hints.push(
            if samples.count == 0 {
                L10n::pick(l, "Нет замеров", "No samples")
            } else {
                L10n::pick(l, "Мало замеров", "Small sample")
            }
            .to_owned(),
        );
    }
    if worker.excluded != 0 {
        hints.push(match l {
            Language::Ru => format!("Исключено {} из {}", worker.excluded, worker.accepted),
            Language::En => format!("Excluded {} of {}", worker.excluded, worker.accepted),
        });
    }
    if worker.missing != 0 {
        hints.push(format!(
            "{} {}",
            L10n::pick(l, "Без замера", "Missing timings"),
            worker.missing
        ));
    }
    row()
        .text_size(px(11.))
        .text_color(t.text_muted)
        .when(!hints.is_empty(), |line| line.child(hints.join("   ·   ")))
        .when(worker.unconfirmed > 0, |line| {
            line.when(!hints.is_empty(), |line| line.child("·")).child(
                div()
                    .id(("performance-unconfirmed", index))
                    .debug_selector(move || format!("performance-unconfirmed-{index}"))
                    .text_color(t.orange.fg)
                    .child(format!(
                        "{} {}",
                        L10n::pick(l, "Без подтверждения", "Unconfirmed"),
                        worker.unconfirmed
                    )),
            )
        })
}

pub(super) fn render(
    owner: &Owner,
    ctrl: &FleetController,
    report: &Report,
    t: &FleetTheme,
) -> Div {
    let l = ctrl.language;
    let rows = &report.analytics.worker_submissions;
    let span = match report.days {
        1 => L10n::pick(l, "24 часа · мс", "24 hours · ms"),
        7 => L10n::pick(l, "7 дней · мс", "7 days · ms"),
        _ => L10n::pick(l, "30 дней · мс", "30 days · ms"),
    };
    let mut chart = card(t).child(
        row()
            .justify_between()
            .child(heading(
                t,
                L10n::pick(l, "Время отправки задачи", "Job submission time"),
            ))
            .child(div().text_color(t.text).child(span)),
    );
    if rows.iter().all(|r| r.accepted == 0 && r.unconfirmed == 0) {
        return chart.child(
            note(t, L10n::pick(l,
                "За этот период Fleet не записал принятые запуски с этого Mac. Выберите другой период.",
                "Fleet recorded no accepted launches from this Mac in this period. Try a different period.",
            )).id("performance-empty").debug_selector(|| "performance-empty".into()),
        );
    }

    let mut choices = row().flex_wrap();
    let filter = ctrl
        .stats
        .submission_filter
        .unwrap_or_else(|| SubmissionFilter::most_common(rows));
    for (mode, id, label) in [
        (
            SubmissionFilter::Agent,
            "performance-agent",
            L10n::pick(l, "Агент", "Agent"),
        ),
        (
            SubmissionFilter::Script,
            "performance-script",
            L10n::pick(l, "Сценарий", "Script"),
        ),
        (
            SubmissionFilter::Unknown,
            "performance-unknown",
            L10n::pick(l, "Способ неизвестен", "Unknown method"),
        ),
    ] {
        let n = mode.count(rows);
        choices = choices.child(
            action(
                owner,
                t,
                id,
                format!("{label} · {n}"),
                filter == mode,
                move |c, cx| {
                    c.stats.submission_filter = Some(mode);
                    cx.notify();
                },
            )
            .debug_selector(move || id.into()),
        );
    }
    let accepted: usize = rows.iter().map(|r| r.accepted).sum();
    let excluded: usize = rows.iter().map(|r| r.excluded).sum();
    let missing: usize = rows.iter().map(|r| r.missing).sum();
    let unconfirmed: usize = rows.iter().map(|r| r.unconfirmed).sum();
    chart = chart.child(choices).child(note(
        t,
        match l {
            Language::Ru => {
                format!("Принято {accepted}   ·   Исключено {excluded}   ·   Без замера {missing}   ·   Без подтверждения {unconfirmed}")
            }
            Language::En => format!(
                "Accepted {accepted}   ·   Excluded {excluded}   ·   Missing timings {missing}   ·   Unconfirmed {unconfirmed}"
            ),
        },
    ));
    let limit = scale(rows, filter);
    let median = L10n::pick(l, "Медиана", "Median");
    chart = chart.child(
        row()
            .text_size(px(11.))
            .text_color(t.text_secondary)
            .child(
                div()
                    .w(px(MACHINE))
                    .child(L10n::pick(l, "Машина", "Worker")),
            )
            .child(
                row()
                    .justify_between()
                    .flex_1()
                    .min_w_0()
                    .child("0")
                    .child(number(l, limit / 2.))
                    .child(number(l, limit)),
            )
            .child(cell(SAMPLES, L10n::pick(l, "Замеры", "Samples")))
            .child(cell(VALUE, median))
            .child(cell(VALUE, "P95"))
            .child(cell(VALUE, L10n::pick(l, "Разница", "Gap"))),
    );
    let value = |n: Option<f64>| cell(VALUE, n.map_or_else(|| "—".into(), |n| number(l, n)));
    for (index, worker) in rows.iter().enumerate() {
        let r = filter.samples(worker);
        let p95 = r.p95_ms.map(|n| n as f64);
        let gap = p95.zip(r.median_ms).map(|(p, m)| p - m);
        let label = div()
            .w(px(MACHINE))
            .truncate()
            .font_weight(FontWeight::MEDIUM)
            .child(ctrl.title(&worker.name).to_owned());
        let values = row()
            .text_color(t.text)
            .child(label)
            .child(
                plot(r, limit, t)
                    .id(("performance-plot", index))
                    .debug_selector(move || format!("performance-plot-{index}")),
            )
            .child(cell(SAMPLES, r.count.to_string()))
            .child(value(r.median_ms))
            .child(value(p95))
            .child(
                value(gap)
                    .id(("performance-gap", index))
                    .debug_selector(move || format!("performance-gap-{index}")),
            );
        chart = chart.child(
            div()
                .id(("performance-row", index))
                .debug_selector(move || format!("performance-row-{index}"))
                .flex()
                .flex_col()
                .justify_center()
                .min_h(px(40.))
                .border_t_1()
                .border_color(t.border)
                .pt(px(6.))
                .child(values)
                .child(details(worker, r, index, l, t)),
        );
    }
    let legend = row()
        .border_t_1()
        .border_color(t.border)
        .pt(px(10.))
        .text_size(px(11.))
        .child(div().w(px(20.)).h(px(8.)).rounded(px(2.)).bg(t.blue.bar))
        .child(median)
        .child(whisker(t).ml(px(10.)).w(px(20.)))
        .child(L10n::pick(l, "От медианы до P95", "Median to P95"))
        .child(div().flex_1())
        .child(L10n::pick(
            l,
            "Разница = P95 − медиана",
            "Gap = P95 − median",
        ));
    panel(t).child(chart.child(legend)).child(guide(l, t))
}

#[cfg(test)]
mod tests {
    use super::{SubmissionFilter, WorkerSubmissions, scale};

    #[test]
    fn default_filter_uses_the_most_samples_across_all_workers_including_legacy_clients() {
        let mut rows = [WorkerSubmissions::default(), WorkerSubmissions::default()];
        rows[0].agent.count = 1;
        rows[0].unknown.count = 20;
        assert_eq!(
            SubmissionFilter::most_common(&rows),
            SubmissionFilter::Unknown
        );
        rows[0].script.count = 12;
        rows[1].script.count = 9;
        assert_eq!(
            SubmissionFilter::most_common(&rows),
            SubmissionFilter::Script
        );
        rows[1].agent.count = 20;
        assert_eq!(
            SubmissionFilter::most_common(&rows),
            SubmissionFilter::Agent
        );
    }

    #[test]
    fn scale_includes_small_samples_and_measured_zeroes() {
        let mut rows = [WorkerSubmissions::default(), WorkerSubmissions::default()];
        assert_eq!(scale(&rows, SubmissionFilter::Agent), 1.);
        rows[0].agent.median_ms = Some(0.);
        assert_eq!(scale(&rows, SubmissionFilter::Agent), 1.);
        rows[0].agent.p95_ms = Some(600);
        assert_eq!(scale(&rows, SubmissionFilter::Agent), 600.);
        rows[1].agent.median_ms = Some(600.5);
        assert_eq!(scale(&rows, SubmissionFilter::Agent), 700.);
    }
}
