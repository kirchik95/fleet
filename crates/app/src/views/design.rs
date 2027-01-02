//! Fleet components shared by the dashboard, sheets and menu-bar window.
use crate::theme::{FleetTheme, MONO_FONT};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::time::Duration;

pub(super) const VIEW_MS: u64 = 170;
pub(super) const SHEET_MS: u64 = 190;
pub(super) const GUTTER: f32 = 24.;
pub(super) const CONTROL: f32 = 36.;
pub(super) const RADIUS: f32 = 8.;
pub(super) const PANEL_RADIUS: f32 = 12.;
pub(super) const CONSOLE: u32 = 0x191E24;

pub(super) fn control_edge(t: &FleetTheme) -> Hsla {
    rgb(if t.is_dark { 0x6E7C90 } else { 0x7C8997 }).into()
}

#[derive(Clone, Copy)]
pub(super) enum Action {
    Primary,
    Console,
    Secondary,
    Danger,
    ConfirmDanger,
    Disabled,
}

pub(super) fn button(id: impl Into<ElementId>, action: Action, t: &FleetTheme) -> FullClick {
    let (bg, ink, border, hover) = match action {
        Action::Primary => (
            t.accent(),
            t.primary_btn_fg,
            t.accent(),
            rgb(0xFFC665).into(),
        ),
        Action::Secondary => (t.surface, t.text, t.border, t.surface_hover),
        Action::Console => (
            rgb(CONSOLE).into(),
            rgb(0xFFFFFF).into(),
            t.border_strong,
            rgb(0x303740).into(),
        ),
        Action::Danger => (t.surface, t.orange.fg, t.orange.border, t.orange.bg),
        Action::ConfirmDanger => (
            rgb(0xB73822).into(),
            rgb(0xFFFFFF).into(),
            rgb(0xB73822).into(),
            rgb(0x982D1D).into(),
        ),
        Action::Disabled => (t.track_bg, t.text_muted, t.track_bg, t.track_bg),
    };
    full_click(div().id(id), !matches!(action, Action::Disabled))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(7.))
        .flex_shrink_0()
        .h(px(CONTROL))
        .px(px(14.))
        .rounded(px(RADIUS))
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(ink)
        .text_size(px(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .when(!matches!(action, Action::Disabled), |el| {
            el.cursor_pointer()
                .hover(move |s| s.bg(hover))
                .active(|s| s.opacity(0.76))
        })
}

/// Only a full click of the left mouse button acts, and only if the button was on at the press.
pub(super) fn full_click(button: Stateful<Div>, on: bool) -> FullClick {
    FullClick(button)
        // Without a click handler, GPUI keeps a press after the release and acts on a later one.
        .on_click(|_, _, _| {})
        // This cover gets a press before the button does, but after an open menu closes.
        .child(
            div()
                .absolute()
                .inset(px(-1.))
                .on_any_mouse_down(move |event, _, cx| {
                    if !on || event.button != MouseButton::Left {
                        cx.stop_propagation()
                    }
                }),
        )
}

pub(super) struct FullClick(Stateful<Div>);

impl StatefulInteractiveElement for FullClick {
    /// For GPUI, a release of any mouse button ends a press of the left one.
    fn on_click(self, act: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        Self(self.0.on_click(move |event, window, cx| {
            if !event.standard_click() {
                return cx.stop_propagation();
            }
            act(event, window, cx)
        }))
    }
}

impl InteractiveElement for FullClick {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.0.interactivity()
    }
}

impl Styled for FullClick {
    fn style(&mut self) -> &mut StyleRefinement {
        self.0.style()
    }
}

impl ParentElement for FullClick {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.0.extend(elements)
    }
}

impl IntoElement for FullClick {
    type Element = Stateful<Div>;
    fn into_element(self) -> Self::Element {
        self.0
    }
}

pub(super) fn choice(id: impl Into<ElementId>, selected: bool, t: &FleetTheme) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .h(px(32.))
        .px(px(10.))
        .rounded(px(RADIUS))
        .border_1()
        .cursor_pointer()
        .border_color(if selected { t.amber.border } else { t.border })
        .bg(if selected { t.amber.bg } else { t.surface })
        .text_color(if selected {
            t.amber.fg
        } else {
            t.text_secondary
        })
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .when(!selected, |el| el.hover(|s| s.bg(t.surface_hover)))
}

pub(super) fn title(text: impl Into<SharedString>, t: &FleetTheme) -> Div {
    div()
        .text_size(px(21.))
        .line_height(px(26.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t.text)
        .child(text.into())
}
pub(super) fn label(text: impl Into<SharedString>, t: &FleetTheme) -> Div {
    div()
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .line_height(px(17.))
        .text_color(t.text)
        .child(text.into())
}
pub(super) fn hint(text: impl Into<SharedString>, t: &FleetTheme) -> Div {
    div()
        .text_size(px(12.))
        .line_height(px(17.))
        .text_color(t.text_secondary)
        .child(text.into())
}
pub(super) fn panel(t: &FleetTheme) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .gap(px(10.))
        .rounded(px(PANEL_RADIUS))
        .bg(t.surface)
        .border_1()
        .border_color(t.border)
        .p(px(14.))
}
pub(super) fn console(text: impl Into<SharedString>, t: &FleetTheme) -> Div {
    div()
        .flex()
        .gap(px(10.))
        .px(px(15.))
        .py(px(12.))
        .rounded(px(10.))
        .bg(rgb(CONSOLE))
        .font_family(MONO_FONT)
        .text_size(px(12.))
        .line_height(px(18.))
        .text_color(rgb(0xEFF3F7))
        .child(div().text_color(t.accent()).child("$"))
        .child(div().flex_1().min_w_0().child(text.into()))
}
pub(super) fn footer(t: &FleetTheme) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .px(px(GUTTER))
        .py(px(14.))
        .border_t_1()
        .border_color(t.border)
}

pub(super) fn brand(t: &FleetTheme, side: f32) -> Div {
    let tile = |color| div().size(px(side)).rounded(px(2.)).bg(color);
    div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .flex_shrink_0()
        .child(
            div()
                .flex()
                .gap(px(2.))
                .child(tile(t.text))
                .child(tile(t.accent())),
        )
        .child(
            div()
                .flex()
                .gap(px(2.))
                .child(tile(t.icon_neutral))
                .child(tile(t.text_muted)),
        )
}

// GPUI retains progress per element ID. A polling refresh must not restart a transition.
pub(super) fn enter(id: impl Into<ElementId>, el: Div) -> impl IntoElement {
    el.with_animation(
        id,
        Animation::new(Duration::from_millis(VIEW_MS)).with_easing(|x| 1. - (1. - x).powi(3)),
        |el, p| el.opacity(0.35 + 0.65 * p).top(px((1. - p) * 6.)),
    )
}

pub(super) fn meter_fill(id: &'static str, ratio: f32, ink: Hsla) -> impl IntoElement {
    div().h_full().bg(ink).with_spring(
        id,
        SpringAnimation::new(SpringConfig::new(340., 37., 1.))
            .to(ratio.clamp(0., 1.))
            .with_epsilon(0.001),
        |bar, value| bar.w(relative(value.clamp(0., 1.))),
    )
}

pub(super) fn switch(checked: bool, t: &FleetTheme) -> Div {
    let motion = SpringAnimation::new(SpringConfig::new(700., 52., 1.))
        .to(px(if checked { 16. } else { 0. }))
        .with_epsilon(0.05);
    div()
        .w(px(38.))
        .h(px(22.))
        .flex_shrink_0()
        .p(px(3.))
        .rounded_full()
        .bg(if checked { t.accent() } else { control_edge(t) })
        .child(
            div()
                .relative()
                .size(px(16.))
                .rounded_full()
                .bg(if checked {
                    t.primary_btn_fg
                } else {
                    rgb(0xFFFFFF).into()
                })
                .with_spring("knob", motion, |el, x| el.left(x)),
        )
}

pub(super) fn heading(
    icon: &'static str,
    text: &'static str,
    detail: impl Into<SharedString>,
    t: &FleetTheme,
) -> Div {
    div()
        .flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .gap(px(12.))
        .child(
            div()
                .size(px(38.))
                .rounded(px(11.))
                .bg(t.amber.bg)
                .flex()
                .items_center()
                .justify_center()
                .child(svg().path(icon).size(px(20.)).text_color(t.amber.fg)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(title(text, t))
                .child(hint(detail, t).truncate()),
        )
}
pub(super) fn header(t: &FleetTheme) -> Div {
    div()
        .flex()
        .items_center()
        .flex_shrink_0()
        .gap(px(12.))
        .px(px(GUTTER))
        .py(px(17.))
        .border_b_1()
        .border_color(t.border)
}
