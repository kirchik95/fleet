use super::{MainWindowView, sidebar::decimal};
use crate::assets::icons;
use crate::theme::{FleetTheme, MONO_FONT};
use crate::views::duration;
use fleet_core::{HostStatus, L10n, Language};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

// ps reports [[days-]hours:]minutes:seconds.
fn elapsed(raw: &str, lang: Language) -> String {
    fn seconds(raw: &str) -> Option<u64> {
        let (days, clock) = match raw.split_once('-') {
            Some((d, c)) => (d.parse::<u64>().ok()?, c),
            None => (0, raw),
        };
        let mut fields = clock.rsplit(':');
        let s = fields.next()?.parse::<u64>().ok()?;
        let m = fields.next()?.parse::<u64>().ok()?;
        let h = fields.next().unwrap_or("0").parse::<u64>().ok()?;
        if fields.next().is_some() || m >= 60 || s >= 60 {
            return None;
        }
        days.checked_mul(24)?
            .checked_add(h)?
            .checked_mul(3600)?
            .checked_add(m * 60 + s)
    }
    seconds(raw.trim())
        .map(|s| duration(lang, s))
        .unwrap_or_else(|| {
            if raw.is_empty() {
                "—".into()
            } else {
                raw.into()
            }
        })
}

fn container_status(status: &str, lang: Language) -> String {
    if lang == Language::En {
        return status.into();
    }
    if let Some(age) = status.strip_prefix("Up ") {
        // Docker writes "Up About an hour" for one hour and "Up Less than a second" at first.
        let age = age
            .replace("About a minute", "1 minute")
            .replace("About an hour", "1 hour")
            .replace("Less than a second", "0 seconds")
            .replace("(healthy)", "(исправен)")
            .replace("(unhealthy)", "(неисправен)")
            .replace("(health: starting)", "(проверяется)")
            .replace("(Paused)", "(приостановлен)");
        let mut words = age.split_whitespace();
        let amount = words.next().unwrap_or_default();
        let unit = match words.next().unwrap_or_default() {
            "second" | "seconds" => "с",
            "minute" | "minutes" => "мин",
            "hour" | "hours" => "ч",
            "day" | "days" => "дн.",
            "weeks" => "нед.",
            "months" => "мес.",
            "years" => "г.",
            _ => return status.into(),
        };
        let extra = words.collect::<Vec<_>>().join(" ");
        return format!("Работает {amount} {unit} {extra}")
            .trim_end()
            .into();
    }
    status.into()
}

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

        let cell = |text: String, width: f32| {
            div()
                .w(px(width))
                .flex_shrink_0()
                .text_right()
                .truncate()
                .text_size(px(12.))
                .text_color(theme.text_secondary)
                .child(text)
        };
        let mut rows: Vec<AnyElement> = Vec::new();
        let has_containers =
            temporary.clone().next().is_some() || !stale.is_empty() || protected_count > 0;
        if !procs.is_empty() || !has_containers {
            rows.push(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(10.))
                    .py(px(6.))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(L10n::pick(lang, "Процессы", "Processes")),
                    )
                    .when(!procs.is_empty(), |el| {
                        el.child(cell(
                            L10n::pick(lang, "CPU · % от 1 ядра", "CPU · % of 1 core").into(),
                            110.,
                        ))
                        .child(cell(L10n::pick(lang, "Память", "Memory").into(), 83.))
                        .child(cell(L10n::pick(lang, "Время", "Elapsed").into(), 105.))
                        .child(cell("PID".into(), 55.))
                    })
                    .into_any_element(),
            );
        }
        if procs.is_empty() && !has_containers {
            rows.push(
                div()
                    .py(px(10.))
                    .text_size(px(12.))
                    .text_color(theme.text_muted)
                    .child(L10n::pick(
                        lang,
                        "Нет активных процессов и временных контейнеров.",
                        "No active processes or temporary containers.",
                    ))
                    .into_any_element(),
            );
        }
        for p in procs.iter().take(4) {
            let mem_gb = (p.pmem / 100.0) * host.ram_total_gb;
            rows.push(
                div()
                    .flex_shrink_0()
                    .py(px(7.0))
                    .border_b_1()
                    .border_color(theme.border_row)
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .font_family(MONO_FONT)
                    .child(
                        svg()
                            .path(icons::TERMINAL)
                            .size(px(15.))
                            .text_color(theme.text_secondary),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .child(if p.args.is_empty() {
                                p.comm.clone()
                            } else if p.args.starts_with(&p.comm) {
                                p.args.clone()
                            } else {
                                format!("{} — {}", p.comm, p.args)
                            }),
                    )
                    .child(
                        cell(format!("{}%", decimal(lang, p.pcpu)), 110.)
                            .when(p.pcpu >= 80., |el| el.text_color(theme.amber.fg)),
                    )
                    .child(cell(
                        if mem_gb > 0. && mem_gb < 1. {
                            format!("{:.0} {}", mem_gb * 1024., L10n::pick(lang, "МБ", "MB"))
                        } else {
                            format!("{} {}", decimal(lang, mem_gb), L10n::pick(lang, "ГБ", "GB"))
                        },
                        83.,
                    ))
                    .child(cell(elapsed(&p.etime, lang), 105.))
                    .child(cell(p.pid.to_string(), 55.))
                    .into_any_element(),
            );
        }

        if has_containers {
            rows.push(
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .gap(px(8.))
                    .py(px(6.))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(L10n::pick(lang, "Контейнеры Docker", "Docker containers")),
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
                    })
                    .child(cell(L10n::pick(lang, "Действие", "Action").into(), 88.))
                    .into_any_element(),
            );
        }

        for (idx, c) in temporary.enumerate() {
            let ctrl_stop = self.controller.clone();
            let ssh = host.ssh.clone();
            let id = c.id.clone();
            let can_stop = ctrl.can_change_containers()
                && !ctrl.busy_action
                && host.reachable
                && !id.is_empty();
            rows.push(
                div()
                    .flex_shrink_0()
                    .py(px(7.0))
                    .border_b_1()
                    .border_color(theme.border_row)
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .bg(theme.surface_subtle)
                    .child(render_row_tag(
                        L10n::pick(lang, "Временный", "Temporary"),
                        theme.blue,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(MONO_FONT)
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .child(c.name.clone()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family(MONO_FONT)
                            .text_size(px(11.0))
                            .text_color(theme.text_muted)
                            .max_w(px(185.))
                            .truncate()
                            .child(container_status(&c.status, lang)),
                    )
                    .child(
                        div()
                            .id(("stop-temp-container", idx))
                            .w(px(88.0))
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
                            .child(L10n::pick(lang, "Остановить", "Stop"))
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
                    .flex_shrink_0()
                    .py(px(7.0))
                    .border_b_1()
                    .border_color(theme.border_row)
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .bg(theme.surface_subtle)
                    .child(render_row_tag(
                        L10n::pick(lang, "Старые", "Stale"),
                        theme.amber,
                    ))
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
                                Language::Ru => format!("Всего {}", stale.len()),
                                Language::En => format!("{} stale", stale.len()),
                            }),
                    )
                    .child(
                        div()
                            .id("stale-clean-link")
                            .w(px(88.0))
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
                        .bg(theme.surface_subtle)
                        .child(render_row_tag(
                            L10n::pick(lang, "Защищён", "Protected"),
                            theme.neutral,
                        ))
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
                                .max_w(px(185.))
                                .truncate()
                                .child(container_status(&c.status, lang)),
                        )
                        .child(cell("—".into(), 88.))
                        .into_any_element(),
                );
            }
        }

        div()
            .flex_1()
            .min_h_0()
            .px(px(26.))
            .py(px(8.))
            .flex()
            .flex_col()
            .child(
                div()
                    .id("procs-docker-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .child(div().flex().flex_col().flex_shrink_0().children(rows)),
            )
    }
}
fn render_row_tag(label: &'static str, pal: crate::theme::StatePalette) -> Div {
    div()
        .w(px(75.0))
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
    fn elapsed_uses_ps_clock_and_locale() {
        use fleet_core::Language::{En, Ru};
        assert_eq!(super::elapsed("02:17", Ru), "2 мин 17 с");
        assert_eq!(super::elapsed("1-02:17:30", En), "26 h 17 min");
        assert_eq!(super::elapsed("?", Ru), "?");
    }

    #[test]
    fn docker_uptimes_follow_the_language() {
        use fleet_core::Language::{En, Ru};
        for (status, expected) in [
            ("Up 5 hours", "Работает 5 ч"),
            ("Up 3 weeks (healthy)", "Работает 3 нед. (исправен)"),
            ("Up 2 months", "Работает 2 мес."),
            ("Up About an hour", "Работает 1 ч"),
            (
                "Up About a minute (health: starting)",
                "Работает 1 мин (проверяется)",
            ),
            ("Up Less than a second", "Работает 0 с"),
            ("Exited (1) 2 days ago", "Exited (1) 2 days ago"),
        ] {
            assert_eq!(super::container_status(status, Ru), expected);
            assert_eq!(super::container_status(status, En), status);
        }
    }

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
