use super::MainWindowView;
use crate::theme::{FleetTheme, MONO_FONT};
use fleet_core::test_summary::TestSummary;
use fleet_core::{L10n, Language};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

impl MainWindowView {
    pub(super) fn render_test_results(
        &self,
        tests: &TestSummary,
        theme: &FleetTheme,
        cx: &Context<Self>,
    ) -> Div {
        let ctrl = self.controller.read(cx);
        let lang = ctrl.language;
        let focus = ctrl.log.focus.as_ref().map(|f| f.index);
        let [passed, failed, skipped] = L10n::test_counts(lang, tests);
        let label = |text: String, color| div().flex_shrink_0().text_color(color).child(text);
        let counts = div()
            .id("test-results")
            .min_w_0()
            .flex_1()
            .h_full()
            .overflow_scroll()
            .flex()
            .items_center()
            .gap(px(14.))
            .when(tests.no_tests, |row| {
                row.child(label(L10n::no_tests(lang).into(), theme.amber.fg))
            })
            .when(tests.passed > 0 || tests.failed > 0, |row| {
                row.child(label(L10n::pick(lang, "Тесты", "Tests").into(), theme.text))
                    .child(label(
                        passed,
                        if tests.passed > 0 {
                            theme.green.fg
                        } else {
                            theme.text_secondary
                        },
                    ))
                    .child(label(
                        failed,
                        if tests.failed > 0 {
                            theme.orange.fg
                        } else {
                            theme.text_secondary
                        },
                    ))
            })
            .when(tests.measured > 0, |row| {
                row.child(label(
                    L10n::benchmark_count(lang, tests.measured),
                    theme.text,
                ))
            })
            .when(tests.measured == 0 || tests.skipped > 0, |row| {
                row.child(label(skipped, theme.text_secondary))
            })
            .when(tests.filtered_out > 0, |row| {
                let n = tests.filtered_out;
                row.child(label(
                    match lang {
                        Language::Ru => format!("Исключено фильтром {n}"),
                        Language::En => format!("{n} filtered out"),
                    },
                    theme.text_secondary,
                ))
            })
            .children(tests.failures.iter().enumerate().map(|(index, name)| {
                let controller = self.controller.clone();
                let hint = format!(
                    "{} · {name}",
                    L10n::pick(lang, "Найти в журнале", "Show in log")
                );
                div()
                    .id(format!("failed-test-{index}-{name}"))
                    .debug_selector(move || format!("failed-test-{index}"))
                    .flex_shrink_0()
                    .max_w(px(280.))
                    .truncate()
                    .font_family(MONO_FONT)
                    .text_size(px(11.))
                    .text_color(theme.orange.fg)
                    .rounded(px(5.))
                    .bg(theme.orange.bg)
                    .border_1()
                    .border_color(if focus == Some(index) {
                        theme.orange.fg
                    } else {
                        theme.orange.border
                    })
                    .px(px(7.))
                    .py(px(2.))
                    .cursor_pointer()
                    .hover(|el| el.border_color(theme.orange.fg))
                    .child(format!("↳ {name}"))
                    .tooltip(move |window, cx| {
                        Tooltip::new(hint.clone()).max_w(px(420.)).build(window, cx)
                    })
                    .on_click(move |_, _, cx| {
                        controller.update(cx, |c, cx| c.focus_failure(Some(index), cx))
                    })
            }));
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .px(px(16.))
            .gap(px(12.))
            .h(px(34.))
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .border_b_1()
            .border_color(theme.border)
            .child(counts)
            .when(focus.is_some(), |row| {
                let controller = self.controller.clone();
                row.child(
                    div()
                        .id("back-to-log-end")
                        .debug_selector(|| "back-to-log-end".into())
                        .flex_shrink_0()
                        .cursor_pointer()
                        .text_color(theme.accent())
                        .hover(|el| el.text_color(theme.text))
                        .child(L10n::pick(lang, "К концу ↓", "Back to end ↓"))
                        .on_click(move |_, _, cx| {
                            controller.update(cx, |c, cx| c.focus_failure(None, cx))
                        }),
                )
            })
    }
}
