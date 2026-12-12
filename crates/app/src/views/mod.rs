pub mod clean_sheet;
mod controls;
pub mod hosts_sheet;
pub mod main_window;
pub mod menu_bar_popover;
pub mod run_task_sheet;

use crate::assets::icons;
use crate::theme::FleetTheme;
use fleet_core::{HostState, HostStatus};
use gpui_kit::*;

pub use main_window::MainWindowView;
pub use menu_bar_popover::MenuBarPopoverView;

fn host_column(name: &str, theme: &FleetTheme) -> Div {
    // Keep common machine names on one line. Longer names must stay fully visible.
    div()
        .w(px(96.0))
        .flex_shrink_0()
        .font_family(crate::theme::MONO_FONT)
        .text_size(px(11.0))
        .text_color(theme.text_muted)
        .child(name.to_owned())
}

pub fn host_icon_path(host: &HostStatus) -> &'static str {
    if host.is_linux_tower() {
        icons::PC_TOWER
    } else {
        match host.state {
            HostState::Idle => icons::MAC_MINI_IDLE,
            HostState::Light => icons::MAC_MINI_LIGHT,
            HostState::Busy | HostState::Exclusive => icons::MAC_MINI_BUSY,
            HostState::Offline => icons::MAC_MINI_OFFLINE,
        }
    }
}

pub fn render_host_icon_box(
    host: &HostStatus,
    size_px: f32,
    icon_px: f32,
    theme: &FleetTheme,
) -> Div {
    let (bg, border, stroke) = match host.state {
        HostState::Exclusive => (theme.orange.bg, theme.orange.border, theme.orange.fg),
        HostState::Busy => (theme.amber.bg, theme.amber.border, theme.amber.fg),
        HostState::Light => (theme.blue.bg, theme.blue.border, theme.blue.fg),
        HostState::Idle | HostState::Offline => {
            (theme.icon_box_bg, theme.icon_box_border, theme.icon_neutral)
        }
    };

    div()
        .size(px(size_px))
        .rounded(px(if size_px >= 28.0 { 7.0 } else { 6.0 }))
        .bg(bg)
        .border_1()
        .border_color(border)
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .child(
            svg()
                .path(host_icon_path(host))
                .size(px(icon_px))
                .text_color(stroke),
        )
}

pub fn render_status_badge(state: HostState, full: bool, theme: &FleetTheme) -> Div {
    let pal = theme.palette_for_state(state);
    let label = if full {
        state.full_badge()
    } else {
        state.short_badge()
    };

    let mut badge = div()
        .px(px(if full { 8.0 } else { 7.0 }))
        .py(px(if full { 3.0 } else { 2.0 }))
        .rounded(px(5.0))
        .bg(pal.bg)
        .border_1()
        .border_color(pal.border)
        .flex()
        .items_center()
        .gap(px(5.0))
        .flex_shrink_0();

    if full {
        badge = badge.child(div().size(px(6.0)).rounded_full().bg(pal.fg));
    }

    badge.child(
        div()
            .font_family(crate::theme::MONO_FONT)
            .text_size(px(10.0))
            .font_weight(FontWeight::BOLD)
            .line_height(px(12.0))
            .text_color(pal.fg)
            .child(label),
    )
}
