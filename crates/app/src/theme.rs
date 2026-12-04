use fleet_core::{HostState, ThemePreference};
use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::{App, Hsla, Window, WindowAppearance, rgb, rgba};

pub const UI_FONT: &str = ".AppleSystemUIFont";
pub const MONO_FONT: &str = "JetBrains Mono";

#[derive(Debug, Clone, Copy)]
pub struct StatePalette {
    pub fg: Hsla,
    pub bg: Hsla,
    pub border: Hsla,
    pub bar: Hsla,
}

/// Exact palette tokens locked in Paper (`Fleet — macOS (GPUI)`):
/// - Light: Braun / Dieter Rams industrial concrete + signal orange
/// - Dark: Cockpit instrument panel + amber-orange LED
#[derive(Debug, Clone, Copy)]
pub struct FleetTheme {
    pub is_dark: bool,
    pub chrome_bg: Hsla,
    pub sidebar_bg: Hsla,
    pub surface: Hsla,
    pub surface_subtle: Hsla,
    pub surface_card: Hsla,
    pub surface_selected: Hsla,
    pub surface_hover: Hsla,
    pub surface_code: Hsla,
    pub surface_dock: Hsla,
    pub active_job_bg: Hsla,
    pub border: Hsla,
    pub border_strong: Hsla,
    pub border_row: Hsla,
    pub track_bg: Hsla,
    pub track_subtle: Hsla,
    pub text: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,
    pub icon_neutral: Hsla,
    pub icon_box_bg: Hsla,
    pub icon_box_border: Hsla,
    pub primary_btn_bg: Hsla,
    pub primary_btn_fg: Hsla,
    pub cta_bg: Hsla,
    pub cta_fg: Hsla,
    pub orange: StatePalette,
    pub green: StatePalette,
    pub blue: StatePalette,
    pub amber: StatePalette,
    pub neutral: StatePalette,
    pub backdrop: Hsla,
}

impl FleetTheme {
    pub fn resolve(window: &Window, pref: ThemePreference) -> Self {
        match pref {
            ThemePreference::Light => Self::light(),
            ThemePreference::Dark => Self::dark(),
            ThemePreference::System => match window.appearance() {
                WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::dark(),
                WindowAppearance::Light | WindowAppearance::VibrantLight => Self::light(),
            },
        }
    }

    pub fn light() -> Self {
        Self {
            is_dark: false,
            chrome_bg: rgb(0xF1F2F4).into(),
            sidebar_bg: rgb(0xF1F2F4).into(),
            surface: rgb(0xFFFFFF).into(),
            surface_subtle: rgb(0xF7F8FA).into(),
            surface_card: rgb(0xF7F8FA).into(),
            surface_selected: rgb(0xFFFFFF).into(),
            surface_hover: rgb(0xEEF0F4).into(),
            surface_code: rgb(0xF2EFEA).into(),
            surface_dock: rgb(0xFAFBFD).into(),
            active_job_bg: rgb(0xFDFBF9).into(),
            border: rgb(0xDDE1E7).into(),
            border_strong: rgb(0xC8CFD9).into(),
            border_row: rgb(0xECEFF3).into(),
            track_bg: rgb(0xEBEDF0).into(),
            track_subtle: rgb(0xE4E7EE).into(),
            text: rgb(0x14171D).into(),
            text_secondary: rgb(0x555D6D).into(),
            text_muted: rgb(0x7A8292).into(),
            icon_neutral: rgb(0x3D4452).into(),
            icon_box_bg: rgb(0xECEEF2).into(),
            icon_box_border: rgb(0xD8DCE3).into(),
            primary_btn_bg: rgb(0x14171D).into(),
            primary_btn_fg: rgb(0xFFFFFF).into(),
            cta_bg: rgb(0xE04F1A).into(),
            cta_fg: rgb(0xFFFFFF).into(),
            orange: StatePalette {
                fg: rgb(0xE04F1A).into(),
                bg: rgb(0xFDEEE8).into(),
                border: rgb(0xF5C7B6).into(),
                bar: rgb(0xE04F1A).into(),
            },
            green: StatePalette {
                fg: rgb(0x198754).into(),
                bg: rgb(0xE7F5EE).into(),
                border: rgb(0xBBE2CE).into(),
                bar: rgb(0x198754).into(),
            },
            blue: StatePalette {
                fg: rgb(0x225EC4).into(),
                bg: rgb(0xEBF2FC).into(),
                border: rgb(0xC5D9F8).into(),
                bar: rgb(0x225EC4).into(),
            },
            amber: StatePalette {
                fg: rgb(0xB86B00).into(),
                bg: rgb(0xFFF6E5).into(),
                border: rgb(0xF0D29A).into(),
                bar: rgb(0xB86B00).into(),
            },
            neutral: StatePalette {
                fg: rgb(0x555D6D).into(),
                bg: rgb(0xECEEF2).into(),
                border: rgb(0xD8DCE3).into(),
                bar: rgb(0x555D6D).into(),
            },
            backdrop: rgba(0x14171D66).into(),
        }
    }

    pub fn dark() -> Self {
        Self {
            is_dark: true,
            chrome_bg: rgb(0x101216).into(),
            sidebar_bg: rgb(0x101216).into(),
            surface: rgb(0x15181E).into(),
            surface_subtle: rgb(0x15181F).into(),
            surface_card: rgb(0x15181F).into(),
            surface_selected: rgb(0x1C2029).into(),
            surface_hover: rgb(0x1D222C).into(),
            surface_code: rgb(0x12151B).into(),
            surface_dock: rgb(0x12151A).into(),
            active_job_bg: rgb(0x181716).into(),
            border: rgb(0x242934).into(),
            border_strong: rgb(0x303747).into(),
            border_row: rgb(0x1F242E).into(),
            track_bg: rgb(0x262C38).into(),
            track_subtle: rgb(0x242934).into(),
            text: rgb(0xEEF1F6).into(),
            text_secondary: rgb(0x9BA4B5).into(),
            text_muted: rgb(0x6E788B).into(),
            icon_neutral: rgb(0xB6C0D2).into(),
            icon_box_bg: rgb(0x1D222C).into(),
            icon_box_border: rgb(0x2C3342).into(),
            primary_btn_bg: rgb(0xF2742C).into(),
            primary_btn_fg: rgb(0x101216).into(),
            cta_bg: rgb(0xF2742C).into(),
            cta_fg: rgb(0x101216).into(),
            orange: StatePalette {
                fg: rgb(0xF2742C).into(),
                bg: rgb(0x2E1D15).into(),
                border: rgb(0x5C3421).into(),
                bar: rgb(0xF2742C).into(),
            },
            green: StatePalette {
                fg: rgb(0x2CC87D).into(),
                bg: rgb(0x12281E).into(),
                border: rgb(0x1E4D37).into(),
                bar: rgb(0x2CC87D).into(),
            },
            blue: StatePalette {
                fg: rgb(0x5CA4FF).into(),
                bg: rgb(0x152336).into(),
                border: rgb(0x264266).into(),
                bar: rgb(0x5CA4FF).into(),
            },
            amber: StatePalette {
                fg: rgb(0xE8A631).into(),
                bg: rgb(0x2B2112).into(),
                border: rgb(0x57401C).into(),
                bar: rgb(0xE8A631).into(),
            },
            neutral: StatePalette {
                fg: rgb(0x9BA4B5).into(),
                bg: rgb(0x1D222C).into(),
                border: rgb(0x2C3342).into(),
                bar: rgb(0x6E788B).into(),
            },
            backdrop: rgba(0x00000099).into(),
        }
    }

    pub fn palette_for_state(&self, state: HostState) -> StatePalette {
        match state {
            HostState::Exclusive => self.orange,
            HostState::Busy => self.amber,
            HostState::Light => self.blue,
            HostState::Idle => self.green,
            HostState::Offline => self.neutral,
        }
    }

    pub fn sync_kit_theme(&self, cx: &mut App) {
        let mode = if self.is_dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        };
        if Theme::global(cx).mode != mode {
            Theme::change(mode, None, cx);
        }
        Theme::update(cx, |kit| {
            kit.foreground = self.text;
            kit.muted_foreground = self.text_muted;
            kit.border = self.border;
            kit.caret = self.orange.fg;
            kit.selection = self.blue.bg;
            kit.background = self.surface;
            kit.popover = self.surface;
            kit.popover_foreground = self.text;
        });
    }
}
