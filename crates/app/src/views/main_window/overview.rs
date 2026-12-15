use super::sidebar::{capacity, free_slots, summary};
use super::{Dashboard, MainWindowView};
use crate::assets::icons;
use crate::controller::{DockTab, FleetController};
use crate::theme::{FleetTheme, MONO_FONT};
use crate::views::controls::{can_stop_job, stop_job_if_current};
use crate::views::design::{self, Action};
use crate::views::{
    duration,
    reservation::{self, exclusive},
};
use fleet_core::{HistoryJob, HostState, HostStatus, L10n, Language, compact_cmd};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

fn title(project: &str, label: &str) -> String {
    if project.is_empty() {
        label.into()
    } else {
        format!("{project} / {label}")
    }
}

fn history_time(job: &HistoryJob, lang: Language, now: i64) -> String {
    let end = job.finished_at;
    if end <= 0 {
        return duration(lang, job.duration_s);
    }
    let day = match now / 86_400 - end / 86_400 {
        0 => L10n::pick(lang, "Сегодня", "Today"),
        1 => L10n::pick(lang, "Вчера", "Yesterday"),
        _ => return duration(lang, job.duration_s),
    };
    format!("{day}, {:02}:{:02} UTC", end / 3600 % 24, end / 60 % 60)
}

fn busy(h: &HostStatus) -> bool {
    exclusive(h) || h.occupied_slots() > 0 || h.state == HostState::Busy
}

impl MainWindowView {
    pub(super) fn render_overview(
        &self,
        theme: &FleetTheme,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let ctrl = self.controller.read(cx);
        let lang = ctrl.language;
        let size = window.viewport_size();
        let compact = size.width < px(1060.) || size.height < px(710.);
        let width = (f32::from(size.width) * 0.565).min(960.);
        let scale = ((width - 24.) / 620.)
            .min(((f32::from(size.height) - 260.) / 500.).max(0.7))
            .min(1.35);
        div()
            .flex()
            .size_full()
            .child(
                div()
                    .w(px(width))
                    .h_full()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .border_r_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(26.))
                            .h(px(if compact { 60. } else { 76. }))
                            .flex_shrink_0()
                            .child(
                                div()
                                    .text_size(px(23.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(L10n::pick(lang, "Мои машины", "My machines")),
                            )
                            .child(
                                self.add_machine(theme, lang)
                                    .border_1()
                                    .border_color(theme.border),
                            ),
                    )
                    .child(
                        div()
                            .id("map-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .items_center()
                            .child(div().flex_1())
                            .child(self.network(ctrl, theme, scale, cx))
                            .child(div().flex_1()),
                    )
                    .child(div().mx(px(26.)).child(summary(ctrl, theme, true))),
            )
            .child(self.activity(ctrl, theme, compact, cx))
    }

    fn network(
        &self,
        ctrl: &FleetController,
        theme: &FleetTheme,
        scale: f32,
        cx: &Context<Self>,
    ) -> Div {
        let count = ctrl.hosts.len();
        if count == 0 {
            return div()
                .text_color(theme.text_secondary)
                .text_size(px(14.))
                .child(ctrl.last_error.clone().unwrap_or_else(|| {
                    L10n::pick(
                        ctrl.language,
                        "Нет подключённых машин",
                        "No machines connected",
                    )
                    .into()
                }));
        }
        let layout = Layout::new(count);
        let selected = ctrl.selected_host_data();
        let links = layout
            .nodes
            .iter()
            .zip(&ctrl.hosts)
            .map(|(&at, h)| (at, h.reachable, busy(h)))
            .collect::<Vec<_>>();
        let hub = layout.hub;
        let laptop = layout.laptop;
        let amber = theme.amber.bar;
        let neutral = theme.text_muted;
        let muted = theme.border_strong;
        let routes = canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let pos = |(x, y): (f32, f32)| bounds.origin + point(px(x * scale), px(y * scale));
                let mut line = |start, end, color, width, dashed| {
                    let mut path = PathBuilder::stroke(px(width));
                    if dashed {
                        path = path.dash_array(&[px(4.), px(5.)]);
                    }
                    path.move_to(pos(start));
                    path.line_to(pos(end));
                    if let Ok(path) = path.build() {
                        window.paint_path(path, color);
                    }
                };
                let working = links.iter().any(|&(_, online, running)| online && running);
                line(
                    (laptop.0, laptop.1 + 55.),
                    hub,
                    if working { amber } else { neutral },
                    2.4,
                    false,
                );
                if count > 4 {
                    line(
                        (hub.0, links[0].0.1),
                        (hub.0, links[count - 1].0.1),
                        muted,
                        1.5,
                        false,
                    );
                }
                for &((x, y), online, active) in &links {
                    let color = if !online {
                        muted
                    } else if active {
                        amber
                    } else {
                        neutral
                    };
                    let weight = if active && online { 2.4 } else { 1.5 };
                    let from = if count > 4 { (hub.0, y) } else { hub };
                    line(from, (x, y), color, weight, !online);
                    if online && active && x - from.0 > 150. {
                        let dx = x - from.0;
                        let dy = y - from.1;
                        let len = dx.hypot(dy);
                        let tip = (from.0 + dx * 0.52, from.1 + dy * 0.52);
                        for sign in [-1., 1.] {
                            let end = (
                                tip.0 - (10. * dx + sign * 5. * dy) / len,
                                tip.1 - (10. * dy - sign * 5. * dx) / len,
                            );
                            line(tip, end, color, weight, false);
                        }
                    }
                }
            },
        )
        .absolute()
        .size_full();
        let place = |(x, y): (f32, f32), w: f32, h: f32| {
            div()
                .absolute()
                .left(px((x - w / 2.) * scale))
                .top(px((y - h / 2.) * scale))
                .w(px(w * scale))
                .flex()
                .flex_col()
                .items_center()
        };
        let lang = ctrl.language;
        let mut stage = div()
            .relative()
            .flex_shrink_0()
            .w(px(620. * scale))
            .h(px(layout.height * scale))
            .child(routes)
            .child(
                place(laptop, 216., 208.)
                    .child(img(self.art.laptop.clone()).size(px(208. * scale)))
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(L10n::pick(lang, "Ваш ноутбук", "Your laptop")),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.text_secondary)
                            .child(L10n::pick(lang, "Запуск задач", "Task launcher")),
                    ),
            )
            .child(
                place(hub, 76., 48.).child(
                    img(self.art.hub.clone())
                        .w(px(76. * scale))
                        .h(px(48. * scale)),
                ),
            );
        for (i, (h, at)) in ctrl.hosts.iter().zip(layout.nodes).enumerate() {
            let active = selected.is_some_and(|s| s.name == h.name);
            let name = h.name.clone();
            let top = at.1 < hub.1 && count <= 4;
            let side = if count > 4 {
                84.
            } else if i > 1 {
                106.
            } else {
                144.
            };
            let blocked = L10n::admission_hint(lang, h);
            let status = if let Some(reason) = blocked {
                reason
            } else if !h.reachable {
                L10n::pick(lang, "Нет связи", "Offline")
            } else if exclusive(h) {
                reservation::label(lang)
            } else if h.starting_jobs > 0 && h.jobs.is_empty() {
                L10n::pick(lang, "Запуск", "Starting")
            } else if !h.jobs.is_empty() {
                L10n::pick(lang, "В работе", "Running")
            } else if busy(h) {
                L10n::pick(lang, "Занята", "Busy")
            } else {
                L10n::pick(lang, "Свободна", "Available")
            };
            let narrow = scale < 0.93;
            let cap_height = if narrow { 46. } else { 56. };
            let caption = div()
                .h(px(cap_height))
                .justify_center()
                .rounded(px(9.))
                .when(active, |el| {
                    el.border_1()
                        .border_color(theme.amber.border)
                        .bg(theme.amber.bg)
                })
                .w_full()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(2.))
                .child(
                    div()
                        .max_w_full()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(15.))
                        .child(name.clone()),
                )
                .child(
                    div()
                        .max_w_full()
                        .truncate()
                        .font_family(MONO_FONT)
                        .text_size(px(if narrow { 10.5 } else { 11.5 }))
                        .text_color(if !h.reachable {
                            theme.text_muted
                        } else if busy(h) || blocked.is_some() {
                            theme.amber.fg
                        } else {
                            theme.green.fg
                        })
                        .child(if blocked.is_some() {
                            status.to_owned()
                        } else if h.reachable {
                            if narrow && exclusive(h) {
                                format!("{status} · {}%", h.display_cpu_pct())
                            } else {
                                format!("{status} · CPU {}%", h.display_cpu_pct())
                            }
                        } else {
                            L10n::pick(lang, "Нет связи", "Offline").into()
                        }),
                );
            let image = self.art.machine(ctrl, h, active, side * scale);
            let node = place(at, 206., side)
                .id(("map-node", i))
                .map(|el| reservation::with_hint(el, h, lang))
                .cursor_pointer()
                .hover(|s| s.bg(theme.surface_hover.opacity(0.65)))
                .rounded(px(12.))
                .when(!h.reachable, |el| el.opacity(0.6))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if active {
                        this.dashboard = Dashboard::Machines;
                    }
                    this.controller
                        .update(cx, |c, cx| c.select_host(name.clone(), cx));
                    cx.notify();
                }));
            stage = stage.child(if top {
                node.mt(-px(cap_height)).child(caption).child(image)
            } else {
                node.child(image).child(caption)
            });
        }
        stage
    }

    fn activity(
        &self,
        ctrl: &FleetController,
        theme: &FleetTheme,
        compact: bool,
        cx: &Context<Self>,
    ) -> Div {
        let lang = ctrl.language;
        let jobs = ctrl.all_active_jobs();
        let selected = ctrl.selected_host_data();
        let mut body = div()
            .id("map-activity")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(if compact { 7. } else { 12. }))
            .child(
                div()
                    .text_size(px(21.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .mb(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .flex_shrink_0()
                    .child(L10n::pick(lang, "В работе", "Running"))
                    .child(
                        div()
                            .rounded(px(5.))
                            .bg(theme.surface_code)
                            .text_color(theme.text_secondary)
                            .px(px(8.))
                            .py(px(2.))
                            .text_size(px(12.))
                            .child(jobs.len().to_string()),
                    ),
            )
            .when(jobs.is_empty(), |el| {
                el.child(
                    div()
                        .text_size(px(14.))
                        .text_color(theme.text_secondary)
                        .child(L10n::pick(lang, "Нет активных задач", "No running tasks")),
                )
            });
        for (i, (host, job)) in jobs.into_iter().enumerate() {
            let active = selected.is_some_and(|s| s.name == host.name);
            let open = self.controller.clone();
            let stop = self.controller.clone();
            let name = host.name.clone();
            let id = job.id.clone();
            let target = (name.clone(), id.clone());
            let can_stop = can_stop_job(ctrl, host, &id);
            body = body.child(
                div()
                    .flex_shrink_0()
                    .p(px(if compact { 11. } else { 16. }))
                    .flex()
                    .flex_col()
                    .gap(px(if compact { 6. } else { 9. }))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(theme.border)
                    .when(active, |el| {
                        el.border_color(theme.amber.border)
                            .bg(theme.amber.bg.opacity(0.55))
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .text_size(px(12.))
                            .font_family(MONO_FONT)
                            .child(div().size(px(7.)).flex_shrink_0().rounded_full().bg(
                                if host.reachable {
                                    theme.amber.bar
                                } else {
                                    theme.text_muted
                                },
                            ))
                            .child(
                                div()
                                    .max_w(px(if compact { 72. } else { 115. }))
                                    .min_w_0()
                                    .truncate()
                                    .child(name.clone()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(crate::theme::UI_FONT)
                                    .text_color(theme.text_secondary)
                                    .child(format!("· {}", capacity(host, lang, true))),
                            )
                            .child(div().flex_shrink_0().child(duration(lang, job.elapsed_s))),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(17.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title(&job.project, &job.label)),
                    )
                    .children(reservation::resources(
                        ("map-resources", i),
                        job,
                        lang,
                        theme,
                    ))
                    .child(
                        div()
                            .flex()
                            .gap(px(9.))
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(
                                design::button(("map-log", i), Action::Console, theme)
                                    .h(px(32.))
                                    .px(px(if compact { 9. } else { 13. }))
                                    .child(
                                        svg()
                                            .path(icons::TERMINAL)
                                            .size(px(15.))
                                            .text_color(rgb(0xFFFFFF)),
                                    )
                                    .child(L10n::pick(lang, "Открыть журнал", "Open log"))
                                    .on_click(move |_, _, cx| {
                                        open.update(cx, |c, cx| {
                                            c.inspect_job_log(name.clone(), id.clone(), cx)
                                        })
                                    }),
                            )
                            .child(
                                design::button(
                                    ("map-stop", i),
                                    if can_stop {
                                        Action::Danger
                                    } else {
                                        Action::Disabled
                                    },
                                    theme,
                                )
                                .h(px(32.))
                                .px(px(if compact { 9. } else { 13. }))
                                .child(div().size(px(9.)).bg(if can_stop {
                                    theme.orange.fg
                                } else {
                                    theme.text_muted
                                }))
                                .child(L10n::pick(lang, "Остановить", "Stop"))
                                .when(can_stop, |el| {
                                    el.on_click(move |_, _, cx| {
                                        stop.update(cx, |c, cx| {
                                            stop_job_if_current(c, &target.0, &target.1, cx)
                                        })
                                    })
                                }),
                            ),
                    ),
            );
        }
        body = body.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .mt(px(if compact { 6. } else { 16. }))
                .flex_shrink_0()
                .child(
                    div()
                        .text_size(px(17.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(L10n::pick(lang, "История", "History")),
                )
                .child(
                    div()
                        .id("map-all-jobs")
                        .cursor_pointer()
                        .text_size(px(13.))
                        .text_color(theme.text_secondary)
                        .child(L10n::pick(lang, "Все задачи ↗", "All tasks ↗"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dashboard = Dashboard::Machines;
                            this.controller
                                .update(cx, |c, cx| c.set_dock_tab(DockTab::History, cx));
                            cx.notify();
                        })),
                ),
        );
        if ctrl.history.is_empty() {
            body = body.child(div().text_size(px(13.)).text_color(theme.text_muted).child(
                L10n::pick(lang, "Нет завершённых задач", "No completed tasks"),
            ));
        }
        let now = fleet_core::monitor::timestamp();
        for (i, job) in ctrl.history.iter().take(3).enumerate() {
            let open = self.controller.clone();
            let host = job.host.clone();
            let id = job.id.clone();
            body = body.child(
                div()
                    .id(("map-history", i))
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(10.))
                    .pt(px(if compact { 6. } else { 12. }))
                    .border_t_1()
                    .border_color(theme.border)
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.surface_hover))
                    .child(
                        div()
                            .text_color(if job.exit_code == 0 {
                                theme.green.fg
                            } else {
                                theme.orange.fg
                            })
                            .child(if job.exit_code == 0 { "✓" } else { "×" }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(14.))
                            .child(title(&job.project, &job.label)),
                    )
                    .child(
                        div()
                            .max_w(px(95.))
                            .truncate()
                            .font_family(MONO_FONT)
                            .text_size(px(12.))
                            .text_color(theme.text_secondary)
                            .child(host.clone()),
                    )
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(12.))
                            .text_color(theme.text_secondary)
                            .flex_shrink_0()
                            .child(history_time(job, lang, now)),
                    )
                    .on_click(move |_, _, cx| {
                        open.update(cx, |c, cx| c.inspect_job_log(host.clone(), id.clone(), cx))
                    }),
            );
        }
        let run = self.controller.clone();
        let target = selected
            .filter(|h| free_slots(h) > 0 && ctrl.last_error.is_none())
            .map(|h| h.name.clone());
        let target_label = target
            .as_ref()
            .map(|name| format!("{} · {name}", L10n::pick(lang, "Машина", "Machine")))
            .unwrap_or_else(|| L10n::pick(lang, "Автовыбор машины", "Automatic selection").into());
        let cwd = compact_cmd(self.run_form.cwd_input.read(cx).value().trim());
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .p(px(if compact { 15. } else { 25. }))
            .gap(px(16.))
            .child(body)
            .child(
                div()
                    .flex_shrink_0()
                    .bg(rgb(design::CONSOLE))
                    .rounded(px(10.))
                    .p(px(if compact { 13. } else { 18. }))
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .text_color(rgb(0xFFFFFF))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(L10n::pick(lang, "Новая задача", "New task")),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_right()
                                    .font_family(MONO_FONT)
                                    .text_size(px(12.))
                                    .text_color(theme.accent())
                                    .child(target_label),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(MONO_FONT)
                                    .text_size(px(12.))
                                    .child(if cwd.is_empty() {
                                        L10n::pick(lang, "Выберите папку", "Choose a folder")
                                            .to_string()
                                    } else {
                                        cwd
                                    }),
                            )
                            .child(
                                design::button("map-launch", Action::Primary, theme)
                                    .h(px(34.))
                                    .child(L10n::pick(lang, "Настроить запуск", "Configure run"))
                                    .on_click(move |_, _, cx| {
                                        run.update(cx, |c, cx| {
                                            c.open_run_task_modal(target.clone(), cx)
                                        })
                                    }),
                            ),
                    ),
            )
    }
}

// Coordinates in a 620-unit stage. A vertical bus keeps large fleets scrollable.
struct Layout {
    hub: (f32, f32),
    laptop: (f32, f32),
    nodes: Vec<(f32, f32)>,
    height: f32,
}
impl Layout {
    fn new(count: usize) -> Self {
        if count <= 4 {
            Self {
                hub: (285., 248.),
                laptop: (113., 228.),
                height: 512.,
                nodes: [(485., 145.), (490., 342.), (283., 386.), (274., 124.)][..count].to_vec(),
            }
        } else {
            Self {
                hub: (280., 242.),
                laptop: (113., 222.),
                height: count as f32 * 160.,
                nodes: (0..count).map(|i| (480., 54. + 160. * i as f32)).collect(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Layout;
    #[test]
    fn all_nodes_fit_the_scrollable_stage() {
        for count in 0..=32 {
            let stage = Layout::new(count);
            assert_eq!(stage.nodes.len(), count);
            for (x, y) in stage.nodes {
                assert!((101.0..=519.0).contains(&x));
                assert!(y > 0. && y < stage.height);
            }
        }
    }
}
