use crate::controller::{AppEvent, DockTab, FleetController};
use crate::theme::{FleetTheme, MONO_FONT};
use fleet_core::L10n;
use gpui_kit::*;

const VISIBLE_LINES: usize = 40;

pub(super) struct LiveLog {
    controller: Entity<FleetController>,
    _subscription: Subscription,
}

impl LiveLog {
    pub(super) fn new(controller: Entity<FleetController>, cx: &mut Context<Self>) -> Self {
        // Stream updates only invalidate this view, not the dashboard or popover.
        let subscription = cx.subscribe(&controller, |_, source, event: &AppEvent, cx| {
            let ctrl = source.read(cx);
            if matches!(event, AppEvent::LogUpdated)
                && ctrl.dock_shown()
                && ctrl.dock_tab == DockTab::LiveLog
            {
                cx.notify();
            }
        });
        Self {
            controller,
            _subscription: subscription,
        }
    }
}

impl Render for LiveLog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ctrl = self.controller.read(cx);
        let theme = FleetTheme::dark();
        let lang = ctrl.language;
        let lines = visible_tail(&ctrl.log.text);
        if lines.trim().is_empty() {
            return div()
                .text_size(px(11.5))
                .font_family(MONO_FONT)
                .text_color(theme.text_muted)
                .child(if ctrl.log.streaming() {
                    L10n::pick(
                        lang,
                        "Задача выполняется. Ожидание вывода…",
                        "The job is running. Waiting for output…",
                    )
                } else if ctrl.log.loading {
                    L10n::pick(lang, "Загрузка журнала…", "Loading log…")
                } else {
                    L10n::pick(
                        lang,
                        "Журнал пуст. Выберите задачу на вкладке «История».",
                        "No log output. Pick a job in History to view its log.",
                    )
                });
        }

        let mut body = div().flex().flex_col().gap(px(2.0));
        let mut rows = lines.lines().peekable();
        while let Some(line) = rows.next() {
            let color = if is_error_line(line) {
                theme.orange.fg
            } else if line.ends_with("ok") {
                theme.green.fg
            } else if rows.peek().is_none() {
                theme.text
            } else {
                theme.text_secondary
            };
            body = body.child(
                div()
                    .font_family(MONO_FONT)
                    .text_size(px(12.5))
                    .line_height(px(17.0))
                    .text_color(color)
                    .child(line.to_owned()),
            );
        }
        body
    }
}

// Borrow the tail, including an incomplete final line. A final LF terminates
// the last line instead of creating an extra empty row.
fn visible_tail(text: &str) -> &str {
    let end = text.strip_suffix('\n').unwrap_or(text);
    match end.rmatch_indices('\n').nth(VISIBLE_LINES - 1) {
        Some((offset, _)) => &text[offset + 1..],
        None => text,
    }
}

/// Test summaries name their errors even if there are none, for example `0 failed`.
fn is_error_line(line: &str) -> bool {
    let bytes = line.as_bytes();
    ["error", "fail"].iter().any(|word| {
        bytes
            .windows(word.len())
            .enumerate()
            .any(|(at, s)| s.eq_ignore_ascii_case(word.as_bytes()) && reports_error(bytes, at))
    })
}

fn reports_error(line: &[u8], at: usize) -> bool {
    let (before, word) = line.split_at(at);
    // The word is the end of a name such as `thiserror`. `TypeError` still counts.
    if word[0].is_ascii_lowercase() && before.last().is_some_and(u8::is_ascii_lowercase) {
        return false;
    }
    let before = before.trim_ascii_end();
    let from = before
        .iter()
        .rposition(|b| !b.is_ascii_alphanumeric() && *b != b'.')
        .map_or(0, |i| i + 1);
    let quantity = &before[from..];
    // `Attempt 0 failed` names an attempt. `12 passed; 0 failed` counts.
    let numbered = word.len() >= 6
        && word[..6].eq_ignore_ascii_case(b"failed")
        && before[..from]
            .trim_ascii_end()
            .last()
            .is_some_and(u8::is_ascii_alphanumeric);
    if quantity == b"0" && !numbered
        || quantity.eq_ignore_ascii_case(b"no")
        || quantity.eq_ignore_ascii_case(b"without")
    {
        return false;
    }
    // `Failures: 0` and `errors=0`.
    let end = word.iter().position(|b| !b.is_ascii_alphabetic());
    let count = match end.map(|i| &word[i..]) {
        Some([b':' | b'=', rest @ ..]) => rest.trim_ascii_start(),
        _ => return true,
    };
    let digits = count.iter().take_while(|b| b.is_ascii_digit()).count();
    // Only a summary: `error: 0 matches` is the text of an error.
    let ends = matches!(count.get(digits), None | Some(b',' | b';' | b')'));
    !(ends && digits > 0 && count[..digits].iter().all(|b| *b == b'0'))
}

#[cfg(test)]
mod tests {
    use super::{VISIBLE_LINES, is_error_line, visible_tail};
    #[test]
    fn handles_trailing_newlines_and_partial_utf8_lines() {
        let complete = "строка\r\n".repeat(VISIBLE_LINES);
        assert_eq!(visible_tail(""), "");
        assert_eq!(visible_tail(&complete), complete);
        assert_eq!(visible_tail(&format!("old\n{complete}")), complete);
        let partial = format!("{complete}ещё");
        assert_eq!(visible_tail(&partial).lines().count(), VISIBLE_LINES);
        assert_eq!(visible_tail(&partial).lines().last(), Some("ещё"));
    }

    #[test]
    fn highlights_keywords_without_converting_the_whole_line() {
        assert!(is_error_line("Ошибки: eRRoR 1"));
        assert!(is_error_line("tests FAILED"));
        assert!(!is_error_line("выполнено"));
    }

    #[test]
    fn a_count_of_zero_is_not_an_error() {
        for line in [
            "test result: ok. 12 passed; 0 failed; 0 ignored",
            "120 examples, 0 failures",
            "Tests run: 12, Failures: 0, Errors: 0, Skipped: 0",
            "errors=0",
            "Tests: 0 failed, 12 passed",
            "ok | 12 passed | 0 failed (3s)",
            "Found 0 errors.",
            "No errors found",
            "finished without errors",
            "Compiling thiserror v2.0",
        ] {
            assert!(!is_error_line(line), "{line}");
        }
        for line in [
            "test result: FAILED. 11 passed; 1 failed; 0 ignored",
            "120 examples, 10 failures",
            "Tests run: 12, Failures: 1, Errors: 0",
            "Failures: 0.5% of requests",
            "0 warnings, 1 error",
            "error: 0 matches for the pattern",
            "TypeError: x is not a function",
            "java.lang.AssertionError",
            "exit code 2, build failed",
            "Attempt 0 failed: timeout",
            "shard 0 failed",
            "error",
            "error:",
        ] {
            assert!(is_error_line(line), "{line}");
        }
    }
}
