use super::MainWindowView;
use crate::assets::icons;
use crate::controller::HostsTab;
use crate::theme::{FleetTheme, MONO_FONT};
use crate::views::{render_host_icon_box, render_status_badge};
use fleet_core::{HostStatus, L10n, Language, format_duration_compact};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

impl MainWindowView {
    pub(super) fn render_sidebar(&self, theme: &FleetTheme, cx: &Context<Self>) -> Div {
        let ctrl = self.controller.read(cx);
        let lang = ctrl.language;
        let hosts = &ctrl.hosts;
        let selected_name = ctrl.selected_host.as_str();
        let stale_n = ctrl.total_stale_containers();
        let mutagen_n = ctrl.total_mutagen_issues();
        let issues_n = ctrl.total_hygiene_issues();
        let ctrl_hygiene = self.controller.clone();
        let ctrl_manage_hosts = self.controller.clone();
        let ctrl_add_host = self.controller.clone();

        div()
            .w(px(276.0))
            .h_full()
            .flex_shrink_0()
            .bg(theme.sidebar_bg)
            .border_r_1()
            .border_color(theme.border)
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            // Header
            .child(
                div()
                    .px(px(2.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(10.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_muted)
                            .child(match lang {
                                Language::Ru => format!("МАШИНЫ · {}", hosts.len()),
                                Language::En => format!("MACHINES · {}", hosts.len()),
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .id("sidebar-manage-hosts-btn")
                                    .h(px(22.0))
                                    .px(px(7.0))
                                    .rounded(px(5.0))
                                    .bg(theme.surface_card)
                                    .border_1()
                                    .border_color(theme.border)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.surface_hover))
                                    .flex()
                                    .items_center()
                                    .font_family(MONO_FONT)
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.text_secondary)
                                    .child(L10n::pick(lang, "Настроить", "Manage"))
                                    .on_click(move |_, _, cx| {
                                        ctrl_manage_hosts.update(cx, |c, cx| {
                                            c.open_hosts_modal(HostsTab::List, cx)
                                        });
                                    }),
                            )
                            .child(
                                div()
                                    .id("sidebar-add-host-btn")
                                    .size(px(22.0))
                                    .rounded(px(5.0))
                                    .bg(theme.surface_card)
                                    .border_1()
                                    .border_color(theme.border)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.surface_hover))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        svg()
                                            .path(icons::PLUS)
                                            .size(px(10.5))
                                            .text_color(theme.text_secondary),
                                    )
                                    .on_click(move |_, _, cx| {
                                        ctrl_add_host.update(cx, |c, cx| {
                                            c.open_hosts_modal(HostsTab::Add, cx)
                                        });
                                    }),
                            ),
                    ),
            )
            // Host cards list
            .child(
                div()
                    .id("sidebar-hosts-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .children(hosts.iter().enumerate().map(|(idx, h)| {
                        self.render_host_card(idx, h, h.name == selected_name, lang, theme)
                    })),
            )
            // Hygiene summary card at bottom
            .child(
                div()
                    .id("sidebar-hygiene-card")
                    .p(px(11.0))
                    .rounded(px(10.0))
                    .bg(theme.surface_card)
                    .border_1()
                    .border_color(theme.border)
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.surface_hover))
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .on_click(move |_, _, cx| {
                        ctrl_hygiene.update(cx, |c, cx| c.open_clean_modal(cx));
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text_muted)
                                    .child(L10n::pick(lang, "ГИГИЕНА", "HYGIENE")),
                            )
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if issues_n > 0 {
                                        theme.amber.fg
                                    } else {
                                        theme.green.fg
                                    })
                                    .child(L10n::issues_count(lang, issues_n)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_secondary)
                                    .child(L10n::pick(
                                        lang,
                                        "Старый Docker (>24ч)",
                                        "Stale Docker (>24h)",
                                    )),
                            )
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child(stale_n.to_string()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_secondary)
                                    .child(L10n::pick(
                                        lang,
                                        "Конфликты Mutagen",
                                        "Mutagen conflicts",
                                    )),
                            )
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if mutagen_n > 0 {
                                        theme.amber.fg
                                    } else {
                                        theme.text
                                    })
                                    .child(mutagen_n.to_string()),
                            ),
                    ),
            )
    }

    fn render_host_card(
        &self,
        idx: usize,
        h: &HostStatus,
        selected: bool,
        lang: Language,
        theme: &FleetTheme,
    ) -> Stateful<Div> {
        let pal = theme.palette_for_state(h.state);
        let cpu_pct = h.display_cpu_pct();
        let cpu_ratio = (cpu_pct.min(100) as f32) / 100.0;
        let tight_disk = h.is_disk_tight();

        let ctrl_click = self.controller.clone();
        let host_name = h.name.clone();

        let mut card = div()
            .id(("host-card", idx))
            .relative()
            .overflow_hidden()
            .rounded(px(10.0))
            .bg(if selected {
                theme.surface_selected
            } else {
                theme.surface_card
            })
            .border_1()
            .border_color(if selected {
                theme.border_strong
            } else {
                theme.border
            })
            .py(px(if selected { 11.0 } else { 10.0 }))
            .px(px(12.0))
            .cursor_pointer()
            .hover(|s| {
                if selected {
                    s
                } else {
                    s.bg(theme.surface_hover)
                }
            })
            .flex()
            .flex_col()
            .gap(px(if selected { 7.0 } else { 6.0 }))
            .on_click(move |_, _, cx| {
                ctrl_click.update(cx, |c, cx| c.select_host(host_name.clone(), cx));
            });

        if selected {
            card = card.child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .bottom_0()
                    .w(px(3.0))
                    .bg(pal.fg),
            );
        }

        // Row 1: Icon + Hostname + Status Badge
        let row1 = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(render_host_icon_box(h, 24.0, 14.0, theme))
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(13.0))
                            .font_weight(if selected {
                                FontWeight::BOLD
                            } else {
                                FontWeight::SEMIBOLD
                            })
                            .text_color(theme.text)
                            .child(h.name.clone()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .when(
                        h.reachable && h.state != fleet_core::HostState::Exclusive,
                        |el| {
                            el.child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.text_muted)
                                    .child(h.slots_label()),
                            )
                        },
                    )
                    .child(render_status_badge(h.state, false, theme)),
            );

        // Row 2: CPU Meter (CPU XX% + load X.XX + 4px matching bar)
        let row2 = div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(11.0))
                            .font_weight(if selected {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(theme.text)
                            .child(if h.reachable {
                                format!("CPU {cpu_pct}%")
                            } else {
                                "CPU —".to_string()
                            }),
                    )
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(10.0))
                            .text_color(theme.text_muted)
                            .child(if h.reachable {
                                format!("load {:.2}", h.load1())
                            } else {
                                L10n::pick(lang, "офлайн", "offline").to_string()
                            }),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .h(px(4.0))
                    .rounded_full()
                    .bg(if selected {
                        theme.track_bg
                    } else {
                        theme.track_subtle
                    })
                    .overflow_hidden()
                    .child(div().h_full().w(relative(cpu_ratio)).bg(pal.bar)),
            );

        // Row 3: RAM + SSD free
        let row3 = div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .font_family(MONO_FONT)
                    .text_size(px(10.5))
                    .text_color(theme.text_secondary)
                    .child(if h.reachable {
                        format!("RAM {:.1}/{:.0}G", h.ram_used_gb, h.ram_total_gb)
                    } else {
                        "RAM —".to_string()
                    }),
            )
            .child(
                div()
                    .font_family(MONO_FONT)
                    .text_size(px(10.5))
                    .font_weight(if tight_disk {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if tight_disk {
                        theme.amber.fg
                    } else {
                        theme.text_secondary
                    })
                    .child(if h.reachable {
                        L10n::ssd_free_short(lang, h.disk_free_gb)
                    } else {
                        "SSD —".to_string()
                    }),
            );

        // Row 4: Active job or idle subtitle
        let row4 = if let Some(job) = h.jobs.first() {
            let caller = if job.caller.is_empty() {
                "user"
            } else {
                job.caller.as_str()
            };
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(MONO_FONT)
                        .text_size(px(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.text)
                        .child(format!("{caller} · {}", job.label)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .font_family(MONO_FONT)
                        .text_size(px(10.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.fg)
                        .child(format_duration_compact(job.elapsed_s)),
                )
                .into_any_element()
        } else if let Some(proc) = h.active_procs.first() {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(MONO_FONT)
                        .text_size(px(11.0))
                        .text_color(theme.text_secondary)
                        .child(format!("proc · {}", proc.comm)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .font_family(MONO_FONT)
                        .text_size(px(10.0))
                        .text_color(pal.fg)
                        .child(format!("{:.0}%", proc.pcpu)),
                )
                .into_any_element()
        } else {
            let sub = if h.reachable {
                L10n::idle_subtitle(lang, &h.docker_mode)
            } else {
                h.error
                    .clone()
                    .unwrap_or_else(|| L10n::pick(lang, "Недоступен", "Unreachable").to_string())
            };
            div()
                .text_size(px(11.0))
                .text_color(theme.text_muted)
                .child(sub)
                .into_any_element()
        };

        card.child(row1).child(row2).child(row3).child(row4)
    }
}
