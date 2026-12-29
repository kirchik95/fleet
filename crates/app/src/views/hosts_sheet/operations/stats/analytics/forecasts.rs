use super::super::*;
use crate::views::{duration, number};
use fleet_core::monitor::daemon::statistics::{ForecastAccuracy, PickComparison};

fn header(title: &'static str, detail: String, t: &FleetTheme) -> Div {
    row()
        .justify_between()
        .flex_wrap()
        .child(heading(t, title))
        .child(note(t, detail))
}

fn explanation(t: &FleetTheme, first: &'static str, second: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .child(note(t, first))
        .child(note(t, second))
}

fn metric(
    id: &'static str,
    label: &'static str,
    value: String,
    color: Hsla,
    t: &FleetTheme,
) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .aria_label(format!("{label} · {value}"))
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(note(t, label))
        .child(
            div()
                .text_size(px(16.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color)
                .child(value),
        )
}

fn coverage(count: u64, total: u64, l: Language) -> String {
    // Keep an imperfect match distinguishable from 100%, even after rounding.
    let tenths = (u128::from(count) * 1000 + u128::from(total) / 2) / u128::from(total);
    let pct = match tenths {
        0 if count > 0 => "<0.1".into(),
        1000 if count < total => ">99.9".into(),
        n if n % 10 == 0 => (n / 10).to_string(),
        n => format!("{}.{}", n / 10, n % 10),
    };
    let value = number(l, pct);
    match l {
        Language::Ru => format!("{value} % · {count} из {total}"),
        Language::En => format!("{value}% · {count} of {total}"),
    }
}

pub(super) fn accuracy(
    data: Option<&ForecastAccuracy>,
    l: Language,
    t: &FleetTheme,
) -> Stateful<Div> {
    let title = L10n::pick(l, "Точность прогноза", "Forecast accuracy");
    let Some(a) = data.filter(|a| a.samples > 0) else {
        return card(t)
            .id("accuracy-empty")
            .debug_selector(|| "accuracy-empty".into())
            .gap(px(5.))
            .child(heading(t, title))
            .child(note(t, L10n::pick(l,
                "За этот период нет успешных запусков с сохранённым прогнозом и полными замерами.",
                "No successful runs with a saved forecast and complete timings in this period.",
            )));
    };
    let sample = format!(
        "{} · {}",
        L10n::pick(
            l,
            "Успешные запуски с прогнозом",
            "Successful runs with a forecast"
        ),
        a.samples
    );
    let values = row()
        .items_start()
        .child(metric(
            "accuracy-range",
            L10n::pick(l, "В диапазоне прогноза", "Within forecast range"),
            coverage(a.within_range, a.samples, l),
            t.blue.fg,
            t,
        ))
        .child(metric(
            "accuracy-median",
            L10n::pick(l, "Медиана абсолютной ошибки", "Median absolute error"),
            duration(a.median_abs_error_ms, l),
            t.text,
            t,
        ))
        .child(metric(
            "accuracy-large",
            L10n::pick(l, "Большие ошибки", "Large errors"),
            a.large_errors.to_string(),
            if a.large_errors > 0 {
                t.orange.fg
            } else {
                t.text
            },
            t,
        ));
    let range = L10n::pick(
        l,
        "Допуск на границах диапазона — 1 с. Ошибку считаем без учёта знака.",
        "The range extends 1 s at each end. Error is the difference in either direction.",
    );
    let large = L10n::pick(
        l,
        "При большой ошибке результат вне диапазона, а отклонение от прогноза — не менее 5 с и 20 %.",
        "A large error falls outside that range and differs from the forecast by at least 5 s and 20%.",
    );
    card(t)
        .id("forecast-accuracy")
        .debug_selector(|| "forecast-accuracy".into())
        .gap(px(6.))
        .child(header(title, sample, t))
        .child(values)
        .child(explanation(t, range, large))
}

fn signed(delta: i64, l: Language) -> String {
    let sign = match delta.cmp(&0) {
        std::cmp::Ordering::Less => "−",
        std::cmp::Ordering::Equal => "",
        std::cmp::Ordering::Greater => "+",
    };
    format!("{sign}{}", duration(delta.unsigned_abs(), l))
}

pub(super) fn comparison(
    data: Option<&PickComparison>,
    l: Language,
    t: &FleetTheme,
) -> Option<Stateful<Div>> {
    let a = data.filter(|a| a.samples > 0)?;
    let ties = a
        .samples
        .checked_sub(a.auto_faster)?
        .checked_sub(a.recommended_faster)?;
    let title = L10n::pick(l, "«Авто» и «По рекомендации»", "Auto and Recommended");
    let sample = format!(
        "{} · {}",
        L10n::pick(l, "Пары запусков", "Run pairs"),
        a.samples
    );
    let values = row()
        .items_start()
        .child(metric(
            "picks-auto",
            L10n::pick(l, "«Авто» быстрее", "Auto faster"),
            a.auto_faster.to_string(),
            t.blue.fg,
            t,
        ))
        .child(metric(
            "picks-tie",
            L10n::pick(l, "Разница ≤ 1 с", "Within 1 s"),
            ties.to_string(),
            t.text_secondary,
            t,
        ))
        .child(metric(
            "picks-recommended",
            L10n::pick(l, "По рекомендации быстрее", "Recommended faster"),
            a.recommended_faster.to_string(),
            t.green.fg,
            t,
        ))
        .child(metric(
            "picks-median",
            L10n::pick(l, "Медиана разницы", "Median difference"),
            signed(a.median_delta_ms, l),
            t.text,
            t,
        ));
    let bar = div()
        .flex()
        .w_full()
        .h(px(5.))
        .rounded_full()
        .overflow_hidden()
        .children(
            [
                (a.auto_faster, t.blue.bar),
                (ties, t.neutral.bar),
                (a.recommended_faster, t.green.bar),
            ]
            .into_iter()
            .map(|(count, color)| {
                div()
                    .bg(color)
                    .h_full()
                    .w(relative(count as f32 / a.samples as f32))
            }),
        );
    let pair = L10n::pick(
        l,
        "Пара — два запуска одной задачи на разных машинах с интервалом до 24 ч.",
        "Each pair compares the same job on two workers, started within 24 hours of each other.",
    );
    let scope = L10n::pick(
        l,
        "Разница — время «Авто» минус время по рекомендации. Наблюдения не доказывают экономию.",
        "Difference is Auto time minus Recommended time. These observations do not prove savings.",
    );
    Some(
        card(t)
            .id("pick-comparison")
            .debug_selector(|| "pick-comparison".into())
            .gap(px(6.))
            .child(header(title, sample, t))
            .child(values)
            .child(bar)
            .child(explanation(t, pair, scope)),
    )
}

#[cfg(test)]
mod tests {
    use super::{Language, coverage, signed};

    #[test]
    fn coverage_preserves_counts_and_distinguishes_near_perfect_results() {
        assert_eq!(coverage(42, 50, Language::Ru), "84 % · 42 из 50");
        assert_eq!(coverage(2, 3, Language::En), "66.7% · 2 of 3");
        assert_eq!(coverage(0, 3, Language::En), "0% · 0 of 3");
        assert_eq!(coverage(3, 3, Language::Ru), "100 % · 3 из 3");
        assert!(coverage(9999, 10000, Language::En).starts_with(">99.9%"));
        assert!(coverage(1, 10000, Language::Ru).starts_with("<0,1 %"));
    }

    #[test]
    fn signed_median_keeps_milliseconds_even_inside_the_tie_interval() {
        assert_eq!(signed(3_400, Language::Ru), "+3,4 с");
        assert_eq!(signed(-1_035, Language::En), "−1.035 s");
        assert_eq!(signed(430, Language::En), "+430 ms");
        assert_eq!(signed(0, Language::Ru), "0 с");
    }
}
