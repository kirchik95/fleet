#[cfg(feature = "screenshots")]
pub(crate) mod catalog;
pub mod clean_sheet;
mod controls;
mod design;
mod groups;
mod job_progress;
mod parallel_sheet;
mod reservation;
mod row_list;
use main_window::art::Artwork;
pub mod hosts_sheet;
pub mod main_window;
pub mod menu_bar_popover;
pub mod run_task_sheet;

use crate::theme::FleetTheme;
use fleet_core::{L10n, Language};
use gpui_kit::*;

pub use main_window::MainWindowView;
pub use menu_bar_popover::MenuBarPopoverView;
pub(crate) const MENU_HEIGHT: f32 = 576.;

/// Localize only the number. Worker names and command arguments may contain dots.
pub(crate) fn number(lang: Language, value: impl std::fmt::Display) -> String {
    let text = value.to_string();
    match lang {
        Language::Ru => text.replace('.', ","),
        Language::En => text,
    }
}

pub(crate) fn decimal(lang: Language, value: f64) -> String {
    number(lang, format_args!("{value:.1}"))
}

pub(crate) fn duration(ms: u64, l: Language) -> String {
    if (1..1000).contains(&ms) {
        return format!("{ms} {}", L10n::pick(l, "мс", "ms"));
    }
    let value = format!("{}.{:03}", ms / 1000, ms % 1000);
    let value = value.trim_end_matches('0').trim_end_matches('.');
    format!("{} {}", number(l, value), L10n::pick(l, "с", "s"))
}

pub(crate) fn gib(lang: Language) -> &'static str {
    L10n::pick(lang, "ГиБ", "GiB")
}

fn mib(lang: Language) -> &'static str {
    L10n::pick(lang, "МиБ", "MiB")
}

fn mebibytes(lang: Language, bytes: u64) -> String {
    format!("{} {}", decimal(lang, bytes as f64 / 1_048_576.), mib(lang))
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
