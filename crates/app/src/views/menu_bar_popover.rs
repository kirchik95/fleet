use super::controls::{can_stop_job, mode_badge, stale_banner, stop_job_if_current};
use super::{
    Artwork, decimal,
    design::{self, Action},
    gib, number,
};
use crate::actions::{CloseModal, RefreshNow, ToggleAutoRefresh};
use crate::assets::icons;
use crate::controller::HostsTab;
use crate::controller::{AppEvent, FleetController};
use crate::theme::{FleetTheme, MONO_FONT, UI_FONT};
use crate::views::reservation;
use fleet_core::{FleetJob, HostStatus, L10n, Language};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::collections::{BTreeMap, BTreeSet};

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
        // A silent launch can show tooltips here before the main window ever opens.
        FleetTheme::resolve(window, controller.read(cx).theme_preference).sync_kit_theme(cx);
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

    /// A click that acts on the controller and closes the popover.
    fn leave(
        &self,
        act: impl Fn(&mut FleetController, &mut Context<FleetController>) + 'static,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let controller = self.controller.clone();
        move |_, window, cx| {
            controller.update(cx, |c, cx| act(c, cx));
            window.remove_window();
        }
    }
}

type Jobs<'a> = Vec<(&'a HostStatus, &'a FleetJob)>;

#[derive(Default)]
struct Activity<'a> {
    groups: BTreeMap<(&'a str, &'a str), Jobs<'a>>,
    agents: BTreeSet<(&'a str, &'a str)>,
    projects: BTreeSet<&'a str>,
    jobs: usize,
    starting: usize,
}

impl<'a> Activity<'a> {
    fn collect(hosts: &'a [HostStatus], project: bool) -> Self {
        let mut a = Self::default();
        for host in hosts {
            a.starting += host.starting_jobs as usize;
            for job in &host.jobs {
                a.jobs += 1;
                let origin = (job.origin(), job.session.trim());
                let name = job.project.trim();
                if !origin.0.is_empty() {
                    a.agents.insert(origin);
                }
                if !name.is_empty() {
                    a.projects.insert(name);
                }
                let key = if project {
                    (name, "")
                } else if origin.0.is_empty() {
                    (job.caller.trim(), origin.1)
                } else {
                    origin
                };
                a.groups.entry(key).or_default().push((host, job));
            }
        }
        a
    }
}

fn caption(lang: Language, job: &FleetJob, project: bool) -> String {
    if project {
        return if job.project.trim().is_empty() {
            L10n::pick(lang, "Без проекта", "No project").into()
        } else {
            job.project.trim().into()
        };
    }
    let origin = match (job.origin(), job.caller.as_str()) {
        ("", "") => L10n::pick(lang, "Источник неизвестен", "Unknown source"),
        ("", _) => L10n::pick(lang, "Вручную", "Manual"),
        (name, _) => name,
    };
    format!("{origin}{}", job.session_tag())
}

fn warning(h: &HostStatus, l: Language) -> Option<String> {
    if h.transport == "disabled" {
        return None;
    }
    if !h.reachable {
        return Some(L10n::pick(l, "Нет свежих данных", "No fresh readings").into());
    }
    if h.disk_free_gb < h.effective_min_free_disk_gb() {
        return Some(format!(
            "{} {} {}",
            L10n::pick(l, "На диске осталось", "Disk space left"),
            decimal(l, h.disk_free_gb),
            gib(l)
        ));
    }
    None
}

fn resources(host: &HostStatus, lang: Language) -> String {
    let unit = gib(lang);
    let ram = decimal(lang, host.ram_used_gb);
    let disk = format!("{:.1}", host.disk_free_gb);
    let free = number(lang, disk.trim_end_matches(".0"));
    let label = L10n::pick(lang, "Своб.", "Free disk");
    format!(
        "RAM {ram}/{:.0} {unit} · {label} {free} {unit}",
        host.ram_total_gb
    )
}

fn label(t: &FleetTheme, value: impl Into<String>) -> Div {
    div()
        .text_size(px(11.5))
        .text_color(t.text_secondary)
        .truncate()
        .child(value.into())
}

fn lane() -> Div {
    div().flex().items_center().gap(px(8.))
}
fn line(t: &FleetTheme) -> Div {
    lane()
        .px(px(16.))
        .flex_shrink_0()
        .border_t_1()
        .border_color(t.border)
}
fn heading(t: &FleetTheme, value: impl Into<String>) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t.text)
        .child(value.into())
}

impl Render for MenuBarPopoverView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ctrl = self.controller.read(cx);
        let theme = FleetTheme::resolve(window, ctrl.theme_preference);
        let t = &theme;
        let l = ctrl.language;
        let hosts = &ctrl.hosts;
        let project = ctrl.group_by_project;
        let activity = Activity::collect(hosts, project);
        let (online, total) = ctrl.online_count();
        let free = ctrl.total_disk_free_gb();
        let unit = gib(l);
        let probe = number(l, format_args!("{:.2}", ctrl.probe_ms as f64 / 1000.));
        let summary = match l {
            Language::Ru => {
                format!("Свободно на дисках {free:.0} {unit} · Опрос {probe} с")
            }
            Language::En => format!("{free:.0} {unit} free · Poll time {probe} s"),
        };
        let refresh_hint = super::controls::refresh_hint(l, ctrl.auto_refresh);
        let refresh = self.controller.clone();
        let language = self.controller.clone();
        let grouping = self.controller.clone();
        let mut body = div()
            .id("popover-body-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col();
        for (i, h) in hosts.iter().enumerate() {
            if let Some(text) = warning(h, l) {
                let name = h.name.clone();
                body = body.child(
                    lane()
                        .id(("attention", i))
                        .px(px(16.))
                        .py(px(8.))
                        .flex_shrink_0()
                        .bg(t.amber.bg)
                        .text_color(t.amber.fg)
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.85))
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(h.title().to_owned()),
                        )
                        .child(div().flex_shrink_0().text_size(px(12.)).child(text))
                        .on_click(self.leave(move |c, cx| {
                            c.select_host(name.clone(), cx);
                            c.request_open_main_window(cx)
                        })),
                );
            }
        }
        body = body.child(
            line(t)
                .h(px(37.))
                .child(heading(
                    t,
                    if project {
                        L10n::pick(l, "Проекты", "Projects")
                    } else {
                        L10n::pick(l, "Активные задачи", "Active jobs")
                    },
                ))
                .child(
                    div()
                        .id("group-by")
                        .text_size(px(12.))
                        .cursor_pointer()
                        .text_color(t.blue.fg)
                        .hover(|s| s.opacity(0.75))
                        .child(if project {
                            L10n::pick(l, "По агентам ⇄", "By agent ⇄")
                        } else {
                            L10n::pick(l, "По проектам ⇄", "By project ⇄")
                        })
                        .on_click(move |_, _, cx| {
                            grouping.update(cx, |c, cx| {
                                c.group_by_project = !c.group_by_project;
                                cx.notify()
                            })
                        }),
                ),
        );
        if activity.jobs == 0 && activity.starting == 0 {
            body = body.child(div().px(px(16.)).py(px(10.)).child(label(
                t,
                L10n::pick(l, "Нет активных задач", "No active jobs"),
            )))
        }
        if activity.starting > 0 {
            body = body.child(div().px(px(16.)).child(label(
                t,
                format!(
                    "{} · {}",
                    L10n::pick(l, "Запускаются", "Starting"),
                    activity.starting
                ),
            )))
        }
        let mut index = 0;
        let mut captions = BTreeMap::<String, usize>::new();
        for jobs in activity.groups.values() {
            let mut group = caption(l, jobs[0].1, project);
            let occurrence = captions.entry(group.clone()).or_default();
            *occurrence += 1;
            if *occurrence > 1 {
                group.push_str(&format!(" ({occurrence})"));
            }
            body = body.child(
                lane()
                    .flex_shrink_0()
                    .bg(t.surface_subtle)
                    .px(px(16.))
                    .h(px(26.))
                    .child(div().size(px(6.)).rounded_full().bg(t.blue.bar))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(group),
                    )
                    .child(label(t, jobs.len().to_string())),
            );
            for (host, job) in jobs {
                body = body.child(self.job_row(ctrl, host, job, index, t));
                index += 1;
            }
        }
        body = body
            .child(
                line(t)
                    .h(px(34.))
                    .child(heading(t, L10n::pick(l, "Машины", "Workers")))
                    .child(label(
                        t,
                        L10n::pick(l, "CPU    /    Занято слотов", "CPU    /    Slots used"),
                    )),
            )
            .children(
                hosts
                    .iter()
                    .enumerate()
                    .map(|(i, h)| self.host_row(h, i, ctrl, t, cx.global::<Artwork>())),
            );

        div()
            .id("menubar-popover-root")
            .track_focus(&self.focus_handle)
            .on_action(|_: &CloseModal, window, _| window.remove_window())
            .on_action(cx.listener(|this, _: &RefreshNow, _, cx| {
                this.controller.update(cx, FleetController::refresh_status);
            }))
            .on_action(cx.listener(|this, _: &ToggleAutoRefresh, _, cx| {
                this.controller
                    .update(cx, FleetController::toggle_auto_refresh);
            }))
            .w_full()
            .h_full()
            .bg(t.surface)
            .border_1()
            .border_color(t.border_strong)
            .rounded(px(12.))
            .overflow_hidden()
            .flex()
            .flex_col()
            .font_family(UI_FONT)
            .text_size(px(13.))
            .text_color(t.text)
            .child(
                lane()
                    .px(px(16.))
                    .h(px(44.))
                    .flex_shrink_0()
                    .child(design::brand(t, 11.))
                    .child(design::title("Fleet", t).font_weight(FontWeight::BOLD))
                    .child(mode_badge(ctrl.client.is_demo(), l, t))
                    .child(div().flex_1())
                    .child(
                        div()
                            .size(px(7.))
                            .rounded_full()
                            .bg(if online == total && total > 0 {
                                t.green.bar
                            } else {
                                t.amber.bar
                            }),
                    )
                    .child(
                        label(
                            t,
                            format!("{online}/{total} {}", L10n::pick(l, "на связи", "online")),
                        )
                        .id("pop-online")
                        .tooltip(move |window, cx| Tooltip::new(summary.clone()).build(window, cx)),
                    )
                    .child(
                        div()
                            .id("pop-lang-btn")
                            .role(Role::Button)
                            .aria_label(L10n::pick(l, "Сменить язык", "Switch language"))
                            .cursor_pointer()
                            .text_size(px(11.))
                            .text_color(t.text_secondary)
                            .child(l.badge())
                            .on_click(move |_, _, cx| {
                                language.update(cx, |c, cx| c.toggle_language(cx))
                            }),
                    )
                    .child(
                        div()
                            .id("pop-refresh-btn")
                            .role(Role::Button)
                            .aria_label(refresh_hint)
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(4.))
                            .p(px(4.))
                            .cursor_pointer()
                            .rounded(px(4.))
                            .hover(|s| s.bg(t.surface_hover))
                            .when(!ctrl.auto_refresh, |btn| {
                                btn.child(
                                    label(t, L10n::pick(l, "Пауза", "Paused"))
                                        .debug_selector(|| "pop-paused".into())
                                        .text_color(t.amber.fg),
                                )
                            })
                            .child(svg().path(icons::REFRESH).size(px(15.)).text_color(
                                if ctrl.is_polling || !ctrl.auto_refresh {
                                    t.amber.fg
                                } else {
                                    t.text_secondary
                                },
                            ))
                            .tooltip(move |window, cx| Tooltip::new(refresh_hint).build(window, cx))
                            .on_click(move |ev, _, cx| {
                                refresh.update(cx, |c, cx| {
                                    if ev.modifiers().shift {
                                        c.toggle_auto_refresh(cx)
                                    } else {
                                        c.refresh_status(cx)
                                    }
                                })
                            }),
                    ),
            )
            .child(
                lane()
                    .px(px(16.))
                    .pb(px(10.))
                    .flex_shrink_0()
                    .child(label(
                        t,
                        format!(
                            "{} {}   /   {} {}   /   {} {}",
                            L10n::pick(l, "Задачи", "Jobs"),
                            activity.jobs,
                            L10n::pick(l, "Агенты", "Agents"),
                            activity.agents.len(),
                            L10n::pick(l, "Проекты", "Projects"),
                            activity.projects.len()
                        ),
                    ))
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("pop-settings")
                            .flex_shrink_0()
                            .text_size(px(11.5))
                            .cursor_pointer()
                            .text_color(t.blue.fg)
                            .child(L10n::pick(l, "Настройки", "Settings"))
                            .on_click(self.leave(|c, cx| {
                                c.request_open_main_window(cx);
                                c.open_hosts_modal(HostsTab::List, cx)
                            })),
                    )
                    .child(
                        div()
                            .id("pop-quit")
                            .flex_shrink_0()
                            .text_size(px(11.5))
                            .cursor_pointer()
                            .text_color(t.text_secondary)
                            .hover(|s| s.text_color(t.text))
                            .child(L10n::pick(l, "Выйти", "Quit"))
                            .tooltip(|window, cx| Tooltip::new("⌘Q").build(window, cx))
                            .on_click(self.leave(FleetController::request_quit)),
                    ),
            )
            .when(ctrl.last_error.is_some(), |d| d.child(stale_banner(l, t)))
            .child(body)
            .child(self.footer(ctrl, t))
            .with_animation(
                "popover-in",
                Animation::new(std::time::Duration::from_millis(130)),
                |el, p| el.opacity(0.45 + p * 0.55),
            )
    }
}

impl MenuBarPopoverView {
    fn host_row(
        &self,
        h: &HostStatus,
        i: usize,
        ctrl: &FleetController,
        t: &FleetTheme,
        art: &Artwork,
    ) -> Stateful<Div> {
        let l = ctrl.language;
        let name = h.name.clone();
        let pct = h.display_cpu_pct();
        let blocked = L10n::admission_hint(l, h)
            .or_else(|| (!h.reachable).then(|| L10n::pick(l, "Нет связи", "Offline")));
        let reserved = blocked.is_none() && reservation::exclusive(h);
        let slots = if h.reachable {
            format!("{}/{}", h.occupied_slots(), h.effective_max_jobs())
        } else {
            "—".into()
        };
        let meter = if let Some(mode) = blocked {
            label(t, mode).flex_1()
        } else {
            lane()
                .flex_1()
                .child(
                    div()
                        .flex_1()
                        .h(px(5.))
                        .rounded_full()
                        .bg(t.track_bg)
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(relative(pct.min(100) as f32 / 100.))
                                .rounded_full()
                                .bg(if pct >= 80 {
                                    t.amber.bar
                                } else {
                                    t.text_secondary
                                }),
                        ),
                )
                .child(
                    label(t, format!("{pct}%"))
                        .font_family(MONO_FONT)
                        .w(px(40.))
                        .flex()
                        .justify_end(),
                )
        };
        div()
            .id(("pop-host-row", i))
            .debug_selector(move || format!("pop-host-{i}"))
            .map(|el| reservation::with_hint(el, h, l))
            .flex()
            .flex_col()
            .gap(px(2.))
            .flex_shrink_0()
            .px(px(16.))
            .py(px(5.))
            .cursor_pointer()
            .hover(|s| s.bg(t.surface_hover))
            .child(
                lane()
                    .child(art.machine(ctrl, h, h.reachable && ctrl.selected_host == name, 23.))
                    .child(
                        div()
                            .w(px(84.))
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(h.title().to_owned()),
                    )
                    .child(meter)
                    .child(
                        label(t, slots)
                            .w(px(43.))
                            .font_family(MONO_FONT)
                            .flex()
                            .justify_end(),
                    ),
            )
            .when(h.reachable, |r| {
                r.child(
                    lane()
                        .pl(px(31.))
                        .when(reserved, |row| {
                            row.child(
                                label(t, reservation::label(l))
                                    .text_color(t.amber.fg)
                                    .flex_shrink_0(),
                            )
                        })
                        .child(label(t, resources(h, l)).text_size(px(11.))),
                )
            })
            .on_click(self.leave(move |c, cx| {
                c.select_host(name.clone(), cx);
                c.request_open_main_window(cx)
            }))
    }

    fn job_row(
        &self,
        ctrl: &FleetController,
        host: &HostStatus,
        job: &FleetJob,
        idx: usize,
        t: &FleetTheme,
    ) -> Div {
        let l = ctrl.language;
        let can_stop = can_stop_job(ctrl, host, &job.id);
        let job_id = job.id.clone();
        let host_name = host.name.clone();
        let key = (host.name.clone(), job.id.clone());
        let detail = caption(l, job, !ctrl.group_by_project);
        let title = if job.label.trim().is_empty() {
            L10n::pick(l, "Задача", "Job")
        } else {
            job.label.trim()
        };
        lane()
            .flex_shrink_0()
            .px(px(16.))
            .py(px(6.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(title.to_owned()),
                    )
                    .child(label(
                        t,
                        format!(
                            "{detail}  ·  {}{}",
                            host.title(),
                            if reservation::owns_lock(host, job) {
                                L10n::pick(l, "  ·  Резерв", "  ·  Reserved")
                            } else {
                                ""
                            }
                        ),
                    ))
                    .children(reservation::resources(("pop-resources", idx), job, l, t)),
            )
            .child(label(t, L10n::duration(l, job.elapsed_s)).font_family(MONO_FONT))
            .child(
                div()
                    .id(format!("pop-log-btn-{}/{}", host.name, job.id))
                    .role(Role::Button)
                    .aria_label(format!(
                        "{} · {title} · {} · {}",
                        L10n::pick(l, "Открыть журнал", "Open log"),
                        host.title(),
                        job.id
                    ))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(t.blue.fg)
                    .child(L10n::pick(l, "Журнал", "Log"))
                    .on_click(self.leave(move |c, cx| {
                        c.select_host(host_name.clone(), cx);
                        c.inspect_job_log(host_name.clone(), job_id.clone(), cx);
                        c.request_open_main_window(cx)
                    })),
            )
            .child(
                div()
                    .id(format!("pop-kill-btn-{}/{}", host.name, job.id))
                    .debug_selector(move || format!("pop-kill-btn-{idx}"))
                    // The same rule as in `design::button`.
                    .on_click(|_, _, _| {})
                    .text_size(px(12.))
                    .text_color(if can_stop { t.orange.fg } else { t.text_muted })
                    .child(L10n::pick(l, "Стоп", "Stop"))
                    .when(can_stop, |button| {
                        button
                            .role(Role::Button)
                            .aria_label(format!(
                                "{} · {title} · {} · {}",
                                L10n::pick(l, "Остановить задачу", "Stop job"),
                                host.title(),
                                job.id
                            ))
                            .cursor_pointer()
                            .on_click(self.leave(move |c, cx| {
                                stop_job_if_current(c, &key.0, &key.1, cx);
                                c.request_open_main_window(cx)
                            }))
                    }),
            )
    }

    fn footer(&self, ctrl: &FleetController, t: &FleetTheme) -> Div {
        let hygiene_count = ctrl.total_hygiene_issues();
        let lang = ctrl.language;
        let clean_hint = format!(
            "{} · {}",
            L10n::pick(lang, "Очистка", "Clean up"),
            L10n::issues_count(lang, hygiene_count)
        );
        design::footer(t)
            .bg(t.sidebar_bg)
            .px(px(14.))
            .gap(px(6.))
            .child(
                design::button("pop-open-main", Action::Secondary, t)
                    .px(px(9.))
                    .child("↗")
                    .child(L10n::pick(lang, "Открыть Fleet", "Open Fleet"))
                    .tooltip(|window, cx| Tooltip::new("⌘0").build(window, cx))
                    .on_click(self.leave(|c, cx| c.request_open_main_window(cx))),
            )
            .child(
                design::button("pop-clean-btn", Action::Secondary, t)
                    .role(Role::Button)
                    .aria_label(clean_hint.clone())
                    .px(px(7.))
                    .gap(px(4.))
                    .child(
                        svg()
                            .path(icons::CLEAN)
                            .size(px(15.))
                            .text_color(t.text_secondary),
                    )
                    .tooltip(move |window, cx| Tooltip::new(clean_hint.clone()).build(window, cx))
                    .when(hygiene_count > 0, |el| {
                        el.child(div().text_color(t.amber.fg).text_size(px(12.)).child(
                            if hygiene_count > 99 {
                                "99+".into()
                            } else {
                                hygiene_count.to_string()
                            },
                        ))
                    })
                    .on_click(self.leave(|c, cx| {
                        c.request_open_main_window(cx);
                        c.open_clean_modal(cx);
                    })),
            )
            .child(
                design::button("pop-run-btn", Action::Primary, t)
                    .debug_selector(|| "pop-run-btn".into())
                    .px(px(9.))
                    .child(
                        svg()
                            .path(icons::PLUS)
                            .size(px(14.))
                            .text_color(t.primary_btn_fg),
                    )
                    .child(L10n::pick(lang, "Новая задача", "New task"))
                    .on_click(self.leave(|c, cx| {
                        c.request_open_main_window(cx);
                        c.open_run_task_modal(None, cx);
                    })),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Activity, resources, warning};
    use fleet_core::{FleetJob, HostStatus, L10n, Language};

    #[test]
    fn menu_and_dashboard_use_the_same_units_and_decimal_separator() {
        let mut host = HostStatus {
            reachable: true,
            ram_used_gb: 26.4,
            ram_total_gb: 64.,
            disk_free_gb: 7.5,
            min_free_disk_gb: 8.,
            ..Default::default()
        };
        assert_eq!(
            resources(&host, Language::Ru),
            "RAM 26,4/64 ГиБ · Своб. 7,5 ГиБ"
        );
        assert_eq!(
            resources(&host, Language::En),
            "RAM 26.4/64 GiB · Free disk 7.5 GiB"
        );
        assert_eq!(
            warning(&host, Language::Ru).as_deref(),
            Some("На диске осталось 7,5 ГиБ")
        );
        assert_eq!(
            warning(&host, Language::En).as_deref(),
            Some("Disk space left 7.5 GiB")
        );
        host.disk_free_gb = 100.;
        assert!(resources(&host, Language::Ru).ends_with("100 ГиБ"));
    }

    #[test]
    fn grouping_uses_complete_ids_and_keeps_unknown_origins() {
        let mut h = HostStatus::default();
        for (caller, session, project) in [
            ("codex", "a-123456", "docs"),
            ("codex", "b-123456", "docs"),
            ("codex", "a-123456", "tests"),
            ("user", "", "tests"),
            ("", "", ""),
        ] {
            h.jobs.push(FleetJob {
                caller: caller.into(),
                session: session.into(),
                project: project.into(),
                ..Default::default()
            })
        }
        let hosts = [h];
        let by_agent = Activity::collect(&hosts, false);
        assert_eq!(
            (
                by_agent.agents.len(),
                by_agent.projects.len(),
                by_agent.jobs
            ),
            (2, 2, 5)
        );
        assert_eq!(by_agent.groups[&("Codex", "a-123456")].len(), 2);
        let by_project = Activity::collect(&hosts, true);
        assert_eq!(by_project.groups[&("docs", "")].len(), 2);
        assert_eq!(by_project.groups[&("", "")].len(), 1);
    }
    #[test]
    fn intentional_pause_is_not_a_connection_warning() {
        let mut h = HostStatus {
            transport: "disabled".into(),
            ..Default::default()
        };
        assert!(warning(&h, Language::En).is_none());
        h.transport = "ssh".into();
        assert!(warning(&h, Language::En).is_some());
        h.admission_blocked = Some("drain".into());
        assert_eq!(L10n::admission_hint(Language::En, &h), Some("Offline"));
        h.reachable = true;
        assert_eq!(L10n::admission_hint(Language::En, &h), Some("Drained"));
        h.min_free_disk_gb = 8.;
        h.disk_free_gb = 9.;
        assert!(warning(&h, Language::Ru).is_none());
        h.disk_free_gb = 7.;
        assert!(warning(&h, Language::Ru).is_some());
    }
}
