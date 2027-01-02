mod health;
mod infrastructure;
mod stats;
pub(super) use infrastructure::infrastructure;
mod updates;
pub(super) use health::diagnostics;
pub(super) use stats::statistics;
pub(super) use updates::updates;

use crate::controller::{FleetController, HostsTab};
use crate::theme::{FleetTheme, MONO_FONT};
use fleet_core::L10n;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

type Owner = Entity<FleetController>;

pub(super) fn panel(t: &FleetTheme) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .gap(px(12.))
        .text_size(px(12.))
        .text_color(t.text_secondary)
}

fn row() -> Div {
    div().flex().items_center().gap(px(8.))
}

fn card(t: &FleetTheme) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(9.))
        .p(px(12.))
        .rounded(px(9.))
        .bg(t.surface_card)
        .border_1()
        .border_color(t.border)
}

fn heading(t: &FleetTheme, title: impl Into<String>) -> Div {
    div()
        .text_size(px(14.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t.text)
        .child(title.into())
}

fn note(t: &FleetTheme, text: impl Into<String>) -> Div {
    div()
        .text_size(px(11.))
        .text_color(t.text_muted)
        .child(text.into())
}

fn warning(t: &FleetTheme, text: impl Into<String>) -> Div {
    div()
        .p(px(10.))
        .rounded(px(7.))
        .bg(t.orange.bg)
        .text_color(t.orange.fg)
        .child(text.into())
}

fn action(
    owner: &Owner,
    t: &FleetTheme,
    id: impl Into<ElementId>,
    label: impl Into<String>,
    primary: bool,
    callback: impl Fn(&mut FleetController, &mut Context<FleetController>) + 'static,
) -> crate::views::design::FullClick {
    let owner = owner.clone();
    crate::views::design::full_click(div().id(id), true)
        .px(px(11.))
        .py(px(6.))
        .rounded(px(7.))
        .border_1()
        .border_color(if primary { t.primary_btn_bg } else { t.border })
        .bg(if primary { t.primary_btn_bg } else { t.surface })
        .text_color(if primary {
            t.primary_btn_fg
        } else {
            t.text_secondary
        })
        .hover(|s| {
            if primary {
                s.opacity(0.86)
            } else {
                s.bg(t.surface_hover)
            }
        })
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .flex_shrink_0()
        .child(label.into())
        .on_click(move |_, _, cx| owner.update(cx, |c, cx| callback(c, cx)))
}
