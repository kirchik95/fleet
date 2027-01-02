mod flow;
mod forecast;
mod layers;
mod queue;

pub(super) use layers::{Layers, Part};

use super::sidebar::{capacity, free_slots, summary};
use super::{Dashboard, MainWindowView};
use crate::assets::icons;
use crate::controller::activity::Flow;
use crate::controller::{ActiveModal, DockTab, FleetController};
use crate::theme::{FleetTheme, MONO_FONT};
use crate::views::controls::{can_stop_job, movable, stop_job_if_current};
use crate::views::design::{self, Action};
use crate::views::reservation::{self, exclusive};
use crate::views::run_task_sheet::{MapForecast, preview_available, selection_hint};
use chrono::TimeZone;
use fleet_core::{HistoryJob, HostState, HostStatus, L10n, Language, compact_cmd};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::time::Instant;

pub(super) fn title(project: &str, label: &str) -> String {
    if project.is_empty() {
        label.into()
    } else {
        format!("{project} / {label}")
    }
}

pub(super) fn caller(name: &str) -> &str {
    if name.is_empty() { "user" } else { name }
}

fn history_time(job: &HistoryJob, lang: Language, now: i64, zone: &impl TimeZone) -> String {
    let local = |at| zone.timestamp_opt(at, 0).single().map(|t| t.naive_local());
    // The history of a job can lack the time of its end.
    let (Some(end), Some(now), true) = (local(job.finished_at), local(now), job.finished_at > 0)
    else {
        return "—".into();
    };
    let day = match (now.date() - end.date()).num_days() {
        0 => L10n::pick(lang, "Сегодня", "Today"),
        1 => L10n::pick(lang, "Вчера", "Yesterday"),
        _ => L10n::pick(lang, "%d.%m", "%b %-d"),
    };
    end.format(&format!("{day}, %H:%M")).to_string()
}

fn busy(h: &HostStatus) -> bool {
    exclusive(h) || h.occupied_slots() > 0 || h.state == HostState::Busy
}

enum Scene<'a> {
    Activity(&'a queue::Load<'a>),
    Forecast(&'a MapForecast<'a>),
}

impl MainWindowView {
    pub(super) fn render_overview(
        &self,
        theme: &FleetTheme,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let ctrl = self.controller.read(cx);
        let size = window.viewport_size();
        let width = map_width(size);
        let scale = self.map_scale(size, ctrl.hosts.len());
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
                    .child(self.layers.show(Part::Heading, window))
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .child(self.map_pane(ctrl, theme, scale, window, cx))
                            .when(!ctrl.hosts.is_empty(), |el| {
                                el.child(self.layers.show(Part::Zoom, window))
                            }),
                    )
                    .child(div().mx(px(26.)).child(summary(ctrl, theme, true))),
            )
            .child(self.layers.show(Part::Activity, window))
    }

    /// The current state of one layer.
    fn draw(&self, part: Part, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let ctrl = self.controller.read(cx);
        let theme = &FleetTheme::resolve(window, ctrl.theme_preference);
        let size = window.viewport_size();
        let count = ctrl.hosts.len();
        let scale = self.map_scale(size, count);
        let queue = || queue::Load::new(&ctrl.queue);
        match part {
            Part::Titlebar => self
                .render_titlebar(size.width < px(1100.), theme, cx)
                .into_any_element(),
            Part::Heading => self.heading(ctrl.language, theme).into_any_element(),
            Part::Links => {
                let links = self.links(ctrl, None, scale);
                let signals = self
                    .animated(&links, window, cx)
                    .then(|| flow::Signals::new(&links, scale, theme));
                let routes = routes(links, scale, theme);
                // The markers are drawn after this layer, so they always follow these links.
                self.layers
                    .markers
                    .update(cx, |markers, cx| markers.set(signals, cx));
                centred(stage(count, scale).child(routes)).into_any_element()
            }
            Part::Machines => {
                let machines = self.machines(ctrl, Scene::Activity(&queue()), theme, scale, cx);
                centred(stage(count, scale).child(machines)).into_any_element()
            }
            Part::Zoom => self
                .zoom_controls(ctrl.language, theme, scale, count > 4, cx)
                .into_any_element(),
            Part::Activity => self
                .activity(ctrl, &queue(), theme, compact(size), cx)
                .into_any_element(),
        }
    }

    fn heading(&self, lang: Language, theme: &FleetTheme) -> Div {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_between()
            .px(px(26.))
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
            )
    }

    fn animated(&self, links: &Links, window: &Window, cx: &App) -> bool {
        let ctrl = self.controller.read(cx);
        (links.workers.iter().any(|link| link.step.is_some())
            || matches!(links.local, Some(Flow::Selecting | Flow::Submitting)))
            && window.is_window_active()
            && !cx.reduce_motion()
            && ctrl.auto_refresh
            && ctrl.active_modal == ActiveModal::None
            && ctrl.last_error.is_none()
    }

    /// Show the whole map by default. A pinch, ⌘ + scroll or the buttons set another scale.
    pub(super) fn map_scale(&self, window: Size<Pixels>, count: usize) -> f32 {
        self.map_zoom
            .unwrap_or_else(|| Layout::new(count).fit(map_width(window), map_height(window)))
    }

    /// Keep the point under the pointer in place. Buttons use the centre of the pane.
    pub(super) fn zoom_map(
        &mut self,
        factor: f32,
        at: Option<Point<Pixels>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let count = self.controller.read(cx).hosts.len();
        let old = self.map_scale(window.viewport_size(), count);
        let new = (old * factor).clamp(MIN_SCALE, MAX_SCALE);
        if (new - old).abs() < 0.001 {
            return;
        }
        let pane = self.map_scroll.bounds();
        let at = at.map_or(point(pane.size.width / 2., pane.size.height / 2.), |p| {
            p - pane.origin
        });
        let offset = self.map_scroll.offset();
        let stage = Layout::new(count).size;
        let axis = |at: Pixels, offset: Pixels, pane: Pixels, stage: f32| {
            zoomed_offset(at.into(), offset.into(), pane.into(), stage, old, new)
        };
        self.map_scroll.set_offset(point(
            px(axis(at.x, offset.x, pane.size.width, stage.0)),
            px(axis(at.y, offset.y, pane.size.height, stage.1)),
        ));
        self.map_zoom = Some(new);
        cx.notify();
    }

    fn map_pane(
        &self,
        ctrl: &FleetController,
        theme: &FleetTheme,
        scale: f32,
        window: &Window,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let stage = Layout::new(ctrl.hosts.len()).size;
        let mut pane = div()
            .id("map-scroll")
            .size_full()
            .flex()
            .overflow_scroll()
            .track_scroll(&self.map_scroll);
        // Pan a zoomed map in both directions at once.
        pane.style().allow_concurrent_scroll = Some(true);
        pane.child(
            div()
                .flex_grow(1.)
                .flex_shrink_0()
                .min_w(px(stage.0 * scale))
                .min_h(px(stage.1 * scale))
                .flex()
                .items_center()
                .justify_center()
                .on_pinch(cx.listener(|this, event: &PinchEvent, window, cx| {
                    cx.stop_propagation();
                    this.zoom_map(1. + event.delta, Some(event.position), window, cx);
                }))
                .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                    if event.modifiers.platform {
                        cx.stop_propagation();
                        let delta = event.delta.pixel_delta(window.line_height()).y;
                        let factor = (f32::from(delta) * 0.004).exp();
                        this.zoom_map(factor, Some(event.position), window, cx);
                    }
                }))
                .map(|el| {
                    if ctrl.hosts.is_empty() {
                        let queue = queue::Load::new(&ctrl.queue);
                        let auto =
                            queue.badge(None, &self.controller, ctrl.language, theme, scale.sqrt());
                        return el.child(no_machines(ctrl, theme).children(auto));
                    }
                    el.child(self.layers.show(Part::Links, window))
                        .child(self.layers.show_markers())
                        .child(self.layers.show(Part::Machines, window))
                }),
        )
    }

    fn zoom_controls(
        &self,
        lang: Language,
        theme: &FleetTheme,
        scale: f32,
        columns: bool,
        cx: &Context<Self>,
    ) -> Div {
        let part = |id: &'static str, enabled: bool| {
            div()
                .id(id)
                .h_full()
                .px(px(11.))
                .flex()
                .items_center()
                .justify_center()
                .text_color(if enabled {
                    theme.text
                } else {
                    theme.text_muted
                })
                .when(enabled, |el| {
                    el.cursor_pointer().hover(|s| s.bg(theme.surface_hover))
                })
        };
        let step = |id, sign, enabled, factor: f32| {
            part(id, enabled).text_size(px(16.)).child(sign).on_click(
                cx.listener(move |this, _, window, cx| this.zoom_map(factor, None, window, cx)),
            )
        };
        let fitted = self.map_zoom.is_none();
        let bar = div()
            .h(px(30.))
            .flex()
            .rounded(px(design::RADIUS))
            .border_1()
            .border_color(theme.border)
            .bg(theme.surface)
            .overflow_hidden()
            .occlude()
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .child(step("map-zoom-out", "−", scale > MIN_SCALE, 1. / 1.2))
            .child(
                part("map-zoom-fit", !fitted)
                    .border_l_1()
                    .border_r_1()
                    .border_color(theme.border)
                    .child(svg().path(icons::FIT).size(px(14.)).text_color(if fitted {
                        theme.text_muted
                    } else {
                        theme.text
                    }))
                    .tooltip(move |window, cx| {
                        Tooltip::new(L10n::pick(lang, "Показать все машины", "Show all machines"))
                            .build(window, cx)
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.map_zoom = None;
                        this.map_scroll.set_offset(Point::default());
                        cx.notify();
                    })),
            )
            .child(step("map-zoom-in", "+", scale < MAX_SCALE, 1.2));
        // Use the free space of the layout: below the hub or below the right machines.
        div()
            .size_full()
            .px(px(26.))
            .flex()
            .map(|el| {
                if columns {
                    el.justify_center()
                } else {
                    el.justify_end()
                }
            })
            .child(bar)
    }

    fn links(
        &self,
        ctrl: &FleetController,
        forecast: Option<&MapForecast<'_>>,
        scale: f32,
    ) -> Links {
        let layout = Layout::new(ctrl.hosts.len());
        let now = Instant::now();
        let mut workers = ctrl
            .hosts
            .iter()
            .enumerate()
            .map(|(i, h)| {
                let step = ctrl.map.worker(h, now).filter(|_| forecast.is_none());
                let gap = if step.is_some() { ARROW_GAP } else { 0. };
                Link {
                    route: layout.route(i, gap, |to| self.art.reach(ctrl, h, to)),
                    online: h.reachable,
                    step,
                    suggested: forecast.is_some_and(|f| f.recommended == h.name),
                }
            })
            .collect::<Vec<_>>();
        // Shared segments show the most important state.
        workers.sort_by_key(|link| (link.online, link.step.map(Flow::priority), link.suggested));
        Links {
            cable: layout.cable(scale),
            local: ctrl.map.local().filter(|_| forecast.is_none()),
            workers,
        }
    }

    fn machines(
        &self,
        ctrl: &FleetController,
        scene: Scene<'_>,
        theme: &FleetTheme,
        scale: f32,
        cx: &Context<Self>,
    ) -> Div {
        let (queue, comparison) = match scene {
            Scene::Activity(queue) => (Some(queue), None),
            Scene::Forecast(comparison) => (None, Some(comparison)),
        };
        let auto =
            queue.and_then(|q| q.badge(None, &self.controller, ctrl.language, theme, scale.sqrt()));
        let layout = Layout::new(ctrl.hosts.len());
        let selected = queue.and_then(|_| ctrl.selected_host_data());
        let now = Instant::now();
        let local = queue.and_then(|_| ctrl.map.local());
        let (hub, laptop) = (layout.hub, layout.laptop);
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
        // Text grows slower than the drawings, so names stay readable on a small map.
        let text = scale.sqrt();
        let name_size = px(15. * text);
        let mut machines = div()
            .absolute()
            .size_full()
            .child(
                place(laptop, 216., layout.laptop_side)
                    .child(img(self.art.laptop()).size(px(layout.laptop_side * scale)))
                    .child(
                        div()
                            .text_size(name_size)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(L10n::pick(lang, "Ваш ноутбук", "Your laptop")),
                    )
                    .when(auto.is_none(), |el| {
                        el.child(
                            div()
                                .text_size(px(12. * text))
                                .text_color(
                                    local.map_or(theme.text_secondary, |s| s.palette(theme).fg),
                                )
                                .child(local.map_or_else(
                                    || {
                                        if comparison.is_some() {
                                            L10n::pick(lang, "Новая задача", "New task")
                                        } else {
                                            L10n::pick(lang, "Запуск задач", "Task launcher")
                                        }
                                    },
                                    |s| s.label(lang),
                                )),
                        )
                    })
                    .children(auto),
            )
            .child(
                place(hub, 76., 48.)
                    .child(img(self.art.hub()).w(px(76. * scale)).h(px(48. * scale))),
            );
        let req = self.run_form.requirements(cx);
        let project = &self.run_form.project;
        let forecast =
            (comparison.is_none() && preview_available(ctrl, &req, project)).then_some(&req);
        let winner = forecast.and_then(|req| project.pick(req, &ctrl.hosts));
        for (i, (h, &at)) in ctrl.hosts.iter().zip(&layout.nodes).enumerate() {
            let active = selected.is_some_and(|s| s.name == h.name);
            let name = h.name.clone();
            let top = at.1 < hub.1 && layout.lanes.is_none();
            let side = layout.node_side(i);
            let blocked = L10n::admission_hint(lang, h);
            let step = match ctrl.map.worker(h, now).filter(|_| comparison.is_none()) {
                Some(Flow::Result(_, _)) if !h.jobs.is_empty() => Some(Flow::Running),
                step => step,
            };
            let status = if let Some(reason) = blocked {
                reason
            } else if !h.reachable {
                L10n::pick(lang, "Нет связи", "Offline")
            } else if exclusive(h) {
                reservation::label(lang)
            } else if let Some(step) = step {
                step.label(lang)
            } else if busy(h) {
                L10n::pick(lang, "Занята", "Busy")
            } else {
                L10n::pick(lang, "Свободна", "Available")
            };
            let narrow = scale < 0.93;
            let cap_height = (56. * scale).max(36.);
            let pending = queue.and_then(|q| q.badge(Some(h), &self.controller, lang, theme, text));
            let queued = pending.is_some();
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
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(name_size)
                        .child(div().min_w_0().truncate().child(h.title().to_owned()))
                        .children(pending),
                )
                .child(
                    div()
                        .max_w_full()
                        .truncate()
                        .font_family(MONO_FONT)
                        .text_size(px((11.5 * text).max(9.5)))
                        .text_color(if !h.reachable {
                            theme.text_muted
                        } else if blocked.is_some() || exclusive(h) {
                            theme.amber.fg
                        } else if let Some(step) = step {
                            step.palette(theme).fg
                        } else if busy(h) {
                            theme.amber.fg
                        } else {
                            theme.green.fg
                        })
                        .child(
                            if blocked.is_some() || (narrow && status.chars().count() > 8) {
                                status.to_owned()
                            } else if h.reachable {
                                if narrow && exclusive(h) {
                                    format!("{status} · {}%", h.display_cpu_pct())
                                } else {
                                    format!("{status} · CPU {}%", h.display_cpu_pct())
                                }
                            } else {
                                L10n::pick(lang, "Нет связи", "Offline").into()
                            },
                        ),
                );
            let caption = comparison
                .and_then(|f| forecast::caption(f, h, lang, theme, scale))
                .unwrap_or(caption);
            let lift = if top { -3. } else { 3. };
            let caption = caption.relative().with_spring(
                "selection-lift",
                SpringAnimation::new(SpringConfig::new(480., 38., 1.))
                    .to(px(if active { lift } else { 0. }))
                    .with_epsilon(0.05),
                |el, offset| el.top(offset),
            );
            // A local queue indicator stays readable while its worker is offline.
            let image = self
                .art
                .machine(ctrl, h, active, side * scale)
                .when(!h.reachable && queued, |img| img.opacity(0.6));
            let node = place(at, 206., side)
                .id(format!("map-node-{name}"))
                .rounded(px(12.))
                .when(!h.reachable && !queued, |el| el.opacity(0.6))
                .when(comparison.is_none(), |el| {
                    selection_hint(el, h, lang, forecast, project, winner)
                        .map(|el| movable(el, &self.controller, &h.name, h.title(), theme))
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.surface_hover.opacity(0.65)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if active {
                                this.set_dashboard(Dashboard::Machines, cx);
                            }
                            this.controller
                                .update(cx, |c, cx| c.select_host(name.clone(), cx));
                            cx.notify();
                        }))
                });
            machines = machines.child(if top {
                node.mt(-px(cap_height)).child(caption).child(image)
            } else {
                node.child(image).child(caption)
            });
        }
        machines
    }

    fn activity(
        &self,
        ctrl: &FleetController,
        queue: &queue::Load<'_>,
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
                    )
                    .when_some(
                        queue.summary(&self.controller, lang, theme),
                        |el, summary| el.child(div().flex_1()).child(summary),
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
                    .debug_selector(move || format!("map-job-{i}"))
                    .flex_shrink_0()
                    .p(px(if compact { 11. } else { 16. }))
                    .flex()
                    .flex_col()
                    .gap(px(if compact { 6. } else { 9. }))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(theme.border)
                    .id(format!("map-job-{name}/{id}"))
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
                                    .child(host.title().to_owned()),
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
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .child(L10n::duration(lang, job.elapsed_s)),
                            ),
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
                                design::button("map-log", Action::Console, theme)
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
                                    "map-stop",
                                    if can_stop {
                                        Action::Danger
                                    } else {
                                        Action::Disabled
                                    },
                                    theme,
                                )
                                .debug_selector(move || format!("map-stop-{i}"))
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
                            this.set_dashboard(Dashboard::Machines, cx);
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
            // Two stops at the same time can leave two records of one job.
            let newer = ctrl.history[..i].iter();
            let copy = newer
                .filter(|o| o.id == job.id && o.host == job.host)
                .count();
            let open = self.controller.clone();
            let host = job.host.clone();
            let id = job.id.clone();
            body = body.child(
                div()
                    .id(format!("map-history-{host}/{id}/{copy}"))
                    .debug_selector(move || format!("map-history-{i}"))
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
                            .child(ctrl.title(&host).to_owned()),
                    )
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(12.))
                            .text_color(theme.text_secondary)
                            .flex_shrink_0()
                            .child(history_time(job, lang, now, &chrono::Local)),
                    )
                    .on_click(move |_, _, cx| {
                        open.update(cx, |c, cx| c.inspect_job_log(host.clone(), id.clone(), cx))
                    }),
            );
        }
        let run = self.controller.clone();
        let launching = ctrl.map.launching();
        let target = selected
            .filter(|h| free_slots(h) > 0 && ctrl.last_error.is_none())
            .map(|h| h.name.clone());
        let target_label = target
            .as_ref()
            .map(|name| {
                format!(
                    "{} · {}",
                    L10n::pick(lang, "Машина", "Machine"),
                    ctrl.title(name)
                )
            })
            .unwrap_or_else(|| L10n::pick(lang, "Автовыбор машины", "Automatic selection").into());
        let cwd = compact_cmd(self.run_form.cwd_input.read(cx).value().trim());
        div()
            .size_full()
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
                                design::button(
                                    "map-launch",
                                    if launching {
                                        Action::Disabled
                                    } else {
                                        Action::Primary
                                    },
                                    theme,
                                )
                                .h(px(34.))
                                .child(if launching {
                                    L10n::pick(lang, "Подождите…", "Please wait…")
                                } else {
                                    L10n::pick(lang, "Настроить запуск", "Configure run")
                                })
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

/// The connection of a worker with the hub.
struct Link {
    route: Vec<Position>,
    online: bool,
    step: Option<Flow>,
    suggested: bool,
}

struct Links {
    /// Between the laptop and the hub.
    cable: [Position; 2],
    local: Option<Flow>,
    workers: Vec<Link>,
}

/// The area of the drawing. Its children use the coordinates of [`Layout`].
fn stage(count: usize, scale: f32) -> Div {
    let (width, height) = Layout::new(count).size;
    div()
        .relative()
        .flex_shrink_0()
        .w(px(width * scale))
        .h(px(height * scale))
}

fn centred(stage: Div) -> Div {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(stage)
}

fn no_machines(ctrl: &FleetController, theme: &FleetTheme) -> Div {
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(8.))
        .text_color(theme.text_secondary)
        .text_size(px(14.))
        .child(ctrl.last_error.clone().unwrap_or_else(|| {
            L10n::pick(
                ctrl.language,
                "Нет подключённых машин",
                "No machines connected",
            )
            .into()
        }))
}

fn routes(links: Links, scale: f32, theme: &FleetTheme) -> impl IntoElement + use<> {
    let Links {
        cable,
        local,
        workers,
    } = links;
    let trunk = local.or_else(|| workers.last().and_then(|link| link.step));
    let colors = *theme;
    let neutral = theme.text_muted;
    let muted = theme.border_strong;
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let pos = |(x, y): (f32, f32)| bounds.origin + point(px(x * scale), px(y * scale));
            let line = |window: &mut Window, points: &[(f32, f32)], color, width, dashed| {
                let mut path = PathBuilder::stroke(px(width));
                if dashed {
                    path = path.dash_array(&[px(4.), px(5.)]);
                }
                path.move_to(pos(points[0]));
                for (i, &at) in points.iter().enumerate().skip(1) {
                    if let Some(&next) = points.get(i + 1) {
                        path.line_to(pos(towards(at, points[i - 1], BEND)));
                        path.curve_to(pos(towards(at, next, BEND)), pos(at));
                    } else {
                        path.line_to(pos(at));
                    }
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            };
            line(
                window,
                &cable,
                trunk.map_or(neutral, |s| s.palette(&colors).bar),
                2.4,
                false,
            );
            for Link {
                route,
                online,
                step,
                suggested,
            } in &workers
            {
                let color = if !online {
                    muted
                } else if *suggested {
                    colors.green.bar
                } else {
                    step.map_or(neutral, |s| s.palette(&colors).bar)
                };
                let weight = if step.is_some() || *suggested {
                    2.4
                } else {
                    1.5
                };
                line(window, route, color, weight, !online);
                // Draw both directions near the worker, away from shared lanes.
                if let [.., from, tip] = route[..]
                    && let Some(step) = step
                    && *step != Flow::Running
                {
                    let (from, tip) = if step.inbound() {
                        (tip, towards(tip, from, 18.))
                    } else {
                        (from, tip)
                    };
                    let (dx, dy) = (tip.0 - from.0, tip.1 - from.1);
                    let len = dx.hypot(dy);
                    let wing = |sign: f32| {
                        pos((
                            tip.0 - (10. * dx + sign * 5. * dy) / len,
                            tip.1 - (10. * dy - sign * 5. * dx) / len,
                        ))
                    };
                    let mut path = PathBuilder::stroke(px(weight));
                    path.move_to(wing(-1.));
                    path.line_to(pos(tip));
                    path.line_to(wing(1.));
                    if let Ok(path) = path.build() {
                        window.paint_path(path, color);
                    }
                }
            }
        },
    )
    .absolute()
    .size_full()
}

const MIN_SCALE: f32 = 0.55;
const MAX_SCALE: f32 = 2.4;
/// The space between the tip of an arrow and the drawing of a machine.
const ARROW_GAP: f32 = 6.;

fn compact(window: Size<Pixels>) -> bool {
    window.width < px(1060.) || window.height < px(710.)
}

fn map_width(window: Size<Pixels>) -> f32 {
    (f32::from(window.width) * 0.565).min(960.)
}

/// The window without the title bar, the heading and the summary.
fn map_height(window: Size<Pixels>) -> f32 {
    f32::from(window.height) - 240.
}

const BEND: f32 = 14.;
type Position = (f32, f32);

struct FlowPath {
    points: Vec<Position>,
    length: f32,
}

fn mix(a: Position, b: Position, t: f32) -> Position {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
}

fn distance(a: Position, b: Position) -> f32 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

impl FlowPath {
    // Sample the same quadratic bends as the cable. Distance keeps the speed
    // steady on both long lanes and short corners when the map is zoomed.
    fn new(route: &[Position]) -> Self {
        let mut points = vec![route[0]];
        for turn in route.windows(3) {
            let a = towards(turn[1], turn[0], BEND);
            let b = towards(turn[1], turn[2], BEND);
            for step in 0..=6 {
                let t = step as f32 / 6.;
                points.push(mix(mix(a, turn[1], t), mix(turn[1], b, t), t));
            }
        }
        points.push(route[route.len() - 1]);
        let length = points.windows(2).map(|p| distance(p[0], p[1])).sum();
        Self { points, length }
    }

    fn at(&self, t: f32) -> Position {
        let mut remaining = t * self.length;
        for pair in self.points.windows(2) {
            let len = distance(pair[0], pair[1]);
            if remaining <= len && len > 0. {
                return mix(pair[0], pair[1], remaining / len);
            }
            remaining -= len;
        }
        self.points[self.points.len() - 1]
    }
}

/// Move `from` towards `to` by at most `length`. Rounded corners start and end there.
fn towards(from: (f32, f32), to: (f32, f32), length: f32) -> (f32, f32) {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let share = (length / dx.hypot(dy).max(1.)).min(0.5);
    (from.0 + dx * share, from.1 + dy * share)
}

/// Scroll offset on one axis that keeps the stage point under `at` after a scale change.
/// A stage smaller than the pane is centred.
fn zoomed_offset(at: f32, offset: f32, pane: f32, stage: f32, old: f32, new: f32) -> f32 {
    let margin = |scale: f32| ((pane - stage * scale) / 2.).max(0.);
    let on_stage = (at - offset - margin(old)) / old;
    let limit = (stage * new - pane).max(0.);
    (at - margin(new) - on_stage * new).clamp(-limit, 0.)
}

// Coordinates in stage units. Up to four machines surround the hub. Larger fleets use two
// columns with the laptop and the hub between them, in reading order.
struct Layout {
    size: (f32, f32),
    hub: (f32, f32),
    laptop: (f32, f32),
    laptop_side: f32,
    nodes: Vec<(f32, f32)>,
    /// Vertical cable runs next to the left and the right column.
    lanes: Option<(f32, f32)>,
}

impl Layout {
    const CELL: f32 = 170.;
    const NODE: f32 = 108.;

    fn new(count: usize) -> Self {
        if count <= 4 {
            return Self {
                size: (620., 512.),
                hub: (285., 248.),
                laptop: (113., 228.),
                laptop_side: 208.,
                nodes: [(485., 145.), (490., 342.), (283., 386.), (274., 124.)][..count].to_vec(),
                lanes: None,
            };
        }
        let rows = count.div_ceil(2);
        let size = (640., rows as f32 * Self::CELL);
        let middle = size.1 / 2.;
        let nodes = (0..count)
            .map(|i| {
                let left = i % 2 == 0;
                // An odd fleet has one machine less on the right. Centre that column.
                let shift = if left { 0 } else { count % 2 };
                (
                    if left { 103. } else { size.0 - 103. },
                    (i / 2) as f32 * Self::CELL + shift as f32 * Self::CELL / 2. + 57.,
                )
            })
            .collect();
        Self {
            size,
            hub: (size.0 / 2., middle + 80.),
            laptop: (size.0 / 2., middle - 110.),
            laptop_side: 156.,
            nodes,
            lanes: Some((222., size.0 - 222.)),
        }
    }

    fn fit(&self, width: f32, height: f32) -> f32 {
        ((width - 24.) / self.size.0)
            .min(height / self.size.1)
            .clamp(MIN_SCALE, 1.35)
    }

    fn node_side(&self, index: usize) -> f32 {
        match self.lanes {
            Some(_) => Self::NODE,
            None if index > 1 => 106.,
            None => 144.,
        }
    }

    /// The link between the laptop and the hub.
    fn cable(&self, scale: f32) -> [(f32, f32); 2] {
        let (x, y) = self.laptop;
        // The two-column layout keeps the caption of the laptop above the hub. The text shrinks
        // slower than the stage, so on a small map it takes more of the stage.
        let below = if self.lanes.is_some() {
            self.laptop_side / 2. + 50. / scale.sqrt()
        } else {
            55.
        };
        [(x, y + below), self.hub]
    }

    /// The link from the hub to a machine. It ends before the visible edge of the drawing.
    /// `reach` gives the distance from the centre of the drawing to that edge in a direction,
    /// as a share of the side.
    fn route(&self, index: usize, gap: f32, reach: impl Fn((f32, f32)) -> f32) -> Vec<(f32, f32)> {
        let (hub, node) = (self.hub, self.nodes[index]);
        let mut points = vec![hub];
        if let Some((left, right)) = self.lanes
            && (node.1 - hub.1).abs() >= 1.
        {
            let lane = if node.0 < hub.0 { left } else { right };
            points.extend([(lane, hub.1), (lane, node.1)]);
        }
        let from = points[points.len() - 1];
        let (dx, dy) = (from.0 - node.0, from.1 - node.1);
        let len = dx.hypot(dy);
        let to = (dx / len, dy / len);
        let distance = reach(to) * self.node_side(index) + gap;
        points.push((node.0 + to.0 * distance, node.1 + to.1 * distance));
        points
    }
}

/// The place of a machine and the size of the stage.
#[cfg(all(test, feature = "screenshots"))]
pub(super) fn node_for_test(count: usize, index: usize) -> ((f32, f32), (f32, f32)) {
    let layout = Layout::new(count);
    (layout.nodes[index], layout.size)
}

#[cfg(test)]
mod tests {
    // A glob import would replace the standard test attribute with the one of GPUI.
    use super::FlowPath;
    use super::{Layout, MIN_SCALE, history_time, zoomed_offset};
    use crate::controller::activity::MapActivity;
    use fleet_core::{HistoryJob, HostState, HostStatus, Language};
    use std::time::Instant;
    #[test]
    fn only_online_jobs_have_flow() {
        let map = MapActivity::default();
        let has_flow = |host: &HostStatus| map.worker(host, Instant::now()).is_some();
        let mut host = HostStatus {
            reachable: true,
            state: HostState::Busy,
            ..Default::default()
        };
        assert!(!has_flow(&host));
        host.state = HostState::Exclusive;
        assert!(!has_flow(&host));
        host.starting_jobs = 1;
        assert!(has_flow(&host));
        host.starting_jobs = 0;
        host.jobs.push(Default::default());
        assert!(has_flow(&host));
        host.reachable = false;
        assert!(!has_flow(&host));
    }

    #[test]
    fn marker_follows_both_rounded_bends_at_constant_speed() {
        let lane = FlowPath::new(&[(0., 0.), (100., 0.), (100., 200.), (200., 200.)]);
        let (x, y) = lane.at(0.25);
        assert!(x > 86. && x < 100. && y > 0. && y < 14.);
        assert!((lane.at(0.5).1 - 100.).abs() < 0.01);
        let (x, y) = lane.at(0.75);
        assert!(x > 100. && x < 114. && y > 186. && y < 200.);
        let cable = FlowPath::new(&[(2., 4.), (2., 10.)]);
        assert_eq!(cable.at(0.5), (2., 7.));
    }

    #[test]
    fn all_nodes_fit_the_stage_without_overlap() {
        for count in 0..=32 {
            let stage = Layout::new(count);
            assert_eq!(stage.nodes.len(), count);
            for (i, &(x, y)) in stage.nodes.iter().enumerate() {
                assert!(x >= 103. && x <= stage.size.0 - 101., "{count}: {x}");
                assert!(y > 0. && y < stage.size.1);
                // The link stops at the edge of the drawing, on the side of the previous point.
                let route = stage.route(i, 6., |_| 0.4);
                let [.., from, end] = route[..] else {
                    panic!("{route:?}")
                };
                let length = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).hypot(a.1 - b.1);
                let edge = stage.node_side(i) * 0.4 + 6.;
                assert!((length(end, (x, y)) - edge).abs() < 0.01, "{route:?}");
                assert!((length(from, end) + edge - length(from, (x, y))).abs() < 0.01);
                // An arrow and a rounded corner fit into the visible part.
                assert!(length(from, end) >= 30., "{count}: {route:?}");
                if count > 4 {
                    // The picture, then the caption below it.
                    assert!(y >= 54. && y + 54. + 56. <= stage.size.1);
                    for &(other_x, other_y) in &stage.nodes[..i] {
                        assert!(x != other_x || (y - other_y).abs() >= Layout::CELL);
                    }
                }
            }
        }
    }

    #[test]
    fn history_shows_the_day_and_time_of_the_local_zone() {
        let zone = chrono::FixedOffset::east_opt(2 * 3600).unwrap();
        // 09:00 on 27 December 2026 in this zone.
        let now = 1_798_354_800;
        let show = |finished_at| {
            let job = HistoryJob {
                finished_at,
                duration_s: 96,
                ..Default::default()
            };
            history_time(&job, Language::En, now, &zone)
        };
        assert_eq!(show(now), "Today, 09:00");
        // In UTC this job ended on the day before.
        assert_eq!(show(now - 8 * 3600 - 1800), "Today, 00:30");
        assert_eq!(show(now - 9 * 3600 - 60), "Yesterday, 23:59");
        assert_eq!(show(now - 34 * 3600), "Dec 25, 23:00");
        assert_eq!(show(0), "—");
    }

    #[test]
    fn the_default_window_shows_eight_machines_without_scrolling() {
        let (width, height) = (1160. * 0.565, 800. - 240.);
        for count in 1..=8 {
            let stage = Layout::new(count);
            let scale = stage.fit(width, height);
            assert!(stage.size.0 * scale <= width && stage.size.1 * scale <= height);
        }
        assert_eq!(Layout::new(40).fit(width, height), MIN_SCALE);
    }

    #[test]
    fn zoom_keeps_the_point_under_the_pointer() {
        // The stage is larger than the pane before and after the change.
        let (at, offset, pane, stage) = (200., -100., 400., 640.);
        let next = zoomed_offset(at, offset, pane, stage, 1., 1.5);
        assert_eq!((at - offset) * 1.5, at - next);
        // Back to a map that fits: no offset remains.
        assert_eq!(zoomed_offset(at, next, pane, stage, 1.5, 0.6), 0.);
        // From a centred map, the centre stays in the centre.
        let next = zoomed_offset(200., 0., pane, stage, 0.5, 1.);
        assert_eq!(next, -(stage - pane) / 2.);
    }
}
