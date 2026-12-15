#[cfg(feature = "screenshots")]
pub(crate) mod catalog;
pub mod clean_sheet;
mod controls;
mod design;
mod reservation;
use fleet_core::{L10n, Language};
use main_window::art::Artwork;
pub mod hosts_sheet;
pub mod main_window;
pub mod menu_bar_popover;
pub mod run_task_sheet;

use crate::theme::FleetTheme;
use gpui_kit::*;

pub use main_window::MainWindowView;
pub use menu_bar_popover::MenuBarPopoverView;
pub(crate) const MENU_HEIGHT: f32 = 544.;

fn duration(lang: Language, seconds: u64) -> String {
    let sec = L10n::pick(lang, "с", "s");
    let min = L10n::pick(lang, "мин", "min");
    let hour = L10n::pick(lang, "ч", "h");
    match seconds {
        0..60 => format!("{seconds} {sec}"),
        60..3600 => format!("{} {min} {:02} {sec}", seconds / 60, seconds % 60),
        _ => format!("{} {hour} {:02} {min}", seconds / 3600, seconds / 60 % 60),
    }
}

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
