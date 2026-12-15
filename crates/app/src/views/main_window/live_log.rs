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
                .child(if ctrl.log.loading {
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

fn is_error_line(line: &str) -> bool {
    let bytes = line.as_bytes();
    bytes.windows(5).any(|s| s.eq_ignore_ascii_case(b"error"))
        || bytes.windows(4).any(|s| s.eq_ignore_ascii_case(b"fail"))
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
}
