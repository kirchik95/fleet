use crate::assets::icons;
use crate::controller::FleetController;
use crate::theme::FleetTheme;
use crate::views::design;
use fleet_core::{L10n, Language, ThemePreference};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

pub(super) fn render(
    owner: &Entity<FleetController>,
    ctrl: &FleetController,
    t: &FleetTheme,
) -> Div {
    let lang = ctrl.language;
    let themes = [
        (
            ThemePreference::System,
            L10n::pick(lang, "Как в macOS", "System"),
        ),
        (ThemePreference::Light, L10n::pick(lang, "Светлая", "Light")),
        (ThemePreference::Dark, L10n::pick(lang, "Тёмная", "Dark")),
    ];
    let title = |label, shortcut| {
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                design::label(label, t)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(15.)),
            )
            .child(design::hint(shortcut, t))
    };

    div()
        .flex()
        .flex_col()
        .gap(px(14.))
        .child(title(L10n::pick(lang, "Тема", "Theme"), "⌘T"))
        .child(
            div()
                .flex()
                .gap(px(12.))
                .children(themes.into_iter().map(|(value, text)| {
                    let selected = ctrl.theme_preference == value;
                    let owner = owner.clone();
                    div()
                        .id(("theme-option", value as usize))
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .p(px(9.))
                        .gap(px(10.))
                        .rounded(px(12.))
                        .border_1()
                        .bg(if selected { t.amber.bg } else { t.surface })
                        .border_color(if selected { t.amber.border } else { t.border })
                        .when(!selected, |el| {
                            el.hover(|s| s.bg(t.surface_hover).border_color(t.border_strong))
                        })
                        .cursor_pointer()
                        .child(preview(value, t))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .px(px(4.))
                                .pb(px(3.))
                                .child(design::label(text, t))
                                .when(selected, |row| {
                                    row.child(
                                        svg()
                                            .path(icons::CHECK)
                                            .size(px(16.))
                                            .text_color(t.amber.fg),
                                    )
                                }),
                        )
                        .on_click(move |_, _, cx| owner.update(cx, |c, cx| c.set_theme(value, cx)))
                })),
        )
        .child(
            div()
                .mt(px(10.))
                .pt(px(20.))
                .border_t_1()
                .border_color(t.border)
                .child(title(L10n::pick(lang, "Язык", "Language"), "⌘L")),
        )
        .child(
            div().flex().gap(px(8.)).children(
                [(Language::Ru, "Русский"), (Language::En, "English")]
                    .into_iter()
                    .map(|(value, text)| {
                        let owner = owner.clone();
                        let selected = lang == value;
                        design::choice(("language-option", value as usize), selected, t)
                            .w(px(118.))
                            .h(px(36.))
                            .child(text)
                            .when(selected, |el| {
                                el.child(
                                    svg()
                                        .path(icons::CHECK)
                                        .size(px(14.))
                                        .text_color(t.amber.fg),
                                )
                            })
                            .on_click(move |_, _, cx| {
                                owner.update(cx, |c, cx| c.set_language(value, cx))
                            })
                    }),
            ),
        )
}

// A split preview distinguishes the system option even when it matches a fixed theme.
fn preview(value: ThemePreference, t: &FleetTheme) -> Div {
    let light = FleetTheme::light();
    let dark = FleetTheme::dark();
    let left = if value == ThemePreference::Dark {
        dark
    } else {
        light
    };
    let right = if value == ThemePreference::Light {
        light
    } else {
        dark
    };
    let bar = |color: Hsla, frac| div().w(relative(frac)).h(px(5.)).rounded_full().bg(color);
    div()
        .h(px(92.))
        .rounded(px(7.))
        .border_1()
        .border_color(t.border_strong)
        .overflow_hidden()
        .flex()
        .child(
            div()
                .w(relative(0.38))
                .bg(left.sidebar_bg)
                .rounded_l(px(6.))
                .p(px(8.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(design::brand(&left, 5.))
                .child(bar(left.accent(), 1.))
                .child(bar(left.border_strong, 0.8))
                .child(bar(left.border_strong, 0.6)),
        )
        .child(
            div()
                .flex_1()
                .bg(right.surface)
                .rounded_r(px(6.))
                .flex()
                .flex_col()
                .p(px(10.))
                .gap(px(8.))
                .child(bar(right.text, 0.6))
                .child(bar(right.border_strong, 1.))
                .child(bar(right.amber.bar, 0.45))
                .child(div().flex_1().rounded(px(4.)).bg(rgb(design::CONSOLE))),
        )
}
