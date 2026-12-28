use super::{MainWindowView, sidebar::free_slots};
use crate::assets::icons;
use crate::theme::FleetTheme;
use crate::views::design;
use fleet_core::{HostStatus, L10n, Language};
use gpui_kit::component::input::Input;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MachineFilter {
    All,
    Available,
    Running,
    Offline,
}

impl MachineFilter {
    pub(super) fn matches(self, host: &HostStatus, query: &str) -> bool {
        let status = match self {
            Self::All => true,
            Self::Available => free_slots(host) > 0,
            Self::Running => host.reachable && host.occupied_slots() > 0,
            Self::Offline => !host.reachable,
        };
        status
            && (query.is_empty()
                || [host.title(), &host.name, &host.short_name, &host.ssh]
                    .iter()
                    .any(|value| value.to_lowercase().contains(query)))
    }
}

pub(super) fn placeholder(lang: Language) -> &'static str {
    L10n::pick(lang, "Имя, код или SSH", "Name, code or SSH")
}

impl MainWindowView {
    pub(super) fn machine_filters(
        &self,
        theme: &FleetTheme,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        use MachineFilter::*;
        let lang = self.controller.read(cx).language;
        let search = self.machine_search.read(cx);
        let focused = search.focus_handle(cx).is_focused(window);
        let options = [
            (All, L10n::pick(lang, "Все", "All")),
            (Available, L10n::pick(lang, "Есть слот", "Available")),
            (Running, L10n::pick(lang, "В работе", "Running")),
            (Offline, L10n::pick(lang, "Нет связи", "Offline")),
        ];
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(7.))
            .mb(px(10.))
            .child(
                div()
                    .id("machine-search")
                    .h(px(34.))
                    .flex()
                    .items_center()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(if focused {
                        theme.amber.fg
                    } else {
                        theme.border_strong
                    })
                    .bg(theme.surface)
                    .px(px(9.))
                    .gap(px(7.))
                    .child(
                        svg()
                            .path(icons::SEARCH)
                            .size(px(15.))
                            .text_color(theme.text_secondary),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.machine_search)
                                .aria_label(L10n::pick(lang, "Найти машину", "Find machine"))
                                .appearance(false)
                                .px_0()
                                .py_0()
                                .text_size(px(13.))
                                .line_height(px(18.)),
                        ),
                    )
                    .when(search.value().is_empty(), |row| {
                        row.child(design::hint("⌘F", theme))
                    })
                    .when(!search.value().is_empty(), |row| {
                        row.child(
                            div()
                                .id("clear-machine-search")
                                .role(Role::Button)
                                .aria_label(L10n::pick(lang, "Очистить поиск", "Clear search"))
                                .size(px(20.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(5.))
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.surface_hover))
                                .child(
                                    svg()
                                        .path(icons::CLOSE)
                                        .size(px(12.))
                                        .text_color(theme.text_secondary),
                                )
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.machine_search
                                        .update(cx, |input, cx| input.set_value("", window, cx));
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .children(options.into_iter().map(|(filter, text)| {
                        let active = self.machine_filter == filter;
                        div()
                            .id(("machine-filter", filter as usize))
                            .h(px(27.))
                            .px(px(6.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(7.))
                            .cursor_pointer()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text_secondary)
                            .when(active, |el| {
                                el.bg(theme.amber.bg).text_color(theme.amber.fg)
                            })
                            .when(!active, |el| el.hover(|s| s.bg(theme.surface_hover)))
                            .child(text)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.machine_filter = filter;
                                cx.notify();
                            }))
                    })),
            )
    }

    pub(super) fn no_matches(&self, lang: Language, theme: &FleetTheme, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .items_center()
            .py(px(20.))
            .gap(px(10.))
            .child(design::label(
                L10n::pick(lang, "Машины не найдены", "No matching machines"),
                theme,
            ))
            .child(
                design::button("reset-machine-filters", design::Action::Secondary, theme)
                    .h(px(30.))
                    .child(L10n::pick(lang, "Сбросить фильтры", "Reset filters"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.machine_filter = MachineFilter::All;
                        this.machine_search
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        cx.notify();
                    })),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{HostStatus, MachineFilter::*};

    #[test]
    fn search_combines_identity_with_live_capacity() {
        let mut host = HostStatus {
            name: "ubuntu".into(),
            display_name: "Студия".into(),
            short_name: "LNX".into(),
            ssh: "build@work".into(),
            reachable: true,
            starting_jobs: 1,
            max_jobs: 2,
            ..Default::default()
        };
        for term in ["студ", "bunt", "lnx", "@work"] {
            assert!(Available.matches(&host, term));
            assert!(Running.matches(&host, term));
        }
        assert!(!All.matches(&host, "mac"));
        host.max_jobs = 1;
        assert!(!Available.matches(&host, ""));
        host.reachable = false;
        assert!(!Running.matches(&host, ""));
        assert!(Offline.matches(&host, "студ"));
    }
}
