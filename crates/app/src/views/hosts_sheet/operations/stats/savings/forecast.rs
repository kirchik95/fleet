use super::*;
use fleet_core::monitor::daemon::statistics::{ForecastPhase, ForecastResult};

fn phase_name(phase: ForecastPhase, l: Language) -> &'static str {
    match phase {
        ForecastPhase::Select => L10n::pick(l, "Выбор машины", "Worker selection"),
        ForecastPhase::Wait => L10n::pick(l, "Ожидание", "Wait"),
        ForecastPhase::Sync => L10n::pick(l, "Синхронизация", "Sync"),
        ForecastPhase::Submit => L10n::pick(l, "Отправка", "Submission"),
        ForecastPhase::Worker => L10n::pick(l, "На машине", "On worker"),
    }
}

fn signed(ms: i64, l: Language) -> String {
    let sign = match ms.cmp(&0) {
        std::cmp::Ordering::Less => "−",
        std::cmp::Ordering::Equal => "",
        std::cmp::Ordering::Greater => "+",
    };
    format!("{sign}{}", duration(ms.unsigned_abs(), l))
}

fn percentage(pct: f64, l: Language) -> String {
    let unit = L10n::pick(l, " %", "%");
    let value = if pct == 0. {
        "0".into()
    } else if pct.abs() < 0.05 {
        "<0.1".into()
    } else {
        format!("{pct:+.1}").replace('-', "−")
    };
    format!("{}{unit}", crate::views::number(l, value))
}

fn badge(delta: i64, pct: f64, l: Language) -> String {
    let difference = signed(delta, l);
    if ForecastResult::within_worker_resolution(delta) {
        difference
    } else {
        format!("{difference} · {}", percentage(pct, l))
    }
}

fn ink(delta: i64, includes_worker: bool, t: &FleetTheme) -> crate::theme::StatePalette {
    if includes_worker && ForecastResult::within_worker_resolution(delta) {
        return t.neutral;
    }
    match delta.cmp(&0) {
        std::cmp::Ordering::Less => t.green,
        std::cmp::Ordering::Equal => t.neutral,
        std::cmp::Ordering::Greater => t.orange,
    }
}

const HALF: f32 = 58.;

/// One scale for all phases. Savings extend left of zero, overruns right.
fn bar(delta: i64, max: u64, color: Hsla, t: &FleetTheme) -> Div {
    let width = HALF * delta.unsigned_abs() as f32 / max.max(1) as f32;
    let half = |left| {
        div()
            .flex()
            .w(px(HALF))
            .h(px(5.))
            .bg(t.track_subtle)
            .when(left, |el| el.justify_end())
            .when(delta != 0 && (delta < 0) == left, |track| {
                track.child(div().w(px(width.max(1.))).h_full().bg(color))
            })
    };
    div()
        .flex()
        .items_center()
        .child(half(true))
        .child(div().w(px(1.)).h(px(11.)).bg(t.border_strong))
        .child(half(false))
}

pub(super) fn card_for_job(
    job: &JobTiming,
    result: &ForecastResult,
    l: Language,
    t: &FleetTheme,
) -> Stateful<Div> {
    let scale = result
        .phases
        .iter()
        .map(|p| p.delta_ms.unsigned_abs())
        .max()
        .unwrap_or(0);
    let title = L10n::pick(l, "Прогноз и результат", "Forecast and result");
    let delta = result.delta_ms;
    let total_ink = ink(delta, true, t);
    let header = row()
        .child(heading(t, title))
        .child(name(format!("{} · {}", job.host, job.job_id)))
        .child(
            heading(t, badge(delta, result.delta_pct, l))
                .text_color(total_ink.fg)
                .bg(total_ink.bg)
                .rounded(px(6.))
                .px(px(8.))
                .py(px(3.)),
        );
    let columns = |label: &'static str, forecast: String, actual: String, graph: Div, diff: Div| {
        row()
            .child(name(label))
            .child(cell(106., forecast))
            .child(cell(106., actual))
            .child(graph.w(px(2. * HALF + 1.)))
            .child(diff.w(px(114.)).text_right())
    };
    let labels = columns(
        L10n::pick(l, "Этап", "Phase"),
        L10n::pick(l, "Прогноз", "Forecast").into(),
        L10n::pick(l, "Факт", "Actual").into(),
        div(),
        div().child(L10n::pick(l, "Факт − прогноз", "Actual − forecast")),
    )
    .text_size(px(11.))
    .text_color(t.text_muted);
    let rows = result.phases.iter().map(|phase| {
        let tone = ink(phase.delta_ms, phase.phase == ForecastPhase::Worker, t);
        columns(
            phase_name(phase.phase, l),
            duration(phase.estimated_ms, l),
            duration(phase.actual_ms, l),
            bar(phase.delta_ms, scale, tone.bar, t),
            div().child(signed(phase.delta_ms, l)).text_color(tone.fg),
        )
    });
    let total = columns(
        L10n::pick(l, "Сумма этапов", "Phase sum"),
        duration(result.estimate.total_ms, l),
        duration(result.actual_ms, l),
        div(),
        div().child(signed(delta, l)).text_color(total_ink.fg),
    )
    .border_t_1()
    .border_color(t.border)
    .pt(px(4.))
    .font_weight(FontWeight::SEMIBOLD)
    .text_color(t.text);
    let mut notes = row().justify_between();
    if let Some(peak) = result.largest_overrun {
        let label = L10n::pick(l, "Наибольшее превышение", "Largest overrun");
        let phase = phase_name(peak.phase, l);
        notes = notes.child(
            div()
                .text_color(t.orange.fg)
                .child(format!("{label} · {phase} {}", signed(peak.delta_ms, l))),
        );
    }
    let pull = L10n::pick(l, "Скачивание вне расчёта", "Download excluded");
    let download = match job.pull_ms {
        Some(ms) => format!("{pull} · {}", duration(ms, l)),
        None => pull.into(),
    };
    let n = result.estimate.samples;
    let scope = match l {
        Language::Ru => format!(
            "Прогноз — медиана сумм этапов. Запусков в выборке — {n}. Время на машине включает подготовку."
        ),
        Language::En => format!(
            "The forecast is the median phase sum across {n} runs. Time on the worker includes setup."
        ),
    };
    card(t)
        .id("forecast-result")
        .debug_selector(|| "forecast-result".into())
        .gap(px(4.))
        .line_height(px(16.))
        .py(px(10.))
        .child(header)
        .child(labels)
        .children(rows)
        .child(total)
        .child(notes.child(note(t, download)))
        .child(note(t, scope))
}

#[cfg(test)]
mod tests {
    use super::{FleetTheme, Language, badge, ink, percentage, signed};

    #[test]
    fn one_second_in_either_direction_stays_neutral_without_a_percentage() {
        for theme in [FleetTheme::light(), FleetTheme::dark()] {
            for delta in [-1000, -1, 0, 1, 1000] {
                assert_eq!(ink(delta, true, &theme).fg, theme.neutral.fg);
                assert_eq!(ink(delta, true, &theme).bar, theme.neutral.bar);
                for l in [Language::En, Language::Ru] {
                    assert_eq!(badge(delta, delta as f64 / 14., l), signed(delta, l));
                }
            }
            assert_eq!(ink(3, false, &theme).fg, theme.orange.fg);
            assert_eq!(ink(-1001, true, &theme).fg, theme.green.fg);
            assert_eq!(ink(1001, true, &theme).fg, theme.orange.fg);
        }
        assert_eq!(badge(6_320, 6.449, Language::Ru), "+6,32 с · +6,4 %");
        assert_eq!(badge(6_320, 6.449, Language::En), "+6.32 s · +6.4%");
    }

    #[test]
    fn signed_differences_and_percentages_preserve_direction_and_precision() {
        assert_eq!(signed(6_320, Language::Ru), "+6,32 с");
        assert_eq!(signed(-50, Language::En), "−50 ms");
        assert_eq!(signed(0, Language::En), "0 s");
        assert_eq!(percentage(6.449, Language::Ru), "+6,4 %");
        assert_eq!(percentage(-6.449, Language::En), "−6.4%");
        assert_eq!(percentage(0., Language::En), "0%");
        assert_eq!(percentage(0.001, Language::Ru), "<0,1 %");
    }
}
