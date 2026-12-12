use super::MainWindowView;
use crate::theme::{FleetTheme, MONO_FONT};
use fleet_core::{HostStatus, L10n, Language};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

impl MainWindowView {
    pub(super) fn render_processes_docker_section(
        &self,
        host: &HostStatus,
        lang: Language,
        theme: &FleetTheme,
        cx: &Context<Self>,
    ) -> Div {
        let ctrl = self.controller.read(cx);
        let show_prot = ctrl.show_protected_containers;
        let temporary = host.containers.iter().filter(|c| !c.protected && !c.stale);
        let protected = host.containers.iter().filter(|c| c.protected);
        let protected_count = protected.clone().count();
        let stale = &host.stale_containers;
        let procs = &host.active_procs;

        let ctrl_toggle_prot = self.controller.clone();
        let ctrl_clean = self.controller.clone();

        let header_label = L10n::processes_docker_header(lang, host.containers.len(), stale.len());

        let mut rows: Vec<AnyElement> = Vec::new();

        // Active workload processes
        for p in procs.iter().take(4) {
            let mem_gb = (p.pmem / 100.0) * host.ram_total_gb;
            rows.push(
                div()
                    .py(px(7.0))
                    .border_b_1()
                    .border_color(theme.border_row)
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(render_row_tag("PROC", theme.orange))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(MONO_FONT)
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text)
                            .child(format!("{} — {}", p.comm, p.args)),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family(MONO_FONT)
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.orange.fg)
                            .child(format!("{:.1}% · {:.1}G", p.pcpu, mem_gb)),
                    )
                    .child(
                        div()
                            .w(px(62.0))
                            .flex_shrink_0()
                            .text_right()
                            .font_family(MONO_FONT)
                            .text_size(px(10.5))
                            .text_color(theme.text_muted)
                            .child(format!("pid {}", p.pid)),
                    )
                    .into_any_element(),
            );
        }

        // Active temporary Docker containers
        for (idx, c) in temporary.take(6).enumerate() {
            let ctrl_stop = self.controller.clone();
            let ssh = host.ssh.clone();
            let id = c.id.clone();
            let can_stop = ctrl.can_change_containers()
                && !ctrl.busy_action
                && host.reachable
                && !id.is_empty();
            rows.push(
                div()
                    .py(px(7.0))
                    .border_b_1()
                    .border_color(theme.border_row)
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(render_row_tag("TEMP", theme.blue))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(MONO_FONT)
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text)
                            .child(c.name.clone()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family(MONO_FONT)
                            .text_size(px(11.0))
                            .text_color(theme.text_muted)
                            .child(c.status.clone()),
                    )
                    .child(
                        div()
                            .id(("stop-temp-container", idx))
                            .w(px(64.0))
                            .flex_shrink_0()
                            .text_right()
                            .font_family(MONO_FONT)
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if can_stop {
                                theme.text
                            } else {
                                theme.text_muted
                            })
                            .child(L10n::pick(lang, "Стоп", "Stop"))
                            .when(can_stop, |el| {
                                el.cursor_pointer()
                                    .hover(|s| s.text_color(theme.orange.fg))
                                    .on_click(move |_, _, cx| {
                                        ctrl_stop.update(cx, |ctrl, cx| {
                                            if ctrl.can_change_containers()
                                                && !ctrl.busy_action
                                                && ctrl.hosts.iter().any(|h| {
                                                    h.ssh == ssh && can_stop_container(h, &id)
                                                })
                                            {
                                                ctrl.stop_containers_on_host(
                                                    ssh.clone(),
                                                    vec![id.clone()],
                                                    cx,
                                                );
                                            }
                                        });
                                    })
                            }),
                    )
                    .into_any_element(),
            );
        }

        // Stale containers summary row
        if !stale.is_empty() {
            let shown_names: Vec<&str> = stale.iter().take(3).map(|c| c.name.as_str()).collect();
            let extra = stale.len().saturating_sub(3);
            let label = if extra > 0 {
                format!("{} (+{extra})", shown_names.join(" · "))
            } else {
                shown_names.join(" · ")
            };
            rows.push(
                div()
                    .py(px(7.0))
                    .border_b_1()
                    .border_color(theme.border_row)
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(render_row_tag("STALE", theme.amber))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(MONO_FONT)
                            .text_size(px(11.5))
                            .text_color(theme.text_secondary)
                            .child(label),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family(MONO_FONT)
                            .text_size(px(11.0))
                            .text_color(theme.amber.fg)
                            .child(match lang {
                                Language::Ru => format!("{} старых", stale.len()),
                                Language::En => format!("{} stale", stale.len()),
                            }),
                    )
                    .child(
                        div()
                            .id("stale-clean-link")
                            .w(px(64.0))
                            .flex_shrink_0()
                            .text_right()
                            .cursor_pointer()
                            .font_family(MONO_FONT)
                            .text_size(px(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.amber.fg)
                            .child(L10n::pick(lang, "Очистить…", "Clean…"))
                            .on_click(move |_, _, cx| {
                                ctrl_clean.update(cx, |c, cx| c.open_clean_modal(cx));
                            }),
                    )
                    .into_any_element(),
            );
        }

        // Protected containers (when toggled on)
        if show_prot {
            for c in protected {
                rows.push(
                    div()
                        .py(px(6.0))
                        .border_b_1()
                        .border_color(theme.border_row)
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(render_row_tag("PROT", theme.neutral))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_family(MONO_FONT)
                                .text_size(px(11.5))
                                .text_color(theme.text_secondary)
                                .child(c.name.clone()),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .font_family(MONO_FONT)
                                .text_size(px(10.5))
                                .text_color(theme.text_muted)
                                .child(c.status.clone()),
                        )
                        .into_any_element(),
                );
            }
        }

        div()
            .flex_1()
            .min_h_0()
            .px(px(24.0))
            .py(px(14.0))
            .border_b_1()
            .border_color(theme.border)
            .flex()
            .flex_col()
            .gap(px(8.0))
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
                            .child(header_label),
                    )
                    .when(protected_count > 0, |el| {
                        el.child(
                            div()
                                .id("toggle-protected-btn")
                                .cursor_pointer()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.blue.fg)
                                .child(L10n::protected_toggle(lang, show_prot, protected_count))
                                .on_click(move |_, _, cx| {
                                    ctrl_toggle_prot
                                        .update(cx, |c, cx| c.toggle_protected_containers(cx));
                                }),
                        )
                    }),
            )
            .child(
                div()
                    .id("procs-docker-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .child(if rows.is_empty() {
                        div()
                            .py(px(16.0))
                            .text_size(px(12.0))
                            .text_color(theme.text_muted)
                            .child(L10n::pick(
                                lang,
                                "Тяжёлых процессов и временных контейнеров на этой машине нет.",
                                "No heavy processes or temporary containers on this machine.",
                            ))
                            .into_any_element()
                    } else {
                        div().flex().flex_col().children(rows).into_any_element()
                    }),
            )
    }
}
fn render_row_tag(label: &'static str, pal: crate::theme::StatePalette) -> Div {
    div()
        .w(px(50.0))
        .py(px(2.0))
        .rounded(px(4.0))
        .bg(pal.bg)
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .font_family(MONO_FONT)
        .text_size(px(10.0))
        .font_weight(FontWeight::BOLD)
        .text_color(pal.fg)
        .child(label)
}

fn can_stop_container(host: &HostStatus, id: &str) -> bool {
    host.reachable
        && !id.is_empty()
        && host
            .containers
            .iter()
            .any(|c| c.id == id && !c.protected && !c.stale)
}

#[cfg(test)]
mod tests {
    use super::{HostStatus, can_stop_container};
    use fleet_core::DockerContainer;

    #[test]
    fn stop_only_targets_the_same_temporary_container() {
        let mut host = HostStatus {
            reachable: true,
            containers: vec![DockerContainer {
                id: "original".into(),
                name: "test".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(can_stop_container(&host, "original"));
        host.containers[0].id = "replacement".into();
        assert!(!can_stop_container(&host, "original"));
        host.containers[0].protected = true;
        assert!(!can_stop_container(&host, "replacement"));
        host.containers[0].protected = false;
        host.containers[0].stale = true;
        assert!(!can_stop_container(&host, "replacement"));
        host.containers[0].stale = false;
        host.reachable = false;
        assert!(!can_stop_container(&host, "replacement"));
        host.reachable = true;
        host.containers[0].id.clear();
        assert!(!can_stop_container(&host, ""));
    }
}
