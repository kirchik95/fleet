use crate::assets::icons;
use crate::controller::{AppEvent, FleetController};
use crate::theme::{FleetTheme, MONO_FONT, UI_FONT};
use crate::views::{render_host_icon_box, render_status_badge};
use fleet_core::{HostState, L10n, Language, format_duration_compact, format_menu_bar_summary};
use fleet_macos::open_rex_for_host;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

pub struct MenuBarPopoverView {
    controller: Entity<FleetController>,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl MenuBarPopoverView {
    pub fn new(
        controller: Entity<FleetController>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut subscriptions = Vec::new();
        subscriptions.push(cx.observe(&controller, |_, _, cx| cx.notify()));

        subscriptions.push(cx.observe_window_activation(window, |_, window, _| {
            if !window.is_window_active() {
                window.remove_window();
            }
        }));

        let ctrl_theme = controller.clone();
        subscriptions.push(cx.observe_window_appearance(window, move |_, window, cx| {
            let pref = ctrl_theme.read(cx).theme_preference;
            FleetTheme::resolve(window, pref).sync_kit_theme(cx);
            cx.notify();
        }));

        subscriptions.push(cx.subscribe_in(
            &controller,
            window,
            |this, _, event: &AppEvent, window, cx| {
                if matches!(event, AppEvent::ThemeChanged | AppEvent::LanguageChanged) {
                    let pref = this.controller.read(cx).theme_preference;
                    FleetTheme::resolve(window, pref).sync_kit_theme(cx);
                    cx.notify();
                }
            },
        ));

        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);

        Self {
            controller,
            focus_handle,
            _subscriptions: subscriptions,
        }
    }
}

impl Render for MenuBarPopoverView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ctrl = self.controller.read(cx);
        let pref = ctrl.theme_preference;
        let lang = ctrl.language;
        let theme = FleetTheme::resolve(window, pref);

        let (online, total) = ctrl.online_count();
        let probe_s = format!("{:.2}s", ctrl.probe_ms as f64 / 1000.0);
        let menu_summary = format_menu_bar_summary(&ctrl.hosts);
        let hosts = ctrl.hosts.clone();
        let active_jobs: Vec<(String, Option<String>, String, fleet_core::FleetJob)> = ctrl
            .hosts
            .iter()
            .flat_map(|h| {
                h.jobs
                    .iter()
                    .map(|j| (h.name.clone(), h.rex.clone(), h.ssh.clone(), j.clone()))
            })
            .collect();
        let hygiene_count = ctrl.total_hygiene_issues();
        let is_polling = ctrl.is_polling;

        let ctrl_lang = self.controller.clone();
        let ctrl_refresh = self.controller.clone();
        let ctrl_open = self.controller.clone();
        let ctrl_clean = self.controller.clone();
        let ctrl_run = self.controller.clone();

        div()
            .id("menubar-popover-root")
            .track_focus(&self.focus_handle)
            .w_full()
            .h_full()
            .bg(theme.surface)
            .border_1()
            .border_color(theme.border_strong)
            .rounded(px(12.0))
            .overflow_hidden()
            .flex()
            .flex_col()
            .font_family(UI_FONT)
            .text_color(theme.text)
            // Header
            .child(
                div()
                    .px(px(14.0))
                    .py(px(12.0))
                    .bg(theme.chrome_bg)
                    .border_b_1()
                    .border_color(theme.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                svg()
                                    .path(if theme.is_dark {
                                        icons::BRAND_DARK
                                    } else {
                                        icons::BRAND_LIGHT
                                    })
                                    .size(px(15.0)),
                            )
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::BOLD)
                                    .child("FLEET"),
                            )
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .child(format!("{online}/{total} · {probe_s}")),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id("pop-lang-btn")
                                    .px(px(7.0))
                                    .py(px(4.0))
                                    .rounded(px(6.0))
                                    .bg(theme.surface)
                                    .border_1()
                                    .border_color(theme.border)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.surface_hover))
                                    .font_family(MONO_FONT)
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text_secondary)
                                    .child(lang.badge())
                                    .on_click(move |_, _, cx| {
                                        ctrl_lang.update(cx, |c, cx| c.toggle_language(cx));
                                    }),
                            )
                            .child(
                                div()
                                    .id("pop-refresh-btn")
                                    .px(px(8.0))
                                    .py(px(4.0))
                                    .rounded(px(6.0))
                                    .bg(theme.surface)
                                    .border_1()
                                    .border_color(theme.border)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.surface_hover))
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .child(
                                        svg()
                                            .path(icons::REFRESH)
                                            .size(px(11.0))
                                            .text_color(theme.text_secondary),
                                    )
                                    .child(
                                        div()
                                            .font_family(MONO_FONT)
                                            .text_size(px(11.0))
                                            .text_color(theme.text_secondary)
                                            .child(if is_polling {
                                                "…"
                                            } else {
                                                L10n::pick(lang, "3с", "3s")
                                            }),
                                    )
                                    .on_click(move |_, _, cx| {
                                        ctrl_refresh.update(cx, |c, cx| c.refresh_status(cx));
                                    }),
                            ),
                    ),
            )
            // Menu bar summary strip
            .child(
                div()
                    .px(px(14.0))
                    .py(px(8.0))
                    .bg(theme.surface_subtle)
                    .border_b_1()
                    .border_color(theme.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(10.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_muted)
                            .child(L10n::pick(lang, "МЕНЮ-БАР", "MENU BAR")),
                    )
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text)
                            .child(menu_summary),
                    ),
            )
            // Scrollable Hosts + Active Jobs
            .child(
                div()
                    .id("popover-body-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    // Hosts list
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .children(hosts.iter().enumerate().map(|(idx, h)| {
                                let is_last = idx + 1 == hosts.len();
                                let ctrl_pick = self.controller.clone();
                                let host_name = h.name.clone();
                                let tight = h.is_disk_tight();

                                let line1 = if !h.reachable {
                                    L10n::pick(lang, "офлайн", "offline").to_string()
                                } else {
                                    format!(
                                        "CPU {}% · {:.1}/{:.0}G",
                                        h.display_cpu_pct(),
                                        h.ram_used_gb,
                                        h.ram_total_gb
                                    )
                                };

                                let line2 = if h.reachable {
                                    L10n::ssd_free_with_pct(lang, h.disk_free_gb, h.disk_used_pct)
                                } else {
                                    L10n::pick(lang, "диск —", "disk —").to_string()
                                };

                                div()
                                    .id(("pop-host-row", idx))
                                    .px(px(14.0))
                                    .py(px(10.0))
                                    .when(!is_last, |el| {
                                        el.border_b_1().border_color(theme.border_row)
                                    })
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.surface_hover))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .on_click(move |_, window, cx| {
                                        ctrl_pick.update(cx, |c, cx| {
                                            c.select_host(host_name.clone(), cx);
                                            c.request_open_main_window(cx);
                                        });
                                        window.remove_window();
                                    })
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .child(render_host_icon_box(h, 24.0, 14.0, &theme))
                                            .child(
                                                div()
                                                    .w(px(58.0))
                                                    .font_family(MONO_FONT)
                                                    .text_size(px(12.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme.text)
                                                    .child(h.name.clone()),
                                            )
                                            .child(render_status_badge(h.state, false, &theme)),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .items_end()
                                            .gap(px(2.0))
                                            .child(
                                                div()
                                                    .font_family(MONO_FONT)
                                                    .text_size(px(11.0))
                                                    .font_weight(if h.state == HostState::Exclusive {
                                                        FontWeight::SEMIBOLD
                                                    } else {
                                                        FontWeight::NORMAL
                                                    })
                                                    .text_color(if h.state == HostState::Exclusive {
                                                        theme.text
                                                    } else {
                                                        theme.text_secondary
                                                    })
                                                    .child(line1),
                                            )
                                            .child(
                                                div()
                                                    .font_family(MONO_FONT)
                                                    .text_size(px(10.0))
                                                    .font_weight(if tight {
                                                        FontWeight::MEDIUM
                                                    } else {
                                                        FontWeight::NORMAL
                                                    })
                                                    .text_color(if tight {
                                                        theme.amber.fg
                                                    } else {
                                                        theme.text_muted
                                                    })
                                                    .child(line2),
                                            ),
                                    )
                            })),
                    )
                    // Active Jobs section
                    .child(
                        div()
                            .px(px(14.0))
                            .py(px(12.0))
                            .bg(theme.active_job_bg)
                            .border_t_1()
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
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(if active_jobs.is_empty() {
                                                theme.text_muted
                                            } else {
                                                theme.orange.fg
                                            })
                                            .child(match lang {
                                                Language::Ru => format!(
                                                    "АКТИВНЫЕ ЗАДАЧИ · {}",
                                                    active_jobs.len()
                                                ),
                                                Language::En => {
                                                    format!("ACTIVE JOBS · {}", active_jobs.len())
                                                }
                                            }),
                                    ),
                            )
                            .child(if active_jobs.is_empty() {
                                div()
                                    .py(px(4.0))
                                    .text_size(px(11.5))
                                    .text_color(theme.text_muted)
                                    .child(L10n::pick(
                                        lang,
                                        "Активных задач fleet нет — все воркеры свободны.",
                                        "No active fleet jobs — all workers are idle.",
                                    ))
                                    .into_any_element()
                            } else {
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(7.0))
                                    .children(active_jobs.into_iter().enumerate().map(
                                        |(idx, (host_name, rex_name, ssh_name, job))| {
                                            let is_excl = job.exclusive;
                                            let ctrl_kill = self.controller.clone();
                                            let host_kill = host_name.clone();
                                            let id_kill = job.id.clone();
                                            let elapsed = format_duration_compact(job.elapsed_s);
                                            let caller = if job.caller.is_empty() {
                                                "user"
                                            } else {
                                                job.caller.as_str()
                                            };

                                            div()
                                                .relative()
                                                .overflow_hidden()
                                                .px(px(11.0))
                                                .py(px(8.0))
                                                .rounded(px(8.0))
                                                .bg(theme.surface)
                                                .border_1()
                                                .border_color(if is_excl {
                                                    theme.orange.border
                                                } else {
                                                    theme.border
                                                })
                                                .when(is_excl, |el| {
                                                    el.child(
                                                        div()
                                                            .absolute()
                                                            .left_0()
                                                            .top_0()
                                                            .bottom_0()
                                                            .w(px(3.0))
                                                            .bg(theme.orange.fg),
                                                    )
                                                })
                                                .flex()
                                                .flex_col()
                                                .gap(px(4.0))
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .justify_between()
                                                        .gap(px(8.0))
                                                        .child(
                                                            div()
                                                                .flex_1()
                                                                .min_w_0()
                                                                .font_family(MONO_FONT)
                                                                .text_size(px(11.5))
                                                                .font_weight(FontWeight::MEDIUM)
                                                                .text_color(theme.text)
                                                                .child(format!(
                                                                    "[{caller}] {}",
                                                                    job.label
                                                                )),
                                                        )
                                                        .child(
                                                            div()
                                                                .font_family(MONO_FONT)
                                                                .text_size(px(10.5))
                                                                .font_weight(FontWeight::MEDIUM)
                                                                .text_color(if is_excl {
                                                                    theme.orange.fg
                                                                } else {
                                                                    theme.blue.fg
                                                                })
                                                                .child(elapsed),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .justify_between()
                                                        .child(
                                                            div()
                                                                .font_family(MONO_FONT)
                                                                .text_size(px(10.0))
                                                                .text_color(theme.text_muted)
                                                                .child(if is_excl {
                                                                    format!(
                                                                        "{host_name} · EXCLUSIVE"
                                                                    )
                                                                } else {
                                                                    format!("{host_name} · LIGHT")
                                                                }),
                                                        )
                                                        .child(
                                                            div()
                                                                .flex()
                                                                .items_center()
                                                                .gap(px(10.0))
                                                                .child(
                                                                    div()
                                                                        .id(("pop-rex-btn", idx))
                                                                        .cursor_pointer()
                                                                        .font_family(MONO_FONT)
                                                                        .text_size(px(10.5))
                                                                        .font_weight(
                                                                            FontWeight::MEDIUM,
                                                                        )
                                                                        .text_color(theme.blue.fg)
                                                                        .child("Rex")
                                                                        .on_click(move |_, _, _| {
                                                                            open_rex_for_host(
                                                                                rex_name.as_deref(),
                                                                                &ssh_name,
                                                                            );
                                                                        }),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .id(("pop-kill-btn", idx))
                                                                        .cursor_pointer()
                                                                        .font_family(MONO_FONT)
                                                                        .text_size(px(10.5))
                                                                        .font_weight(
                                                                            FontWeight::MEDIUM,
                                                                        )
                                                                        .text_color(theme.orange.fg)
                                                                        .child(L10n::pick(
                                                                            lang, "Стоп", "Kill",
                                                                        ))
                                                                        .on_click(
                                                                            move |_, _, cx| {
                                                                                ctrl_kill.update(
                                                                                    cx,
                                                                                    |c, cx| {
                                                                                        c.kill_job(
                                                                                            host_kill
                                                                                                .clone(),
                                                                                            id_kill
                                                                                                .clone(),
                                                                                            cx,
                                                                                        )
                                                                                    },
                                                                                );
                                                                            },
                                                                        ),
                                                                ),
                                                        ),
                                                )
                                        },
                                    ))
                                    .into_any_element()
                            }),
                    ),
            )
            // Footer Actions
            .child(
                div()
                    .px(px(14.0))
                    .py(px(10.0))
                    .bg(theme.chrome_bg)
                    .border_t_1()
                    .border_color(theme.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .id("pop-open-main")
                            .px(px(12.0))
                            .py(px(6.0))
                            .rounded(px(7.0))
                            .bg(theme.primary_btn_bg)
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.primary_btn_fg)
                            .child(L10n::pick(lang, "Открыть Fleet", "Open Fleet"))
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(10.0))
                                    .opacity(0.75)
                                    .child("⌘0"),
                            )
                            .on_click(move |_, window, cx| {
                                ctrl_open.update(cx, |c, cx| c.request_open_main_window(cx));
                                window.remove_window();
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id("pop-clean-btn")
                                    .px(px(9.0))
                                    .py(px(6.0))
                                    .rounded(px(7.0))
                                    .bg(theme.surface)
                                    .border_1()
                                    .border_color(theme.border)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.surface_hover))
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if hygiene_count > 0 {
                                        theme.amber.fg
                                    } else {
                                        theme.text_secondary
                                    })
                                    .child(if hygiene_count > 0 {
                                        format!(
                                            "{} {hygiene_count}",
                                            L10n::pick(lang, "Очистка", "Clean")
                                        )
                                    } else {
                                        L10n::pick(lang, "Очистка", "Clean").to_string()
                                    })
                                    .on_click(move |_, window, cx| {
                                        ctrl_clean.update(cx, |c, cx| {
                                            c.request_open_main_window(cx);
                                            c.open_clean_modal(cx);
                                        });
                                        window.remove_window();
                                    }),
                            )
                            .child(
                                div()
                                    .id("pop-run-btn")
                                    .px(px(10.0))
                                    .py(px(6.0))
                                    .rounded(px(7.0))
                                    .bg(theme.surface)
                                    .border_1()
                                    .border_color(theme.border)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.surface_hover))
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.text)
                                    .child(L10n::pick(lang, "+ Запуск", "+ Run"))
                                    .on_click(move |_, window, cx| {
                                        ctrl_run.update(cx, |c, cx| {
                                            c.request_open_main_window(cx);
                                            c.open_run_task_modal(None, cx);
                                        });
                                        window.remove_window();
                                    }),
                            ),
                    ),
            )
    }
}
