use super::*;

/// The daemon alone can match a unique launch to its result. A recorded pull
/// extends that estimate. Keep the two endpoints separate for both workers.
fn totals(job: &JobTiming) -> (Option<u64>, Option<u64>) {
    match (job.observed_total_ms, job.pull_ms) {
        (Some(total), Some(pull)) => match total.checked_sub(pull) {
            Some(end) => (Some(end), Some(total)),
            None => (None, None),
        },
        (end, None) => (end, None),
        (None, Some(_)) => (None, None),
    }
}

fn difference(a: Option<u64>, b: Option<u64>, l: Language) -> String {
    let Some((a, b)) = a.zip(b) else {
        return "—".into();
    };
    let sign = match b.cmp(&a) {
        std::cmp::Ordering::Less => "−",
        std::cmp::Ordering::Equal => "",
        std::cmp::Ordering::Greater => "+",
    };
    format!("{sign}{}", duration(b.abs_diff(a), l))
}

pub(super) fn result(a: &JobTiming, b: &JobTiming, l: Language, t: &FleetTheme) -> Div {
    const WIDTH: f32 = 125.;
    let [(end_a, full_a), (end_b, full_b)] = [a, b].map(totals);
    let value = |ms: Option<u64>| ms.map_or_else(|| "—".into(), |ms| duration(ms, l));
    let line = |label: &'static str, left, right| {
        row()
            .child(name(label))
            .child(cell(WIDTH, value(left)))
            .child(cell(WIDTH, value(right)))
            .child(cell(WIDTH, difference(left, right, l)).text_color(t.blue.fg))
    };
    let phases = [
        (
            L10n::pick(l, "Выбор машины", "Worker selection"),
            a.select_ms,
            b.select_ms,
        ),
        (
            L10n::pick(l, "Ожидание в очереди", "Queue wait"),
            a.wait_ms,
            b.wait_ms,
        ),
        (L10n::pick(l, "Синхронизация", "Sync"), a.sync_ms, b.sync_ms),
        (
            L10n::pick(l, "Отправка", "Submission"),
            a.submit_ms,
            b.submit_ms,
        ),
        (
            L10n::pick(l, "Выполнение с подготовкой", "Execution including setup"),
            a.duration_s.and_then(|s| s.checked_mul(1_000)),
            b.duration_s.and_then(|s| s.checked_mul(1_000)),
        ),
        (
            L10n::pick(l, "Первое скачивание", "First download"),
            a.pull_ms,
            b.pull_ms,
        ),
    ];
    let totals = [
        (
            L10n::pick(l, "До конца выполнения", "Through execution"),
            end_a,
            end_b,
        ),
        (
            L10n::pick(l, "С первым скачиванием", "Including first download"),
            full_a,
            full_b,
        ),
    ];
    card(t)
        .gap(px(4.))
        .when(a.submit_details.is_some() || b.submit_details.is_some(), |card| {
            card.line_height(px(16.)).gap(px(2.)).py(px(9.))
        })
        .child(
            row()
                .text_color(t.text)
                .font_weight(FontWeight::SEMIBOLD)
                .pb(px(4.))
                .child(heading(t, L10n::pick(l, "От заявки до результата", "From request to result")).flex_1())
                .child(cell(WIDTH, format!("A · {}", a.host)).truncate())
                .child(cell(WIDTH, format!("B · {}", b.host)).truncate())
                .child(cell(WIDTH, "B − A")),
        )
        .children(phases.into_iter().map(|(label, a, b)| line(label, a, b)))
        .child(
            div()
                .id("comparison-totals")
                .debug_selector(|| "comparison-totals".into())
                .flex()
                .flex_col()
                .gap(px(4.))
                .mt(px(2.))
                .pt(px(6.))
                .border_t_1()
                .border_color(t.border)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text)
                .children(totals.into_iter().map(|(label, a, b)| line(label, a, b))),
        )
        .child(note(t, L10n::pick(l,
            "Fleet суммирует этапы. Отправка и выполнение могут пересекаться. Пауза до скачивания не входит.",
            "Fleet adds the phases. Submission and execution may overlap. The gap before download is excluded.",
        )).pt(px(3.)))
        .child(note(t, if end_a.is_none() || end_b.is_none() {
            L10n::pick(l,
                "Прочерк означает, что данных нет. Для суммы нужен один запуск с --sync и один успешный результат за период.",
                "A dash means data is unavailable. Totals need one synced launch and one successful result within the period.",
            )
        } else {
            L10n::pick(l,
                "Fleet учитывает только первое подтверждённое скачивание. Прочерк означает, что данных нет.",
                "Fleet counts only the first verified download. A dash means no data.",
            )
        }))
}

#[cfg(test)]
mod tests {
    use super::{JobTiming, Language, difference, totals};

    #[test]
    fn only_compare_equal_intervals_and_keep_measured_zeroes() {
        let mut job = JobTiming {
            observed_total_ms: Some(11_500),
            pull_ms: Some(500),
            ..Default::default()
        };
        let (end_a, full_a) = totals(&job);
        assert_eq!((end_a, full_a), (Some(11_000), Some(11_500)));
        job.pull_ms = None;
        let (end_b, full_b) = totals(&job);
        assert_eq!((end_b, full_b), (Some(11_500), None));
        assert_eq!(difference(end_a, end_b, Language::En), "+500 ms");
        assert_eq!(difference(full_a, full_b, Language::Ru), "—");
        job.pull_ms = Some(0);
        assert_eq!(totals(&job), (Some(11_500), Some(11_500)));
        assert_eq!(difference(full_a, totals(&job).1, Language::Ru), "0 с");
        assert_eq!(
            difference(Some(11_500), Some(10_000), Language::Ru),
            "−1,5 с"
        );
    }

    #[test]
    fn missing_or_ambiguous_totals_are_never_reconstructed_from_phases() {
        let mut job = JobTiming {
            select_ms: Some(20),
            wait_ms: Some(0),
            sync_ms: Some(10),
            submit_ms: Some(100),
            duration_s: Some(4),
            exit_code: Some(0),
            pull_ms: Some(200),
            ..Default::default()
        };
        assert_eq!(totals(&job), (None, None));
        job.observed_total_ms = Some(100);
        assert_eq!(totals(&job), (None, None));
        assert_eq!(difference(None, Some(100), Language::En), "—");
    }
}
