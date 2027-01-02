//! A read-only view of the current task's checked forecast. It shares the map
//! layout and artwork, but never changes the dashboard, worker selection or zoom.
use super::*;
use crate::views::controls::{backdrop, modal_card};
use crate::views::duration;
use crate::views::run_task_sheet::ForecastMapState;

const WIDTH: f32 = 694.;
const HEIGHT: f32 = 712.;

fn viewport(layout: &Layout, window: &Window) -> (f32, f32) {
    let size = window.viewport_size();
    // Keep room for the backdrop, header and comparison when the window shrinks.
    let width = WIDTH.min(f32::from(size.width) - 36.);
    let height = (HEIGHT.min(f32::from(size.height) - 36.) - 156.).max(96.);
    (height, layout.fit(width, height).max(0.8))
}

impl MainWindowView {
    pub(crate) fn open_forecast_map(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ctrl = self.controller.read(cx);
        if ctrl.active_modal != ActiveModal::RunTask || self.run_form.forecast_map.is_some() {
            return;
        }
        self.run_form.discard_stale_reasons(ctrl, cx);
        let Some(f) = self.run_form.forecast_for_map(ctrl, cx) else {
            cx.notify();
            return;
        };
        let Some(index) = ctrl.hosts.iter().position(|h| h.name == f.recommended) else {
            return;
        };
        let layout = Layout::new(ctrl.hosts.len());
        let (height, scale) = viewport(&layout, window);
        let scroll = ScrollHandle::new();
        // A long fleet scrolls independently of the dashboard. Start at the suggestion.
        let y = layout.nodes[index].1 * scale - height / 2.;
        scroll.set_offset(point(px(0.), -px(y.max(0.))));
        self.run_form.forecast_map = Some(ForecastMapState {
            scroll,
            previous_focus: window.focused(cx),
        });
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    pub(in crate::views::main_window) fn close_forecast_map(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(map) = self.run_form.forecast_map.take()
            && self.controller.read(cx).active_modal == ActiveModal::RunTask
            && let Some(previous) = map.previous_focus
        {
            window.focus(&previous, cx);
        }
        cx.notify();
    }

    pub(in crate::views::main_window) fn render_forecast_map(
        &self,
        scroll: &ScrollHandle,
        theme: &FleetTheme,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let ctrl = self.controller.read(cx);
        let l = ctrl.language;
        let back = L10n::pick(l, "К задаче", "Back to task");
        let header = design::header(theme)
            .child(
                design::title(L10n::pick(l, "Прогноз на схеме", "Forecast on map"), theme).flex_1(),
            )
            .child(
                design::button("forecast-map-back", Action::Secondary, theme)
                    .debug_selector(|| "forecast-map-back".into())
                    .role(Role::Button)
                    .aria_label(back)
                    .aria_keyshortcuts("Escape")
                    .child(back)
                    .child(design::hint("Esc", theme))
                    .on_click(cx.listener(|view, _, window, cx| {
                        cx.stop_propagation();
                        view.close_forecast_map(window, cx);
                    })),
            );
        let mut card = modal_card("forecast-map-card", WIDTH, HEIGHT, theme).child(header);
        if let Some(f) = self.run_form.forecast_for_map(ctrl, cx) {
            let layout = Layout::new(ctrl.hosts.len());
            let (height, scale) = viewport(&layout, window);
            card = card
                .child(
                    div()
                        .id("forecast-map-viewport")
                        .h(px(height))
                        .min_h_0()
                        .overflow_scroll()
                        .track_scroll(scroll)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .min_w(px(layout.size.0 * scale))
                                .h(px(height.max(layout.size.1 * scale)))
                                .child(
                                    stage(ctrl.hosts.len(), scale)
                                        .child(routes(
                                            self.links(ctrl, Some(&f), scale),
                                            scale,
                                            theme,
                                        ))
                                        .child(self.machines(
                                            ctrl,
                                            Scene::Forecast(&f),
                                            theme,
                                            scale,
                                            cx,
                                        )),
                                ),
                        ),
                )
                .child(comparison(&f, ctrl, theme));
        } else {
            card = card.child(
                design::hint(
                    L10n::pick(
                        l,
                        "Прогноз устарел. Вернитесь к задаче и проверьте выбор машины ещё раз.",
                        "This forecast is out of date. Return to the task and check the worker selection again.",
                    ),
                    theme,
                )
                .debug_selector(|| "forecast-map-stale".into())
                .p(px(design::GUTTER))
                .text_color(theme.amber.fg),
            );
        }
        backdrop("forecast-map-backdrop", theme)
            .on_click(cx.listener(|view, _, window, cx| view.close_forecast_map(window, cx)))
            .child(card)
            .into_any_element()
    }
}

pub(super) fn caption(
    f: &MapForecast<'_>,
    host: &HostStatus,
    l: Language,
    theme: &FleetTheme,
    scale: f32,
) -> Option<Div> {
    let (label, ms, palette, id) = if host.name == f.recommended {
        (
            L10n::pick(l, "Рекомендуем", "Recommended"),
            f.recommended_ms,
            theme.green,
            "forecast-map-recommended",
        )
    } else if host.name == f.auto {
        (
            L10n::pick(l, "Авто", "Auto"),
            f.auto_ms,
            theme.blue,
            "forecast-map-auto",
        )
    } else {
        return None;
    };
    Some(
        div()
            .debug_selector(move || id.into())
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .w_full()
            .h(px(56. * scale))
            .rounded(px(9.))
            .border_1()
            .border_color(palette.bar)
            .bg(palette.bg)
            .text_color(palette.fg)
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(px(15. * scale.sqrt()))
            .child(div().max_w_full().truncate().child(host.title().to_owned()))
            .child(
                div()
                    .max_w_full()
                    .truncate()
                    .text_size(px(12. * scale.sqrt()))
                    .child(format!("{label} · {}", duration(ms, l))),
            ),
    )
}

fn comparison(f: &MapForecast<'_>, ctrl: &FleetController, theme: &FleetTheme) -> Div {
    let l = ctrl.language;
    let suggested = format!(
        "{} {} · {}",
        L10n::pick(l, "Рекомендуем", "Recommended"),
        ctrl.title(f.recommended),
        duration(f.recommended_ms, l)
    );
    let auto = format!(
        "{} · {} · {}",
        L10n::pick(l, "Авто", "Auto"),
        ctrl.title(f.auto),
        duration(f.auto_ms, l)
    );
    let savings = format!(
        "{} ≈ {}",
        L10n::pick(l, "Экономия", "Savings"),
        duration(f.savings_ms, l)
    );
    design::footer(theme)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap(px(4.))
                .child(
                    design::label(suggested, theme)
                        .truncate()
                        .text_color(theme.green.fg),
                )
                .child(design::hint(auto, theme).truncate()),
        )
        .child(
            design::label(savings, theme)
                .debug_selector(|| "forecast-map-savings".into())
                .flex_shrink_0()
                .px(px(12.))
                .py(px(8.))
                .bg(theme.green.bg)
                .text_color(theme.green.fg)
                .rounded(px(8.)),
        )
}
