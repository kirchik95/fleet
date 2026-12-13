use super::controls::{mode_badge, stale_banner};
use super::{
    Artwork,
    design::{self, Action},
};
use crate::assets::icons;
use crate::controller::{AppEvent, FleetController};
use crate::theme::{FleetTheme, MONO_FONT, UI_FONT};
use fleet_core::{FleetJob, HostState, HostStatus, L10n, Language};
use gpui_kit::component::tooltip::Tooltip;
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
        Artwork::shared(cx);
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
        let online_label = match lang {
            Language::Ru => format!("{online} из {total} в сети"),
            Language::En => format!("{online} of {total} online"),
        };
        let free = ctrl.total_disk_free_gb();
        let probe = ctrl.probe_ms as f64 / 1000.;
        let summary = match lang {
            Language::Ru => {
                format!("Свободно на дисках {free:.0} ГБ · Опрос {probe:.2} с").replace('.', ",")
            }
            Language::En => format!("{free:.0} GB free · Poll time {probe:.2}s"),
        };
        let refresh_hint = match (lang, ctrl.auto_refresh) {
            (Language::Ru, true) => "Обновить · ⇧ + щелчок — пауза автообновления",
            (Language::Ru, false) => "Обновить · ⇧ + щелчок — включить автообновление",
            (Language::En, true) => "Refresh · Shift-click to pause auto-refresh",
            (Language::En, false) => "Refresh · Shift-click to resume auto-refresh",
        };
        let hosts = &ctrl.hosts;
        let jobs = ctrl.all_active_jobs();
        let job_count = jobs.len();
        let hygiene_count = ctrl.total_hygiene_issues();
        let clean_hint = format!(
            "{} · {}",
            L10n::pick(lang, "Очистка", "Clean up"),
            L10n::issues_count(lang, hygiene_count)
        );

        let ctrl_lang = self.controller.clone();
        let ctrl_refresh = self.controller.clone();
        let ctrl_open = self.controller.clone();
        let ctrl_clean = self.controller.clone();
        let ctrl_run = self.controller.clone();

        let art = cx.global::<Artwork>();
        let small = |id: &'static str| {
            div()
                .id(id)
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .h(px(28.))
                .px(px(5.))
                .text_color(theme.text_secondary)
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .hover(|s| s.bg(theme.surface_hover))
        };
        div()
            .id("menubar-popover-root")
            .track_focus(&self.focus_handle)
            .size_full()
            .rounded(px(14.))
            .overflow_hidden()
            .bg(theme.surface)
            .border_1()
            .border_color(theme.border)
            .flex()
            .flex_col()
            .font_family(UI_FONT)
            .text_color(theme.text)
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .h(px(60.))
                    .px(px(16.))
                    .gap(px(6.))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(design::brand(&theme, 11.))
                    .child(design::title("Fleet", &theme).font_weight(FontWeight::BOLD))
                    .child(mode_badge(ctrl.client.is_demo(), lang, &theme))
                    .child(
                        small("pop-lang-btn")
                            .child(lang.badge())
                            .on_click(move |_, _, cx| {
                                ctrl_lang.update(cx, |c, cx| c.toggle_language(cx))
                            }),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("pop-online")
                            .flex()
                            .min_w_0()
                            .items_center()
                            .gap(px(7.))
                            .child(div().size(px(7.)).flex_shrink_0().rounded_full().bg(
                                if ctrl.last_error.is_some() || online == 0 {
                                    theme.orange.fg
                                } else if online < total {
                                    theme.amber.bar
                                } else {
                                    theme.green.bar
                                },
                            ))
                            .child(
                                design::hint(online_label, &theme)
                                    .text_size(px(13.))
                                    .min_w_0()
                                    .truncate(),
                            )
                            .tooltip(move |window, cx| {
                                Tooltip::new(summary.clone()).build(window, cx)
                            }),
                    )
                    .child(
                        small("pop-refresh-btn")
                            .child(svg().path(icons::REFRESH).size(px(16.)).text_color(
                                if ctrl.is_polling || !ctrl.auto_refresh {
                                    theme.amber.fg
                                } else {
                                    theme.text_secondary
                                },
                            ))
                            .tooltip(move |window, cx| Tooltip::new(refresh_hint).build(window, cx))
                            .on_click(move |ev, _, cx| {
                                ctrl_refresh.update(cx, |c, cx| {
                                    if ev.modifiers().shift {
                                        c.toggle_auto_refresh(cx)
                                    } else {
                                        c.refresh_status(cx)
                                    }
                                })
                            }),
                    ),
            )
            .when(ctrl.last_error.is_some(), |el| {
                el.child(stale_banner(lang, &theme))
            })
            .child(
                div()
                    .id("popover-body-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .px(px(16.))
                    .children(
                        hosts
                            .iter()
                            .enumerate()
                            .map(|(i, h)| self.host_row(h, i, ctrl, &theme, art)),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .mt(px(19.))
                            .mb(px(8.))
                            .text_size(px(16.))
                            .line_height(px(21.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!(
                                "{} · {job_count}",
                                L10n::pick(lang, "В работе", "Running")
                            )),
                    )
                    .when(job_count == 0, |el| {
                        el.child(design::hint(
                            L10n::pick(lang, "Нет активных задач", "No active tasks"),
                            &theme,
                        ))
                    })
                    .children(
                        jobs.into_iter()
                            .enumerate()
                            .map(|(i, (host, job))| self.job_row(lang, host, job, i, &theme)),
                    ),
            )
            .child(
                design::footer(&theme)
                    .bg(theme.sidebar_bg)
                    .px(px(14.))
                    .gap(px(6.))
                    .child(
                        design::button("pop-open-main", Action::Secondary, &theme)
                            .px(px(9.))
                            .child("↗")
                            .child(L10n::pick(lang, "Открыть Fleet", "Open Fleet"))
                            .tooltip(|window, cx| Tooltip::new("⌘0").build(window, cx))
                            .on_click(move |_, w, cx| {
                                ctrl_open.update(cx, |c, cx| c.request_open_main_window(cx));
                                w.remove_window();
                            }),
                    )
                    .child(
                        design::button("pop-clean-btn", Action::Secondary, &theme)
                            .px(px(7.))
                            .gap(px(4.))
                            .child(
                                svg()
                                    .path(icons::CLEAN)
                                    .size(px(15.))
                                    .text_color(theme.text_secondary),
                            )
                            .tooltip(move |window, cx| {
                                Tooltip::new(clean_hint.clone()).build(window, cx)
                            })
                            .when(hygiene_count > 0, |el| {
                                el.child(div().text_color(theme.amber.fg).text_size(px(12.)).child(
                                    if hygiene_count > 99 {
                                        "99+".into()
                                    } else {
                                        hygiene_count.to_string()
                                    },
                                ))
                            })
                            .on_click(move |_, w, cx| {
                                ctrl_clean.update(cx, |c, cx| {
                                    c.request_open_main_window(cx);
                                    c.open_clean_modal(cx);
                                });
                                w.remove_window();
                            }),
                    )
                    .child(
                        design::button("pop-run-btn", Action::Primary, &theme)
                            .px(px(9.))
                            .child(
                                svg()
                                    .path(icons::PLUS)
                                    .size(px(14.))
                                    .text_color(theme.primary_btn_fg),
                            )
                            .child(L10n::pick(lang, "Новая задача", "New task"))
                            .on_click(move |_, w, cx| {
                                ctrl_run.update(cx, |c, cx| {
                                    c.request_open_main_window(cx);
                                    c.open_run_task_modal(None, cx);
                                });
                                w.remove_window();
                            }),
                    ),
            )
            .with_animation(
                "popover-in",
                Animation::new(std::time::Duration::from_millis(130)),
                |el, p| el.opacity(0.45 + p * 0.55),
            )
    }
}

fn availability(h: &HostStatus, lang: Language, t: &FleetTheme) -> (String, Hsla) {
    if !h.reachable {
        return (
            L10n::pick(lang, "Нет связи", "Offline").into(),
            t.text_muted,
        );
    }
    if h.state == HostState::Exclusive
        || h.exclusive_lock.is_some()
        || h.jobs.iter().any(|job| job.exclusive)
    {
        return (
            L10n::pick(lang, "Занята целиком", "Exclusive").into(),
            t.amber.fg,
        );
    }
    let total = h.effective_max_jobs() as usize;
    let free = total.saturating_sub(h.occupied_slots());
    let label = match lang {
        Language::Ru => format!("Свободно {free} из {total}"),
        Language::En => format!("{free} of {total} free"),
    };
    let color = if free == total {
        t.green.fg
    } else if free == 0 {
        t.amber.fg
    } else {
        t.text_secondary
    };
    (label, color)
}

fn elapsed(lang: Language, seconds: u64) -> String {
    let sec = L10n::pick(lang, "с", "s");
    let min = L10n::pick(lang, "мин", "min");
    let hour = L10n::pick(lang, "ч", "h");
    match seconds {
        0..60 => format!("{seconds} {sec}"),
        60..3600 => format!("{} {min} {:02} {sec}", seconds / 60, seconds % 60),
        _ => format!("{} {hour} {:02} {min}", seconds / 3600, seconds / 60 % 60),
    }
}

impl MenuBarPopoverView {
    fn host_row(
        &self,
        h: &HostStatus,
        i: usize,
        controller: &FleetController,
        t: &FleetTheme,
        art: &Artwork,
    ) -> Stateful<Div> {
        let ctrl = self.controller.clone();
        let lang = controller.language;
        let name = h.name.clone();
        let selected = h.reachable && controller.selected_host == name;
        let (status, color) = availability(h, lang, t);
        let info = if h.reachable {
            let ram = format!("{:.1}/{:.0}", h.ram_used_gb, h.ram_total_gb);
            let disk = h.disk_free_gb;
            match lang {
                Language::Ru => format!(
                    "{name} · Память {} ГБ · Свободно на диске {disk:.0} ГБ",
                    ram.replace('.', ",")
                ),
                Language::En => format!("{name} · RAM {ram} GB · {disk:.0} GB free on disk"),
            }
        } else {
            format!("{name} · {}", h.error.as_deref().unwrap_or(&status))
        };
        div()
            .id(("pop-host-row", i))
            .flex()
            .items_center()
            .flex_shrink_0()
            .gap(px(10.))
            .h(px(77.))
            .border_b_1()
            .border_color(t.border)
            .cursor_pointer()
            .hover(|s| s.bg(t.surface_hover))
            .tooltip(move |window, cx| Tooltip::new(info.clone()).build(window, cx))
            .child(art.machine(controller, h, selected, 48.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        design::label(name.clone(), t)
                            .text_size(px(16.))
                            .line_height(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate(),
                    )
                    .child(
                        design::hint(status, t)
                            .text_color(color)
                            .text_size(px(13.))
                            .truncate(),
                    ),
            )
            .when(h.reachable, |row| {
                let cpu = h.display_cpu_pct();
                row.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_shrink_0()
                        .w(px(106.))
                        .gap(px(9.))
                        .child(design::label(format!("CPU {cpu}%"), t).font_family(MONO_FONT))
                        .child(
                            div()
                                .h(px(5.))
                                .w_full()
                                .rounded_full()
                                .overflow_hidden()
                                .bg(t.track_subtle)
                                .child(
                                    div()
                                        .h_full()
                                        .w(relative(cpu as f32 / 100.))
                                        .rounded_full()
                                        .bg(if selected { t.amber.bar } else { t.text_muted }),
                                ),
                        ),
                )
            })
            .child(
                div()
                    .w(px(15.))
                    .flex_shrink_0()
                    .text_size(px(20.))
                    .text_color(t.text_secondary)
                    .child("›"),
            )
            .on_click(move |_, window, cx| {
                ctrl.update(cx, |c, cx| {
                    c.select_host(name.clone(), cx);
                    c.request_open_main_window(cx);
                });
                window.remove_window();
            })
    }

    fn job_row(
        &self,
        lang: Language,
        host: &HostStatus,
        job: &FleetJob,
        idx: usize,
        theme: &FleetTheme,
    ) -> Stateful<Div> {
        let ctrl_log = self.controller.clone();
        let name = host.name.clone();
        let id = job.id.clone();
        let mut meta = name.clone();
        if !job.caller.is_empty() {
            meta.push_str(&format!(" · {}", job.caller));
        }
        if job.exclusive {
            meta.push_str(L10n::pick(lang, " · Вся машина", " · Exclusive"));
        }
        let label = if job.project.is_empty() {
            job.label.clone()
        } else {
            format!("{} / {}", job.project, job.label)
        };
        let info = format!("{label} · {meta}");
        div()
            .id(("pop-log-btn", idx))
            .flex()
            .flex_col()
            .flex_shrink_0()
            .rounded(px(6.))
            .gap(px(5.))
            .py(px(8.))
            .cursor_pointer()
            .hover(|s| s.bg(theme.surface_hover))
            .tooltip(move |window, cx| Tooltip::new(info.clone()).build(window, cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .size(px(7.))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(theme.amber.bar),
                    )
                    .child(
                        design::label(label, theme)
                            .text_size(px(14.))
                            .min_w_0()
                            .flex_1()
                            .truncate(),
                    )
                    .child(
                        design::hint(elapsed(lang, job.elapsed_s), theme)
                            .text_size(px(13.))
                            .font_family(MONO_FONT)
                            .flex_shrink_0(),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .pl(px(15.))
                    .gap(px(8.))
                    .child(
                        design::hint(name.clone(), theme)
                            .text_size(px(13.))
                            .min_w_0()
                            .truncate(),
                    )
                    .child(design::hint("·", theme))
                    .child(
                        design::label(L10n::pick(lang, "Открыть журнал ↗", "Open log ↗"), theme)
                            .flex_shrink_0()
                            .text_color(theme.blue.fg),
                    ),
            )
            .on_click(move |_, w, cx| {
                ctrl_log.update(cx, |c, cx| {
                    c.inspect_job_log(name.clone(), id.clone(), cx);
                    c.request_open_main_window(cx);
                });
                w.remove_window();
            })
    }
}
