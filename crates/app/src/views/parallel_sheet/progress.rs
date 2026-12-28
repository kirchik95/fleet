use crate::controller::FleetController;
use crate::theme::FleetTheme;
use crate::views::design;
use fleet_core::{L10n, Language, ParallelState, ParallelTarget};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::*;

#[derive(Default)]
pub(super) struct Progress {
    total: usize,
    passed: usize,
    running: usize,
    submitted: usize,
    failed: usize,
    interrupted: usize,
    rejected: usize,
    pub unknown: usize,
}

impl Progress {
    pub(super) fn from_rows(rows: &[ParallelTarget]) -> Self {
        let mut p = Self {
            total: rows.len(),
            ..Self::default()
        };
        for row in rows {
            match row.state {
                ParallelState::Passed => p.passed += 1,
                ParallelState::Running => p.running += 1,
                ParallelState::Submitted => p.submitted += 1,
                ParallelState::Failed(_) => p.failed += 1,
                ParallelState::Interrupted => p.interrupted += 1,
                ParallelState::Rejected => p.rejected += 1,
                ParallelState::Unknown | ParallelState::Planned => p.unknown += 1,
            }
        }
        p
    }

    fn finished(&self) -> usize {
        self.passed + self.failed + self.interrupted
    }

    fn caption(&self, lang: Language) -> String {
        match lang {
            Language::Ru => format!("Завершено {} из {}", self.finished(), self.total),
            Language::En => format!("{} of {} finished", self.finished(), self.total),
        }
    }

    fn totals(&self, lang: Language) -> String {
        [
            (L10n::pick(lang, "Успешно", "Passed"), self.passed),
            (L10n::pick(lang, "В работе", "Running"), self.running),
            (L10n::pick(lang, "Отправлено", "Submitted"), self.submitted),
            (L10n::pick(lang, "Ошибки", "Failed"), self.failed),
            (
                L10n::pick(lang, "Прервано", "Interrupted"),
                self.interrupted,
            ),
            (
                L10n::pick(lang, "Не запущено", "Not started"),
                self.rejected,
            ),
            (L10n::pick(lang, "Неизвестно", "Unknown"), self.unknown),
        ]
        .into_iter()
        .filter(|(_, n)| *n > 0)
        .map(|(label, n)| format!("{label} {n}"))
        .collect::<Vec<_>>()
        .join("  ·  ")
    }

    pub(super) fn summary(&self, lang: Language, theme: &FleetTheme) -> Div {
        let segment = |n: usize, color: Hsla| {
            div()
                .h_full()
                .bg(color)
                .w(relative(n as f32 / self.total.max(1) as f32))
        };
        div()
            .flex()
            .flex_col()
            .gap(px(7.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .justify_between()
                    .child(design::label(self.caption(lang), theme).flex_shrink_0())
                    .child(design::hint(self.totals(lang), theme).min_w_0()),
            )
            .child(
                div()
                    .id("parallel-progress")
                    .debug_selector(|| "parallel-progress".into())
                    .flex()
                    .h(px(5.))
                    .rounded_full()
                    .bg(theme.track_bg)
                    .overflow_hidden()
                    .child(segment(self.passed, theme.green.bar))
                    .child(segment(self.failed + self.interrupted, theme.orange.bar)),
            )
    }
}

pub(in crate::views) fn badge(ctrl: &FleetController, theme: &FleetTheme) -> Option<Stateful<Div>> {
    if ctrl.parallel.rows.is_empty() || ctrl.parallel.busy {
        return None;
    }
    let p = Progress::from_rows(&ctrl.parallel.rows);
    let palette = if p.failed + p.interrupted + p.rejected > 0 {
        theme.orange
    } else if p.passed == p.total {
        theme.green
    } else if p.unknown > 0 || !ctrl.job_readings_current() {
        theme.neutral
    } else {
        theme.amber
    };
    let lang = ctrl.language;
    let tip = format!("{}  ·  {}", p.caption(lang), p.totals(lang));
    Some(
        div()
            .id("tests-progress")
            .debug_selector(|| "tests-progress".into())
            .rounded(px(5.))
            .bg(palette.bg)
            .text_color(palette.fg)
            .px(px(5.))
            .py(px(1.))
            .text_size(px(11.))
            .line_height(px(12.))
            .child(format!("{}/{}", p.finished(), p.total))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)),
    )
}

#[cfg(test)]
mod tests {
    use super::Progress;
    use fleet_core::{Language, ParallelState::*, ParallelTarget};

    #[test]
    fn only_observed_outcomes_fill_the_bar_and_retry_replaces_the_old_result() {
        let mut rows = [
            Passed,
            Failed(1),
            Interrupted,
            Submitted,
            Running,
            Rejected,
            Unknown,
        ]
        .into_iter()
        .map(|state| ParallelTarget {
            state,
            target: String::new(),
            host: String::new(),
            job_id: None,
            error: None,
        })
        .collect::<Vec<_>>();
        let p = Progress::from_rows(&rows);
        assert_eq!(p.caption(Language::Ru), "Завершено 3 из 7");
        assert_eq!(p.caption(Language::En), "3 of 7 finished");
        assert_eq!(
            p.totals(Language::En),
            "Passed 1  ·  Running 1  ·  Submitted 1  ·  Failed 1  ·  Interrupted 1  ·  Not started 1  ·  Unknown 1"
        );
        rows[1].state = Submitted;
        let retry = Progress::from_rows(&rows);
        assert_eq!(retry.finished(), 2);
        assert_eq!(retry.failed, 0);
        assert_eq!(retry.submitted, 2);
    }
}
