use super::MainWindowView;
use crate::theme::{FleetTheme, MONO_FONT};
use crate::views::design::{self, Action};
use fleet_core::L10n;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

impl MainWindowView {
    pub(super) fn queue_list(&self, theme: &FleetTheme, cx: &Context<Self>) -> AnyElement {
        let ctrl = self.controller.read(cx);
        let lang = ctrl.language;
        let state = &ctrl.queue_state;
        let list = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .children(state.failures.iter().rev().map(|failure| {
                let key = failure.key;
                let owner = self.controller.clone();
                let title = failure.title(ctrl);
                let message = failure.message(lang);
                let detail = format!("{title}\n{message}");
                div()
                    .id(("queue-failure", key))
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .gap(px(12.))
                    .py(px(6.))
                    .px(px(8.))
                    .rounded(px(6.))
                    .bg(theme.orange.bg)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                design::label(title, theme)
                                    .text_color(theme.orange.fg)
                                    .truncate(),
                            )
                            .child(design::hint(message, theme).text_color(theme.text)),
                    )
                    .child(
                        design::button(("dismiss-queue-failure", key), Action::Secondary, theme)
                            .debug_selector(move || format!("dismiss-queue-failure-{key}"))
                            .h(px(28.))
                            .px(px(10.))
                            .child(L10n::pick(lang, "Закрыть", "Dismiss"))
                            .on_click(move |_, _, cx| {
                                owner.update(cx, |c, cx| c.dismiss_queue_failure(key, cx))
                            }),
                    )
                    .tooltip(move |window, cx| Tooltip::new(detail.clone()).build(window, cx))
            }));
        if let Some(error) = &state.error {
            let text = L10n::pick(
                lang,
                "Не удалось обновить очередь",
                "Could not refresh queue",
            );
            return list
                .child(design::hint(format!("{text} · {error}"), theme).text_color(theme.orange.fg))
                .into_any_element();
        }
        if ctrl.queue.is_empty() {
            let text = if state.pending > 0 {
                L10n::pick(lang, "Fleet готовит запуск…", "Preparing to launch…")
            } else if state.failures.is_empty() {
                L10n::pick(
                    lang,
                    "Очередь пуста. Чтобы дождаться свободной машины, выберите приоритет в новой задаче.",
                    "The queue is empty. Choose a priority in New task to wait for a free worker.",
                )
            } else {
                return list.into_any_element();
            };
            return list
                .child(design::hint(text, theme).py(px(8.)))
                .into_any_element();
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        list.gap(px(2.))
            .children(ctrl.queue.iter().map(|ticket| {
                let (priority, color) = match ticket.priority.as_str() {
                    "high" => (L10n::pick(lang, "Высокий", "High"), theme.amber),
                    "low" => (L10n::pick(lang, "Низкий", "Low"), theme.green),
                    _ => (L10n::pick(lang, "Обычный", "Normal"), theme.blue),
                };
                let host = if ticket.host == "auto" {
                    L10n::pick(lang, "Авто", "Auto")
                } else {
                    ctrl.title(&ticket.host)
                };
                let label = if ticket.label.is_empty() {
                    &ticket.id
                } else {
                    &ticket.label
                };
                let waiting = ticket.status == "waiting";
                let elapsed = now.saturating_sub(ticket.queued_at);
                let remaining = ticket.timeout_s.saturating_sub(elapsed);
                let detail = format!("{label} · {}\n{host} · {}", ticket.project, ticket.id);
                let id = ticket.id.clone();
                let owner = self.controller.clone();
                let can_cancel = state.cancelling.is_none() && !ctrl.client.is_demo();
                div()
                    .id(format!("ticket-{id}"))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .py(px(4.))
                    .px(px(4.))
                    .rounded(px(6.))
                    .hover(|s| s.bg(theme.surface_hover))
                    .child(
                        div()
                            .w(px(78.))
                            .flex_shrink_0()
                            .flex()
                            .justify_center()
                            .rounded(px(5.))
                            .bg(color.bg)
                            .text_color(color.fg)
                            .text_size(px(12.))
                            .py(px(3.))
                            .child(priority),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(design::label(label.clone(), theme).truncate())
                            .child(
                                design::hint(
                                    if ticket.project.is_empty() || ticket.label.is_empty() {
                                        if ticket.label.is_empty() {
                                            ticket.project.clone()
                                        } else {
                                            ticket.id.clone()
                                        }
                                    } else {
                                        format!("{} · {}", ticket.project, ticket.id)
                                    },
                                    theme,
                                )
                                .truncate(),
                            ),
                    )
                    .child(design::label(host.to_owned(), theme).w(px(96.)).truncate())
                    .map(|el| {
                        if waiting {
                            el.child(
                                div()
                                    .flex_shrink_0()
                                    .font_family(MONO_FONT)
                                    .text_size(px(12.))
                                    .text_color(theme.text_secondary)
                                    .child(format!(
                                        "{} {}:{:02}",
                                        L10n::pick(lang, "ещё", "left"),
                                        remaining / 60,
                                        remaining % 60
                                    )),
                            )
                            .child(
                                design::button(
                                    format!("cancel-{id}"),
                                    if can_cancel {
                                        Action::Secondary
                                    } else {
                                        Action::Disabled
                                    },
                                    theme,
                                )
                                .debug_selector({
                                    let id = id.clone();
                                    move || format!("cancel-{id}")
                                })
                                .h(px(28.))
                                .px(px(10.))
                                .child(if state.cancelling.as_ref() == Some(&id) {
                                    "…"
                                } else {
                                    L10n::pick(lang, "Отменить", "Cancel")
                                })
                                .when(can_cancel, |el| {
                                    el.on_click(move |_, _, cx| {
                                        owner.update(cx, |c, cx| c.cancel_queued(&id, cx))
                                    })
                                }),
                            )
                        } else {
                            el.child(
                                design::hint(L10n::pick(lang, "Запуск…", "Submitting…"), theme)
                                    .text_color(theme.blue.fg),
                            )
                        }
                    })
                    .tooltip(move |window, cx| Tooltip::new(detail.clone()).build(window, cx))
            }))
            .into_any_element()
    }
}
