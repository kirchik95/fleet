use gpui_kit::{AssetSource, Result, SharedString, assets::Assets as KitAssets};
use std::borrow::Cow;

pub struct FleetAssets;

pub mod icons {
    pub const EDIT: &str = "fleet/edit.svg";
    pub const SEARCH: &str = "fleet/search.svg";
    pub const CLEAN: &str = "fleet/clean.svg";
    pub const BELL: &str = "fleet/bell.svg";
    pub const PLUG: &str = "fleet/plug.svg";
    pub const TERMINAL: &str = "fleet/terminal.svg";
    pub const SETTINGS: &str = "fleet/settings.svg";
    pub const MAP: &str = "fleet/map.svg";
    pub const MACHINES: &str = "fleet/machines.svg";
    pub const PULSE: &str = "fleet/pulse.svg";
    pub const CHART: &str = "fleet/chart.svg";
    pub const BACK: &str = "fleet/back.svg";
    pub const PANEL: &str = "fleet/panel.svg";
    pub const AUTO_SPARK: &str = "fleet/auto_spark.svg";
    pub const REFRESH: &str = "fleet/refresh.svg";
    pub const PLUS: &str = "fleet/plus.svg";
    pub const CLOSE: &str = "fleet/close.svg";
    pub const CHECK: &str = "fleet/check.svg";
    pub const UP: &str = "fleet/up.svg";
    pub const DOWN: &str = "fleet/down.svg";
    pub const FIT: &str = "fleet/fit.svg";
    pub const THEME_SUN: &str = "fleet/theme_sun.svg";
    pub const THEME_MOON: &str = "fleet/theme_moon.svg";
}

fn fleet_svg(path: &str) -> Option<&'static [u8]> {
    let svg: &'static str = match path {
        icons::SEARCH => {
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke="currentColor" fill="none" stroke-width="1.5" stroke-linecap="round"><circle cx="6.8" cy="6.8" r="4.9"/><path d="m10.5 10.5 3.8 3.8"/></svg>"#
        }
        icons::EDIT => {
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke="currentColor" fill="none" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="m2 14 1-4L11 2a2.1 2.1 0 0 1 3 3l-8 8zM9.5 3.5l3 3"/></svg>"#
        }
        icons::CLEAN => {
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke="currentColor" fill="none" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"><path d="M2 4h12M6 4V2h4v2M4 4l.6 10h6.8L12 4M6.5 7v4M9.5 7v4"/></svg>"#
        }
        icons::PLUG => {
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke="currentColor" fill="none" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="M5.5 1.5V5m5-3.5V5M2.5 5h11M4 5v2.5a4 4 0 0 0 8 0V5m-4 6.5v3"/></svg>"#
        }
        icons::BELL => {
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke="currentColor" fill="none" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"><path d="M2 12h12l-1.6-2V7A4.4 4.4 0 0 0 3.6 7v3ZM6.5 14q1.5 1.5 3 0M8 1v1"/></svg>"#
        }
        icons::TERMINAL => {
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke="currentColor" fill="none" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"><path d="m3 4 4 4-4 4m5 0h5"/></svg>"#
        }
        icons::SETTINGS => {
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke="currentColor" fill="none" stroke-width="1.3"><path d="M1 5h4m4 0h6M1 11h7m4 0h3"/><circle cx="7" cy="5" r="2"/><circle cx="10" cy="11" r="2"/></svg>"#
        }
        icons::MAP => {
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke="currentColor" fill="none" stroke-width="1.3"><circle cx="3" cy="8" r="2"/><circle cx="12" cy="3" r="2"/><circle cx="12" cy="13" r="2"/><path d="m5 7 5-3M5 9l5 3"/></svg>"#
        }
        icons::MACHINES => {
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke="currentColor" fill="none" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="M2 3h12v8H2zM6 14h4M8 11v3"/></svg>"#
        }
        icons::PULSE => {
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke="currentColor" fill="none" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="M1 8h3l2.5-6 3.2 12 2.2-6H15"/></svg>"#
        }
        icons::CHART => {
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke="currentColor" fill="none" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="M2 2v12h12M5 10V7m4 3V3m4 7V5"/></svg>"#
        }
        icons::BACK => {
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke="currentColor" fill="none" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="M10 3 5 8l5 5"/></svg>"#
        }
        icons::PANEL => {
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke="currentColor" fill="none" stroke-width="1.3"><rect x="2" y="2.5" width="12" height="11" rx="2"/><path d="M6 3v10"/></svg>"#
        }
        icons::AUTO_SPARK => {
            r#"<svg viewBox="0 0 16 16" xmlns="http://www.w3.org/2000/svg"><circle cx="8" cy="8" r="2.2" fill="currentColor"/><path d="M8 2v2.2M8 11.8V14M2 8h2.2M11.8 8H14M3.8 3.8l1.5 1.5M10.7 10.7l1.5 1.5M12.2 3.8l-1.5 1.5M5.3 10.7l-1.5 1.5" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/></svg>"#
        }
        icons::REFRESH => {
            r#"<svg viewBox="0 0 16 16" xmlns="http://www.w3.org/2000/svg"><path d="M13 4v3.5H9.5" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/><path d="M12.6 7.4A4.8 4.8 0 1 0 12.2 10.6" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/></svg>"#
        }
        icons::PLUS => {
            r#"<svg viewBox="0 0 14 14" xmlns="http://www.w3.org/2000/svg"><path d="M7 2.5v9M2.5 7h9" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/></svg>"#
        }
        icons::CLOSE => {
            r#"<svg viewBox="0 0 12 12" xmlns="http://www.w3.org/2000/svg"><path d="m3 3 6 6M9 3 3 9" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/></svg>"#
        }
        icons::CHECK => {
            r#"<svg viewBox="0 0 12 12" xmlns="http://www.w3.org/2000/svg"><path d="m2.2 6.2 2.4 2.4 5.2-5.2" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/></svg>"#
        }
        icons::UP => {
            r#"<svg viewBox="0 0 12 12" xmlns="http://www.w3.org/2000/svg"><path d="m2.5 7.7 3.5-3.5 3.5 3.5" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/></svg>"#
        }
        icons::DOWN => {
            r#"<svg viewBox="0 0 12 12" xmlns="http://www.w3.org/2000/svg"><path d="m2.5 4.3 3.5 3.5 3.5-3.5" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/></svg>"#
        }
        icons::FIT => {
            r#"<svg viewBox="0 0 16 16" xmlns="http://www.w3.org/2000/svg"><path d="M2.5 6V2.5H6M10 2.5h3.5V6M13.5 10v3.5H10M6 13.5H2.5V10" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></svg>"#
        }
        icons::THEME_SUN => {
            r#"<svg viewBox="0 0 16 16" xmlns="http://www.w3.org/2000/svg"><circle cx="8" cy="8" r="2.7" fill="none" stroke="currentColor" stroke-width="1.4"/><path d="M8 1.8v1.8M8 12.4v1.8M1.8 8h1.8M12.4 8h1.8M3.6 3.6l1.3 1.3M11.1 11.1l1.3 1.3M12.4 3.6l-1.3 1.3M4.9 11.1l-1.3 1.3" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/></svg>"#
        }
        icons::THEME_MOON => {
            r#"<svg viewBox="0 0 16 16" xmlns="http://www.w3.org/2000/svg"><path d="M12.8 9.8A5.2 5.2 0 0 1 6.2 3.2a5.2 5.2 0 1 0 6.6 6.6Z" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linejoin="round"/></svg>"#
        }
        _ => return None,
    };
    Some(svg.as_bytes())
}

impl AssetSource for FleetAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = fleet_svg(path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        KitAssets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        KitAssets.list(path)
    }
}
