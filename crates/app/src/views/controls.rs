use crate::assets::icons;
use crate::controller::FleetController;
use crate::theme::{FleetTheme, MONO_FONT, UI_FONT};
use fleet_core::{HostStatus, L10n, Language};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

pub(super) fn modal_backdrop(
    id: &'static str,
    controller: &Entity<FleetController>,
    theme: &FleetTheme,
) -> Stateful<Div> {
    let controller = controller.clone();
    div()
        .id(id)
        .absolute()
        .inset_0()
        .bg(theme.backdrop)
        .flex()
        .items_center()
        .justify_center()
        .on_click(move |_, _, cx| {
            controller.update(cx, |c, cx| c.close_modal(cx));
        })
}

pub(super) fn modal_card(
    id: &'static str,
    width: f32,
    height: f32,
    theme: &FleetTheme,
) -> Stateful<Div> {
    div()
        .id(id)
        .w(px(width))
        .max_h(px(height))
        .rounded(px(12.0))
        .bg(theme.surface)
        .border_1()
        .border_color(theme.border_strong)
        .overflow_hidden()
        .flex()
        .flex_col()
        .font_family(UI_FONT)
        .text_color(theme.text)
        .on_click(|_, _, cx| cx.stop_propagation())
}

pub(super) fn close_button(
    id: &'static str,
    controller: &Entity<FleetController>,
    theme: &FleetTheme,
) -> Stateful<Div> {
    let controller = controller.clone();
    div()
        .id(id)
        .size(px(26.0))
        .rounded(px(6.0))
        .bg(theme.surface)
        .border_1()
        .border_color(theme.border)
        .cursor_pointer()
        .hover(|s| s.bg(theme.surface_hover))
        .flex()
        .items_center()
        .justify_center()
        .child(
            svg()
                .path(icons::CLOSE)
                .size(px(10.0))
                .text_color(theme.text_secondary),
        )
        .on_click(move |_, _, cx| {
            controller.update(cx, |c, cx| c.close_modal(cx));
        })
}

pub(super) fn stale_banner(lang: Language, theme: &FleetTheme) -> Div {
    div()
        .flex_shrink_0()
        .px(px(14.0))
        .py(px(6.0))
        .bg(theme.amber.bg)
        .text_color(theme.amber.fg)
        .text_size(px(11.0))
        .font_weight(FontWeight::MEDIUM)
        .child(L10n::pick(
            lang,
            "Данные устарели. Повторите опрос.",
            "Data is stale. Refresh to try again.",
        ))
}

pub(super) fn can_stop_job(ctrl: &FleetController, host: &HostStatus, id: &str) -> bool {
    ctrl.last_error.is_none() && !ctrl.busy_action && host.reachable && !id.is_empty()
}

// A refresh can complete after the row is rendered but before its click is handled.
pub(super) fn stop_job_if_current(
    ctrl: &mut FleetController,
    name: &str,
    id: &str,
    cx: &mut Context<FleetController>,
) {
    if ctrl.hosts.iter().any(|h| {
        h.name == name && can_stop_job(ctrl, h, id) && h.jobs.iter().any(|job| job.id == id)
    }) {
        ctrl.kill_job(name.into(), id.into(), cx);
    }
}

pub(super) fn render_input_field(
    label: &str,
    state: &Entity<InputState>,
    theme: &FleetTheme,
) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(5.0))
        .child(
            div()
                .font_family(MONO_FONT)
                .text_size(px(10.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text_muted)
                .child(label.to_string()),
        )
        .child(
            div()
                .h(px(36.0))
                .w_full()
                .px(px(10.0))
                .rounded(px(7.0))
                .bg(theme.surface_code)
                .border_1()
                .border_color(theme.border)
                .flex()
                .items_center()
                .child(
                    div().flex_1().min_w_0().font_family(MONO_FONT).child(
                        Input::new(state)
                            .appearance(false)
                            .px_0()
                            .py_0()
                            .text_size(px(12.0))
                            .line_height(px(16.0)),
                    ),
                ),
        )
}

pub(super) fn render_toggle_row(
    id: &'static str,
    title: &str,
    subtitle: &str,
    checked: bool,
    theme: &FleetTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(12.0))
        .py(px(9.0))
        .rounded(px(8.0))
        .bg(theme.surface_card)
        .border_1()
        .border_color(theme.border)
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .on_click(on_click)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.text)
                        .child(title.to_string()),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.text_muted)
                        .child(subtitle.to_string()),
                ),
        )
        .child(
            div()
                .w(px(34.0))
                .h(px(19.0))
                .p(px(2.0))
                .rounded_full()
                .bg(if checked {
                    theme.green.fg
                } else {
                    theme.track_bg
                })
                .flex()
                .items_center()
                .justify_end()
                .when(!checked, |el| el.justify_start())
                .flex_shrink_0()
                .child(div().size(px(15.0)).rounded_full().bg(rgb(0xFFFFFF))),
        )
}

pub(super) fn mode_badge(demo: bool, lang: Language, theme: &FleetTheme) -> Div {
    let color = if demo { theme.blue } else { theme.orange };
    div()
        .px(px(5.0))
        .py(px(2.0))
        .rounded(px(4.0))
        .bg(color.bg)
        .font_family(MONO_FONT)
        .text_size(px(10.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color.fg)
        .child(if demo {
            L10n::pick(lang, "ДЕМО", "DEMO")
        } else {
            "LIVE"
        })
}
