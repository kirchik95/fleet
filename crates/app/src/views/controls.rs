use super::design;
use crate::assets::icons;
use crate::controller::FleetController;
use crate::theme::{FleetTheme, MONO_FONT, UI_FONT};
use fleet_core::{HostStatus, L10n, Language};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::*;

pub(super) fn modal_backdrop(
    id: &'static str,
    controller: &Entity<FleetController>,
    theme: &FleetTheme,
) -> Stateful<Div> {
    let controller = controller.clone();
    backdrop(id, theme).on_click(move |_, _, cx| {
        controller.update(cx, |c, cx| c.close_modal(cx));
    })
}

pub(super) fn backdrop(id: &'static str, theme: &FleetTheme) -> Stateful<Div> {
    div()
        .id(id)
        .absolute()
        .inset_0()
        .p(px(18.))
        .occlude()
        .bg(theme.backdrop)
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
}

pub(super) const CARD_RADIUS: f32 = 16.;

pub(super) fn modal_card(
    id: &'static str,
    width: f32,
    height: f32,
    theme: &FleetTheme,
) -> impl IntoElement + ParentElement {
    div()
        .relative()
        .id(id)
        .w(px(width))
        .max_w_full()
        .min_h_0()
        .max_h(px(height))
        .rounded(px(CARD_RADIUS))
        .shadow_lg()
        .bg(theme.surface)
        .border_1()
        .border_color(theme.border)
        .overflow_hidden()
        .flex()
        .flex_col()
        .font_family(UI_FONT)
        .text_color(theme.text)
        .on_click(|_, _, cx| cx.stop_propagation())
        .with_animation(
            "sheet-entry",
            Animation::new(std::time::Duration::from_millis(design::SHEET_MS))
                .with_easing(|p| 1. - (1. - p).powi(3)),
            |el, p| el.top(px(12. * (1. - p))).opacity(0.55 + 0.45 * p),
        )
}

#[derive(Clone)]
struct DraggedMachine {
    name: String,
    title: SharedString,
    theme: FleetTheme,
    grab: Point<Pixels>,
}

impl Render for DraggedMachine {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // GPUI keeps the corner of the dragged element in place. Put the label at the pointer.
        div()
            .pl(self.grab.x + px(12.))
            .pt(self.grab.y + px(6.))
            .child(
                div()
                    .px(px(12.))
                    .py(px(6.))
                    .rounded(px(design::RADIUS))
                    .border_1()
                    .border_color(self.theme.amber.border)
                    .bg(self.theme.surface)
                    .shadow_md()
                    .font_family(UI_FONT)
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(self.theme.text)
                    .child(self.title.clone()),
            )
    }
}

/// Drop one machine on another to take its place in the shared order.
pub(super) fn movable(
    el: Stateful<Div>,
    controller: &Entity<FleetController>,
    name: &str,
    title: &str,
    theme: &FleetTheme,
) -> Stateful<Div> {
    let owner = controller.clone();
    let target = name.to_owned();
    let own = target.clone();
    let (border, bg) = (theme.amber.border, theme.amber.bg);
    let dragged = DraggedMachine {
        name: target.clone(),
        title: title.to_owned().into(),
        theme: *theme,
        grab: Point::default(),
    };
    el.on_drag(dragged, |machine, grab, _, cx| {
        cx.stop_propagation();
        cx.new(|_| DraggedMachine {
            grab,
            ..machine.clone()
        })
    })
    .can_drop(move |item, _, _| {
        item.downcast_ref::<DraggedMachine>()
            .is_some_and(|machine| machine.name != own)
    })
    .drag_over::<DraggedMachine>(move |style, _, _, _| style.bg(bg).border_color(border))
    .on_drop(move |machine: &DraggedMachine, _, cx| {
        owner.update(cx, |c, cx| c.move_host(&machine.name, &target, cx))
    })
}

pub(super) fn close_button(
    id: &'static str,
    controller: &Entity<FleetController>,
    theme: &FleetTheme,
) -> Stateful<Div> {
    let controller = controller.clone();
    div()
        .id(id)
        .size(px(30.))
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
                .size(px(14.))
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
        .text_size(px(12.))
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
        ctrl.active_modal = crate::controller::ActiveModal::StopJob {
            host: name.into(),
            job_id: id.into(),
        };
        cx.notify();
    }
}

/// Redraw after an edit. Submit the form on Enter.
pub(super) fn subscribe_inputs<'a, V: 'static>(
    inputs: impl IntoIterator<Item = &'a Entity<InputState>>,
    window: &mut Window,
    cx: &mut Context<V>,
    on_submit: fn(&mut V, &mut Window, &mut Context<V>),
) -> Vec<Subscription> {
    inputs
        .into_iter()
        .map(|input| {
            cx.subscribe_in(
                input,
                window,
                move |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { .. } => on_submit(this, window, cx),
                    _ => {}
                },
            )
        })
        .collect()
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
        .child(design::label(label.to_owned(), theme))
        .child(
            div()
                .h(px(design::CONTROL))
                .w_full()
                .px(px(10.0))
                .rounded(px(7.0))
                .bg(theme.surface_subtle)
                .border_1()
                .border_color(design::control_edge(theme))
                .flex()
                .items_center()
                .child(
                    div().flex_1().min_w_0().font_family(MONO_FONT).child(
                        Input::new(state)
                            .aria_label(label.to_owned())
                            .appearance(false)
                            .px_0()
                            .py_0()
                            .text_size(px(13.))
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
) -> design::FullClick {
    // If the state changes during a click, the click must not change it back.
    design::full_click(div().id((id, usize::from(checked))), true)
        .debug_selector(move || id.into())
        .px(px(12.0))
        .py(px(9.0))
        .rounded(px(8.0))
        .bg(theme.surface)
        .hover(|s| s.bg(theme.surface_subtle))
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
                .child(design::label(title.to_owned(), theme).line_height(phi()))
                .child(design::hint(subtitle.to_owned(), theme).line_height(phi())),
        )
        .child(design::switch(checked, theme))
}

pub(super) fn refresh_hint(l: Language, auto_refresh: bool) -> &'static str {
    match (l, auto_refresh) {
        (Language::Ru, true) => "Обновить · ⇧ + щелчок — пауза автообновления",
        (Language::Ru, false) => "Обновить · ⇧ + щелчок — включить автообновление",
        (Language::En, true) => "Refresh · Shift-click to pause auto-refresh",
        (Language::En, false) => "Refresh · Shift-click to resume auto-refresh",
    }
}

pub(super) fn mode_badge(demo: bool, lang: Language, theme: &FleetTheme) -> Div {
    let color = if demo { theme.neutral } else { theme.green };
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
