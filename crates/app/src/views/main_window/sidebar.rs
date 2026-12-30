use super::MainWindowView;
use crate::controller::{FleetController, HostsTab};
use crate::theme::{FleetTheme, MONO_FONT};
use crate::views::controls::movable;
use crate::views::reservation::{self, exclusive};
use crate::views::{decimal, design, gib};
use fleet_core::{HostStatus, L10n, Language, l10n::ru_plural};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

const CARD_GAP: f32 = 4.;
/// This many cards are higher than any screen. A longer list always fills the sidebar,
/// so it can leave out the cards that are not in view. A shorter one takes its own height.
const PLAIN_CARDS: usize = 40;

pub(super) fn os_name(host: &HostStatus) -> &str {
    if host.is_linux_tower() {
        "Linux"
    } else if host.os.eq_ignore_ascii_case("macos") {
        "macOS"
    } else {
        &host.os
    }
}

pub(super) fn free_slots(host: &HostStatus) -> usize {
    if !host.reachable || host.admission_blocked.is_some() || exclusive(host) {
        0
    } else {
        (host.effective_max_jobs() as usize).saturating_sub(host.occupied_slots())
    }
}

pub(super) fn capacity(host: &HostStatus, lang: Language, detail: bool) -> String {
    if let Some(reason) = L10n::admission_hint(lang, host) {
        return reason.into();
    }
    if !host.reachable {
        return L10n::pick(lang, "Нет связи", "Offline").into();
    }
    if exclusive(host) {
        return reservation::label(lang).into();
    }
    let free = free_slots(host);
    let total = host.effective_max_jobs();
    match (lang, detail) {
        (Language::Ru, true) => {
            let unit = ru_plural(total as usize, "слота", "слотов", "слотов");
            format!("Свободно {free} из {total} {unit}")
        }
        (Language::En, true) => format!(
            "{free} of {total} {} free",
            if total == 1 { "slot" } else { "slots" }
        ),
        (_, false) => format!("{free} {} {total}", L10n::pick(lang, "из", "of")),
    }
}

fn slots(hosts: &[HostStatus]) -> (usize, usize) {
    hosts
        .iter()
        .filter(|h| h.reachable)
        .fold((0, 0), |(free, total), h| {
            (
                free + free_slots(h),
                total + h.effective_max_jobs() as usize,
            )
        })
}

pub(super) fn summary(ctrl: &FleetController, theme: &FleetTheme, horizontal: bool) -> Div {
    let lang = ctrl.language;
    let (free, total) = slots(&ctrl.hosts);
    let ram: f64 = ctrl
        .hosts
        .iter()
        .filter(|h| h.reachable)
        .map(|h| h.ram_avail_gb)
        .sum();
    let unit = gib(lang);
    let values = [
        (
            L10n::pick(lang, "Свободно слотов", "Free slots"),
            format!("{free} {} {total}", L10n::pick(lang, "из", "of")),
        ),
        (
            L10n::pick(lang, "Доступно памяти", "Available RAM"),
            format!("{} {unit}", decimal(lang, ram)),
        ),
        (
            L10n::pick(lang, "Свободно на дисках", "Free disk space"),
            format!("{:.0} {unit}", ctrl.total_disk_free_gb()),
        ),
    ];
    div()
        .flex()
        .flex_shrink_0()
        .border_t_1()
        .border_color(theme.border)
        .py(px(18.))
        .gap(px(12.))
        .when(!horizontal, |el| el.flex_col())
        .when(horizontal, |el| el.justify_between())
        .children(values.into_iter().enumerate().map(|(i, (label, value))| {
            div()
                .flex()
                .gap(px(5.))
                .when(horizontal, |el| el.flex_col())
                .when(!horizontal, |el| el.justify_between())
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(theme.text_secondary)
                        .child(label),
                )
                .child(
                    div()
                        .when(horizontal, |el| {
                            el.text_size(px(22.)).font_weight(FontWeight::SEMIBOLD)
                        })
                        .when(!horizontal, |el| {
                            el.text_size(px(12.)).font_family(MONO_FONT)
                        })
                        .when(i == 0 && total > 0, |el| {
                            el.text_color(if free > 0 {
                                theme.green.fg
                            } else {
                                theme.amber.fg
                            })
                        })
                        .child(if total > 0 { value } else { "—".into() }),
                )
        }))
}

impl MainWindowView {
    pub(super) fn add_machine(&self, theme: &FleetTheme, lang: Language) -> Stateful<Div> {
        let ctrl = self.controller.clone();
        div()
            .id("add-machine")
            .debug_selector(|| "add-machine".into())
            .flex()
            .items_center()
            .h(px(34.))
            .px(px(12.))
            .rounded(px(7.))
            .flex_shrink_0()
            .cursor_pointer()
            .hover(|s| s.bg(theme.surface_hover))
            .text_size(px(13.))
            .text_color(theme.text_secondary)
            .font_weight(FontWeight::MEDIUM)
            .child(L10n::pick(lang, "＋  Добавить машину", "＋  Add machine"))
            .on_click(move |_, _, cx| {
                ctrl.update(cx, |c, cx| c.open_hosts_modal(HostsTab::Add, cx))
            })
    }

    pub(super) fn render_sidebar(
        &self,
        theme: &FleetTheme,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let ctrl = self.controller.read(cx);
        let lang = ctrl.language;
        let query = self.machine_search.read(cx).value().trim().to_lowercase();
        let visible: Vec<_> = ctrl
            .hosts
            .iter()
            .enumerate()
            .filter(|(_, host)| self.machine_filter.matches(host, &query))
            .map(|(index, _)| index)
            .collect();
        let filtered =
            !query.is_empty() || self.machine_filter != super::filters::MachineFilter::All;
        div()
            .w(px(276.))
            .h_full()
            .flex_shrink_0()
            .bg(theme.sidebar_bg)
            .border_r_1()
            .border_color(theme.border)
            .px(px(12.))
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(48.))
                    .px(px(12.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(17.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(L10n::pick(lang, "Машины", "Machines")),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(theme.text_secondary)
                            .child(if filtered {
                                format!("{} / {}", visible.len(), ctrl.hosts.len())
                            } else {
                                L10n::pick(lang, "Свободно", "Free slots").to_owned()
                            }),
                    ),
            )
            .child(self.machine_filters(theme, window, cx))
            .child(self.host_cards(&visible, filtered, theme, cx))
            .child(self.add_machine(theme, lang).my(px(5.)))
            .child(div().flex_1())
            .child(div().mx(px(12.)).child(summary(ctrl, theme, false)))
    }

    /// The cards of the machines with these places in the catalog.
    fn host_cards(
        &self,
        hosts: &[usize],
        filtered: bool,
        theme: &FleetTheme,
        cx: &Context<Self>,
    ) -> AnyElement {
        if hosts.len() > PLAIN_CARDS {
            let view = cx.entity();
            let theme = *theme;
            let hosts = hosts.to_vec();
            let last = hosts.len() - 1;
            return self
                .machine_rows
                .render(hosts.len(), move |row, _, cx| {
                    let card = view.read(cx).render_host_card(hosts[row], &theme, cx);
                    div()
                        .when(row != last, |el| el.pb(px(CARD_GAP)))
                        .child(card)
                        .into_any_element()
                })
                .min_h_0()
                .h_full()
                .into_any_element();
        }
        self.machine_rows.restart();
        div()
            .id("sidebar-hosts-scroll")
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(CARD_GAP))
            .when(filtered && hosts.is_empty(), |el| {
                el.child(self.no_matches(self.controller.read(cx).language, theme, cx))
            })
            .children(hosts.iter().map(|&i| self.render_host_card(i, theme, cx)))
            .into_any_element()
    }

    fn render_host_card(&self, index: usize, theme: &FleetTheme, cx: &App) -> Stateful<Div> {
        let state = self.controller.read(cx);
        let h = &state.hosts[index];
        let selected = state.selected_host_data().is_some_and(|s| s.name == h.name);
        let lang = state.language;
        let ctrl = self.controller.clone();
        let name = h.name.clone();
        let cpu = h.display_cpu_pct();
        let model = h.cpu_model.strip_prefix("Apple ").unwrap_or(&h.cpu_model);
        let os = [os_name(h), model]
            .into_iter()
            .filter(|v| !v.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        let mut card = div()
            .id(format!("host-card-{name}"))
            .debug_selector(|| format!("host-card-{name}"))
            .map(|el| reservation::with_hint(el, h, lang))
            .map(|el| movable(el, &self.controller, &h.name, h.title(), theme))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(12.))
            .py(px(12.))
            .rounded(px(10.))
            .border_1()
            .border_color(theme.sidebar_bg)
            .cursor_pointer()
            .when(selected, |el| {
                el.bg(theme.amber.bg).border_color(theme.amber.border)
            })
            .when(!selected, |el| el.hover(|s| s.bg(theme.surface_hover)))
            .on_click(move |_, _, cx| ctrl.update(cx, |c, cx| c.select_host(name.clone(), cx)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(self.art.machine(state, h, selected, 52.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(17.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(h.title().to_owned()),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .when(!exclusive(h), |el| el.font_family(MONO_FONT))
                                            .text_size(px(if exclusive(h) { 11. } else { 12. }))
                                            .text_color(if !h.reachable {
                                                theme.text_muted
                                            } else if free_slots(h) == 0 {
                                                theme.amber.fg
                                            } else if h.occupied_slots() == 0 {
                                                theme.green.fg
                                            } else {
                                                theme.text_secondary
                                            })
                                            .child(capacity(h, lang, false)),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(theme.text_secondary)
                                    .truncate()
                                    .child(os),
                            ),
                    ),
            );
        if h.reachable {
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .font_family(MONO_FONT)
                    .text_size(px(11.5))
                    .child(format!("CPU {cpu}%"))
                    .child(
                        div()
                            .flex_1()
                            .h(px(4.))
                            .rounded_full()
                            .bg(theme.track_subtle)
                            .overflow_hidden()
                            .child(design::meter_fill(
                                "sidebar-cpu",
                                cpu as f32 / 100.,
                                if selected {
                                    theme.amber.bar
                                } else {
                                    theme.text_muted
                                },
                            )),
                    )
                    .child(
                        div()
                            .text_color(if h.is_disk_tight() {
                                theme.amber.fg
                            } else {
                                theme.text_secondary
                            })
                            .child(match lang {
                                Language::Ru => {
                                    format!("Своб. {:.0} {}", h.disk_free_gb, gib(lang))
                                }
                                Language::En => format!("{:.0} {} free", h.disk_free_gb, gib(lang)),
                            }),
                    ),
            );
        } else {
            card = card.child(
                div()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(theme.text_muted)
                    .child(
                        h.error
                            .clone()
                            .unwrap_or_else(|| L10n::pick(lang, "Нет связи", "Offline").into()),
                    ),
            );
        }
        card
    }
}

#[cfg(test)]
mod tests {
    use super::{HostStatus, Language, capacity, free_slots, slots};

    #[test]
    fn reservation_closes_admission_without_inflating_occupancy() {
        let mut hosts: Vec<HostStatus> =
            serde_json::from_str(include_str!("../../screenshots/workers.json")).unwrap();
        let host = &mut hosts[0];
        let before = host.occupied_slots();
        host.exclusive_lock = Some(serde_json::json!({"pending":true}));
        assert_eq!(host.occupied_slots(), before);
        assert_eq!(free_slots(host), 0);
        assert_eq!(capacity(host, Language::Ru, true), "Зарезервирована");
        assert_eq!(capacity(host, Language::En, false), "Reserved");
        host.admission_blocked = Some("maintenance".into());
        assert_eq!(capacity(host, Language::En, true), "Maintenance");
        host.admission_blocked = None;
        host.exclusive_lock = None;
        assert_eq!(free_slots(host), 3);
    }

    #[test]
    fn totals_count_starting_jobs_and_skip_offline_capacity() {
        let mut hosts: Vec<HostStatus> =
            serde_json::from_str(include_str!("../../screenshots/workers.json")).unwrap();
        assert_eq!(slots(&hosts), (5, 8));
        assert_eq!(super::free_slots(&hosts[1]), 0);
        hosts[0].starting_jobs = 1;
        hosts[1].reachable = false;
        assert_eq!(slots(&hosts), (4, 6));
        hosts[0].starting_jobs = 8;
        assert_eq!(slots(&hosts), (2, 6));
        assert_eq!(slots(&[]), (0, 0));
    }
}
