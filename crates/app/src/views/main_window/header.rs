use super::MainWindowView;
use crate::controller::DockTab;
use crate::theme::{FleetTheme, MONO_FONT};
use crate::views::{render_host_icon_box, render_status_badge};
use fleet_core::{HostStatus, L10n, Language};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

impl MainWindowView {
    pub(super) fn render_host_header(
        &self,
        host: &HostStatus,
        lang: Language,
        theme: &FleetTheme,
    ) -> Div {
        let pal = theme.palette_for_state(host.state);
        let ctrl_rex = self.controller.clone();

        let cpu_pct = host.display_cpu_pct();
        let peak_core = host.peak_core_pct();
        let cpu_bar_w = (cpu_pct.min(100) as f32) / 100.0;
        let ram_bar_w = (host.ram_used_pct() / 100.0).clamp(0.0, 1.0);
        let disk_bar_w = (host.disk_used_pct.min(100) as f32) / 100.0;
        let disk_total = host.effective_disk_total_gb();
        let tight_disk = host.is_disk_tight();

        div()
            .px(px(24.0))
            .py(px(18.0))
            .border_b_1()
            .border_color(theme.border)
            .flex()
            .flex_col()
            .gap(px(16.0))
            // Title Row
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(render_host_icon_box(host, 28.0, 16.0, theme))
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(19.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(theme.text)
                                    .child(host.name.clone()),
                            )
                            .child(render_status_badge(host.state, true, theme))
                            .when(host.reachable, |el| {
                                el.child(
                                    div()
                                        .px(px(7.0))
                                        .py(px(2.5))
                                        .rounded(px(5.0))
                                        .bg(theme.surface_card)
                                        .border_1()
                                        .border_color(theme.border)
                                        .flex_shrink_0()
                                        .font_family(MONO_FONT)
                                        .text_size(px(10.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.text_secondary)
                                        .child(format!(
                                            "{} {}",
                                            L10n::pick(lang, "слоты", "slots"),
                                            host.slots_label()
                                        )),
                                )
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.5))
                                    .text_color(theme.text_muted)
                                    .child(host.metadata_line()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .flex_shrink_0()
                            .child(
                                div()
                                    .id("detail-open-rex")
                                    .px(px(11.0))
                                    .py(px(5.0))
                                    .rounded(px(6.0))
                                    .bg(theme.surface_card)
                                    .border_1()
                                    .border_color(theme.border)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.surface_hover))
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.text)
                                    .child(L10n::pick(lang, "Вкладки Rex", "Rex tabs"))
                                    .on_click(move |_, _, cx| {
                                        ctrl_rex.update(cx, |c, cx| {
                                            c.set_dock_tab(DockTab::RexTabs, cx)
                                        });
                                    }),
                            ),
                    ),
            )
            // 3-Column Telemetry Strip
            .child(
                div()
                    .flex()
                    .items_stretch()
                    .gap(px(18.0))
                    // Col 1: CPU / LOAD
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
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
                                            .child("CPU / LOAD"),
                                    )
                                    .child(
                                        div()
                                            .font_family(MONO_FONT)
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(if cpu_pct >= 65 {
                                                theme.orange.fg
                                            } else {
                                                theme.text_secondary
                                            })
                                            .child(L10n::cpu_detail_summary(
                                                lang, cpu_pct, peak_core,
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .gap(px(5.0))
                                    .child(
                                        div()
                                            .font_family(MONO_FONT)
                                            .text_size(px(21.0))
                                            .font_weight(FontWeight::BOLD)
                                            .line_height(px(24.0))
                                            .text_color(theme.text)
                                            .child(format!("{:.2}", host.load1())),
                                    )
                                    .child(
                                        div()
                                            .font_family(MONO_FONT)
                                            .text_size(px(11.5))
                                            .text_color(theme.text_muted)
                                            .child(format!("/ {}c", host.cores)),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(px(4.0))
                                    .rounded_full()
                                    .bg(theme.track_bg)
                                    .overflow_hidden()
                                    .child(div().h_full().w(relative(cpu_bar_w)).bg(pal.bar)),
                            ),
                    )
                    // Col 2: MEMORY
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .pl(px(18.0))
                            .border_l_1()
                            .border_color(theme.border_row)
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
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
                                            .child(L10n::pick(lang, "ПАМЯТЬ", "MEMORY")),
                                    )
                                    .child(
                                        div()
                                            .font_family(MONO_FONT)
                                            .text_size(px(10.5))
                                            .text_color(theme.text_secondary)
                                            .child(L10n::mem_free(lang, host.ram_avail_gb)),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .gap(px(5.0))
                                    .child(
                                        div()
                                            .font_family(MONO_FONT)
                                            .text_size(px(21.0))
                                            .font_weight(FontWeight::BOLD)
                                            .line_height(px(24.0))
                                            .text_color(theme.text)
                                            .child(format!("{:.1}", host.ram_used_gb)),
                                    )
                                    .child(
                                        div()
                                            .font_family(MONO_FONT)
                                            .text_size(px(11.5))
                                            .text_color(theme.text_muted)
                                            .child(format!("/ {:.0} GB", host.ram_total_gb)),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(px(4.0))
                                    .rounded_full()
                                    .bg(theme.track_bg)
                                    .overflow_hidden()
                                    .child(div().h_full().w(relative(ram_bar_w)).bg(theme.text)),
                            ),
                    )
                    // Col 3: DISK /
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .pl(px(18.0))
                            .border_l_1()
                            .border_color(theme.border_row)
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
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
                                            .child(L10n::pick(lang, "ДИСК /", "DISK /")),
                                    )
                                    .child(
                                        div()
                                            .font_family(MONO_FONT)
                                            .text_size(px(10.5))
                                            .font_weight(if tight_disk {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::NORMAL
                                            })
                                            .text_color(if tight_disk {
                                                theme.amber.fg
                                            } else {
                                                theme.text_secondary
                                            })
                                            .child(L10n::disk_used_pct(lang, host.disk_used_pct)),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .gap(px(5.0))
                                    .child(
                                        div()
                                            .font_family(MONO_FONT)
                                            .text_size(px(21.0))
                                            .font_weight(FontWeight::BOLD)
                                            .line_height(px(24.0))
                                            .text_color(if tight_disk {
                                                theme.amber.fg
                                            } else {
                                                theme.text
                                            })
                                            .child(format!("{:.0}", host.disk_free_gb)),
                                    )
                                    .child(
                                        div()
                                            .font_family(MONO_FONT)
                                            .text_size(px(11.5))
                                            .text_color(theme.text_muted)
                                            .child(L10n::disk_total_free_suffix(lang, disk_total)),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(px(4.0))
                                    .rounded_full()
                                    .bg(theme.track_bg)
                                    .overflow_hidden()
                                    .child(div().h_full().w(relative(disk_bar_w)).bg(
                                        if tight_disk {
                                            theme.amber.bar
                                        } else {
                                            theme.neutral.bar
                                        },
                                    )),
                            ),
                    ),
            )
    }
}
