//! A local request has a target, but does not occupy a worker slot or light up a route.
use crate::{controller::FleetController, theme::FleetTheme};
use fleet_core::{HostStatus, L10n, Language, QueueEntry};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::*;
use std::collections::HashMap;

#[derive(Clone, Copy, Default)]
struct Pending {
    waiting: usize,
    submitting: usize,
}

impl Pending {
    fn total(self) -> usize {
        self.waiting + self.submitting
    }

    fn detail(self, lang: Language) -> String {
        let Self {
            waiting,
            submitting,
        } = self;
        match lang {
            Language::Ru => format!("Ожидание {waiting} · Запуск {submitting}"),
            Language::En => format!("Waiting {waiting} · Submitting {submitting}"),
        }
    }

    fn badge(self, lang: Language, auto: bool) -> String {
        let count = self.total();
        let count = if count > 99 {
            "99+".into()
        } else {
            count.to_string()
        };
        let label = if self.waiting == 0 {
            L10n::pick(lang, "Запуск", "Submitting")
        } else {
            L10n::pick(lang, "Очередь", "Queue")
        };
        if auto {
            format!("{} · {label} {count}", L10n::pick(lang, "Авто", "Auto"))
        } else {
            format!("{label} {count}")
        }
    }
}

#[derive(Default)]
pub(super) struct Load<'a> {
    total: Pending,
    auto: Pending,
    pinned: HashMap<&'a str, Pending>,
}

impl<'a> Load<'a> {
    pub(super) fn new(entries: &'a [QueueEntry]) -> Self {
        let mut load = Self::default();
        for entry in entries {
            let target = if entry.host == "auto" {
                &mut load.auto
            } else {
                load.pinned.entry(&entry.host).or_default()
            };
            match entry.status.as_str() {
                "waiting" => {
                    target.waiting += 1;
                    load.total.waiting += 1;
                }
                "submitting" => {
                    target.submitting += 1;
                    load.total.submitting += 1;
                }
                _ => {}
            }
        }
        load
    }

    pub(super) fn badge(
        &self,
        host: Option<&HostStatus>,
        owner: &Entity<FleetController>,
        lang: Language,
        theme: &FleetTheme,
        text_scale: f32,
    ) -> Option<Stateful<Div>> {
        let (target, count) = match host {
            Some(h) => (h.title(), *self.pinned.get(h.name.as_str())?),
            None => (
                L10n::pick(lang, "Автовыбор машины", "Automatic selection"),
                self.auto,
            ),
        };
        if count.total() == 0 {
            return None;
        }
        let id = format!("map-queue-{}", host.map_or("auto", |h| h.name.as_str()));
        let hint = format!("{target}\n{}", count.detail(lang));
        let owner = owner.clone();
        Some(
            div()
                .id(id.clone())
                .debug_selector(move || id)
                .flex_shrink_0()
                .px(px(5.))
                .rounded(px(5.))
                .bg(theme.blue.bg)
                .text_color(theme.blue.fg)
                .text_size(px((11. * text_scale).max(10.)))
                .line_height(px((17. * text_scale).max(14.)))
                .font_weight(FontWeight::MEDIUM)
                .child(count.badge(lang, host.is_none()))
                .cursor_pointer()
                .hover(|s| s.bg(theme.blue.border))
                .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    owner.update(cx, |c, cx| c.open_queue(cx));
                }),
        )
    }

    pub(super) fn summary(
        &self,
        owner: &Entity<FleetController>,
        lang: Language,
        theme: &FleetTheme,
    ) -> Option<Stateful<Div>> {
        let n = self.total.total();
        if n == 0 {
            return None;
        }
        let title = L10n::pick(lang, "Очередь", "Queue");
        let owner = owner.clone();
        Some(
            div()
                .id("map-open-queue")
                .debug_selector(|| "map-open-queue".into())
                .flex()
                .flex_col()
                .items_end()
                .min_w_0()
                .cursor_pointer()
                .text_color(theme.blue.fg)
                .text_size(px(14.))
                .child(format!("{title} {n} ↗"))
                .child(
                    div()
                        .max_w_full()
                        .truncate()
                        .text_size(px(12.))
                        .font_weight(FontWeight::NORMAL)
                        .text_color(theme.text_secondary)
                        .child(self.total.detail(lang)),
                )
                .on_click(move |_, _, cx| owner.update(cx, |c, cx| c.open_queue(cx))),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Language, Load, Pending, QueueEntry};

    #[test]
    fn auto_requests_never_count_towards_a_specific_worker() {
        let entry = |host: &str, status: &str| QueueEntry {
            host: host.into(),
            status: status.into(),
            id: String::new(),
            project: String::new(),
            label: String::new(),
            priority: "normal".into(),
            queued_at: 0,
            timeout_s: 30,
        };
        let queue = [
            entry("auto", "waiting"),
            entry("auto", "submitting"),
            entry("one", "waiting"),
            entry("one", "waiting"),
            entry("two", "submitting"),
            entry("old", "cancelled"),
        ];
        let load = Load::new(&queue);
        assert_eq!(load.total.detail(Language::En), "Waiting 3 · Submitting 2");
        assert_eq!(load.auto.detail(Language::Ru), "Ожидание 1 · Запуск 1");
        assert_eq!(load.auto.badge(Language::Ru, true), "Авто · Очередь 2");
        assert_eq!(load.pinned["one"].badge(Language::Ru, false), "Очередь 2");
        assert_eq!(
            load.pinned["two"].badge(Language::En, false),
            "Submitting 1"
        );
        assert!(!load.pinned.contains_key("auto"));
        assert_eq!(Load::new(&[]).total.total(), 0);
    }

    #[test]
    fn small_map_badges_bound_the_width_but_keep_the_exact_counts_in_the_hint() {
        let count = Pending {
            waiting: 120,
            submitting: 3,
        };
        assert_eq!(count.badge(Language::En, true), "Auto · Queue 99+");
        assert_eq!(count.detail(Language::Ru), "Ожидание 120 · Запуск 3");
    }
}
