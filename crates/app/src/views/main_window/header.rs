use super::{MainWindowView, sidebar::decimal};
use crate::assets::icons;
use crate::controller::DockTab;
use crate::theme::{FleetTheme, MONO_FONT};
use crate::views::design::{self, Action};
use crate::views::reservation;
use fleet_core::{HostStatus, L10n, Language};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

impl MainWindowView {
    pub(super) fn render_host_header(
        &self,
        host: &HostStatus,
        lang: Language,
        theme: &FleetTheme,
        compact: bool,
        show_rex: bool,
    ) -> Div {
        let ctrl_rex = self.controller.clone();
        let ctrl_ssh = self.controller.clone();
        let cpu = host.display_cpu_pct();
        let ssh = host.ssh.clone();
        let rex_ssh = ssh.clone();
        let connect = host.reachable
            && fleet_core::hosts_config::validate_ssh_target(&ssh).is_ok()
            && ssh
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "@_.-:".contains(c));
        let disk = host.effective_disk_total_gb();
        let disk_pct = if host.disk_used_pct == 0 && disk > 0. {
            ((disk - host.disk_free_gb) * 100. / disk)
                .round()
                .clamp(0., 100.) as u32
        } else {
            host.disk_used_pct.min(100)
        };
        let unit = L10n::pick(lang, "ГБ", "GB");
        let reserved =
            host.reachable && reservation::exclusive(host) && host.admission_blocked.is_none();
        let status = if reserved {
            theme.amber
        } else if host.reachable {
            theme.green
        } else {
            theme.neutral
        };
        let metric = |id: &'static str,
                      label: &'static str,
                      value: String,
                      suffix: String,
                      ratio: f32,
                      color: Hsla,
                      show_percent: bool| {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(theme.text_secondary)
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(label)
                        .when(host.reachable && show_percent, |el| {
                            el.child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if host.is_disk_tight() {
                                        theme.amber.fg
                                    } else {
                                        theme.text_secondary
                                    })
                                    .child(format!("{disk_pct}%")),
                            )
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .child(
                            div()
                                .text_size(px(if compact { 19. } else { 23. }))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(if host.reachable { value } else { "—".into() }),
                        )
                        .when(host.reachable, |el| {
                            el.child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(theme.text_secondary)
                                    .child(suffix),
                            )
                        }),
                )
                .child(
                    div()
                        .h(px(3.))
                        .w_full()
                        .rounded_full()
                        .overflow_hidden()
                        .bg(theme.track_bg)
                        .when(host.reachable, |el| {
                            el.child(design::meter_fill(id, ratio, color))
                        }),
                )
        };
        let details = if reserved {
            let used = host.occupied_slots();
            let max = host.effective_max_jobs();
            let meta = host.metadata_line();
            match lang {
                Language::Ru => format!("Занято слотов {used} из {max}  ·  {meta}"),
                Language::En => format!("{used} of {max} slots in use  ·  {meta}"),
            }
        } else if host.reachable {
            host.metadata_line()
        } else {
            host.error.clone().unwrap_or_else(|| host.os.clone())
        };
        let cpu_detail = if host.cores > 0 {
            let unit = match (lang, host.cores % 100, host.cores % 10) {
                (Language::En, _, _) if host.cores == 1 => "core",
                (Language::En, _, _) => "cores",
                (_, 11..=14, _) => "ядер",
                (_, _, 1) => "ядро",
                (_, _, 2..=4) => "ядра",
                _ => "ядер",
            };
            format!("{} {unit}", host.cores)
        } else {
            String::new()
        };
        div()
            .mx(px(26.))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .py(px(if compact { 7. } else { 17. }))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(5.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(12.))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(if compact { 22. } else { 27. }))
                                            .font_weight(FontWeight::BOLD)
                                            .child(host.title().to_owned()),
                                    )
                                    // Commands and agents use the worker name.
                                    .when(host.title() != host.name, |el| {
                                        el.child(
                                            div()
                                                .flex_shrink_0()
                                                .font_family(MONO_FONT)
                                                .text_size(px(13.))
                                                .text_color(theme.text_secondary)
                                                .child(host.name.clone()),
                                        )
                                    })
                                    .child(
                                        div()
                                            .id("worker-status")
                                            .map(|el| reservation::with_hint(el, host, lang))
                                            .flex_shrink_0()
                                            .px(px(8.))
                                            .py(px(3.))
                                            .rounded(px(5.))
                                            .bg(status.bg)
                                            .text_color(status.fg)
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(if reserved {
                                                reservation::label(lang)
                                            } else if host.reachable {
                                                L10n::pick(lang, "В сети", "Online")
                                            } else {
                                                L10n::pick(lang, "Нет связи", "Offline")
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(13.))
                                    .text_color(theme.text_secondary)
                                    .child(details),
                            ),
                    )
                    .child(
                        design::button(
                            "detail-open-ssh",
                            if connect {
                                Action::Secondary
                            } else {
                                Action::Disabled
                            },
                            theme,
                        )
                        .h(px(34.))
                        .child(
                            svg()
                                .path(icons::TERMINAL)
                                .size(px(15.))
                                .text_color(if connect {
                                    theme.text
                                } else {
                                    theme.text_muted
                                }),
                        )
                        .child("SSH")
                        .when(connect, |el| {
                            el.on_click(move |_, _, cx| {
                                ctrl_ssh.update(cx, |c, cx| c.open_terminal(ssh.clone(), false, cx))
                            })
                        }),
                    )
                    .when(show_rex, |el| {
                        el.child(
                            design::button("detail-open-rex", Action::Secondary, theme)
                                .h(px(34.))
                                .child(if connect {
                                    L10n::pick(lang, "↗  Открыть Rex", "↗  Open Rex")
                                } else {
                                    L10n::pick(lang, "Вкладки Rex", "Rex tabs")
                                })
                                .on_click(move |_, _, cx| {
                                    ctrl_rex.update(cx, |c, cx| {
                                        if connect {
                                            c.open_terminal(rex_ssh.clone(), true, cx)
                                        } else {
                                            c.set_dock_tab(DockTab::RexTabs, cx)
                                        }
                                    });
                                }),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .gap(px(if compact { 16. } else { 28. }))
                    .py(px(if compact { 6. } else { 16. }))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(metric(
                        "cpu-usage",
                        L10n::pick(lang, "CPU · все ядра", "CPU · all cores"),
                        format!("{cpu}%"),
                        cpu_detail,
                        cpu as f32 / 100.,
                        theme.amber.bar,
                        false,
                    ))
                    .child(metric(
                        "memory-usage",
                        L10n::pick(lang, "Память · занято", "Memory used"),
                        decimal(lang, host.ram_used_gb),
                        format!("/ {:.0} {unit}", host.ram_total_gb),
                        host.ram_used_pct() / 100.,
                        theme.text_muted,
                        false,
                    ))
                    .child(metric(
                        "disk-usage",
                        L10n::pick(lang, "Диск · занято", "Disk used"),
                        format!("{:.0}", (disk - host.disk_free_gb).max(0.)),
                        format!("/ {disk:.0} {unit}"),
                        disk_pct as f32 / 100.,
                        if host.is_disk_tight() {
                            theme.amber.bar
                        } else {
                            theme.text_muted
                        },
                        true,
                    )),
            )
    }
}
