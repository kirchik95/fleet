//! Component specimen for the screenshot exporter. No connections or commands.
use super::{
    Artwork,
    design::{self, Action},
};
use crate::theme::{FleetTheme, MONO_FONT, UI_FONT};
use fleet_core::{L10n, Language};
use gpui_kit::*;

pub(crate) struct Catalog {
    pub theme: FleetTheme,
    pub lang: Language,
}

impl Render for Catalog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme;
        let tr = |ru: &'static str, en: &'static str| L10n::pick(self.lang, ru, en);
        let art = Artwork::shared(cx);
        let section = |heading: &'static str| {
            design::panel(t)
                .gap(px(16.))
                .p(px(20.))
                .child(design::label(heading, t).text_size(px(16.)))
        };
        let row = || div().flex().gap(px(10.)).items_center();
        let colours = [
            (t.accent(), tr("Акцент", "Accent")),
            (t.text, tr("Текст", "Text")),
            (t.text_secondary, tr("Подписи", "Secondary")),
            (t.border, tr("Граница", "Border")),
            (t.green.fg, tr("В сети", "Online")),
            (t.amber.fg, tr("Внимание", "Attention")),
            (t.orange.fg, tr("Опасность", "Danger")),
            (t.surface, tr("Поверхность", "Surface")),
        ];
        div()
            .size_full()
            .flex()
            .flex_col()
            .p(px(40.))
            .gap(px(22.))
            .font_family(UI_FONT)
            .text_color(t.text)
            .bg(t.sidebar_bg)
            .child(
                row()
                    .child(design::brand(t, 13.))
                    .child(design::title("Fleet", t).text_size(px(28.)))
                    .child(
                        design::hint(tr("Дизайн-система", "Design system"), t).text_size(px(17.)),
                    )
                    .child(div().flex_1())
                    .child(design::hint(
                        if t.is_dark {
                            tr("Тёмная тема", "Dark")
                        } else {
                            tr("Светлая тема", "Light")
                        },
                        t,
                    )),
            )
            .child(
                section(tr("Палитра", "Palette")).child(div().flex().gap(px(12.)).children(
                    colours.into_iter().map(|(color, name)| {
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .h(px(48.))
                                    .rounded(px(8.))
                                    .bg(color)
                                    .border_1()
                                    .border_color(t.border),
                            )
                            .child(design::label(name, t))
                    }),
                )),
            )
            .child(
                div()
                    .flex()
                    .gap(px(22.))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(18.))
                            .child(
                                section(tr("Типографика", "Type"))
                                    .child(design::title(tr("Заголовок окна", "Window title"), t))
                                    .child(design::label(tr("Подпись поля", "Field label"), t))
                                    .child(design::hint(
                                        tr(
                                            "Подсказки и подписи к данным",
                                            "Hints and supporting text",
                                        ),
                                        t,
                                    ))
                                    .child(design::console("cargo test --workspace", t)),
                            )
                            .child(
                                section(tr("Действия", "Actions"))
                                    .child(
                                        row()
                                            .child(
                                                design::button("primary", Action::Primary, t)
                                                    .child(tr("Запустить", "Run")),
                                            )
                                            .child(
                                                design::button("secondary", Action::Secondary, t)
                                                    .child(tr("Отмена", "Cancel")),
                                            )
                                            .child(
                                                design::button("danger", Action::Danger, t)
                                                    .child(tr("Удалить", "Remove")),
                                            )
                                            .child(
                                                design::button("disabled", Action::Disabled, t)
                                                    .child(tr("Занято", "Busy")),
                                            ),
                                    )
                                    .child(
                                        row()
                                            .child(design::choice("linux", true, t).child("Linux"))
                                            .child(design::choice("mac", false, t).child("macOS"))
                                            .child(div().flex_1())
                                            .child(div().id("on").child(design::switch(true, t)))
                                            .child(div().id("off").child(design::switch(false, t))),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(18.))
                            .child(
                                section(tr("Машины", "Machines")).child(
                                    div().flex().flex_col().gap(px(8.)).children(
                                        super::main_window::art::MACHINE_ICONS.chunks(5).map(
                                            |icons| {
                                                row().justify_between().children(icons.iter().map(
                                                    |(id, ru, en)| {
                                                        div()
                                                            .flex()
                                                            .flex_col()
                                                            .items_center()
                                                            .gap(px(3.))
                                                            .w(px(80.))
                                                            .child(art.device_icon(
                                                                id, true, "", false, 54.,
                                                            ))
                                                            .child(
                                                                design::hint(tr(ru, en), t)
                                                                    .text_size(px(11.)),
                                                            )
                                                    },
                                                ))
                                            },
                                        ),
                                    ),
                                ),
                            )
                            .child(
                                section(tr("Размеры и движение", "Sizing and motion")).children(
                                    [
                                        (
                                            tr("Отступ от края окна", "Sheet gutter"),
                                            format!("{} px", design::GUTTER),
                                        ),
                                        (
                                            tr("Высота кнопки", "Button height"),
                                            format!("{} px", design::CONTROL),
                                        ),
                                        (
                                            tr(
                                                "Скругление кнопки и панели",
                                                "Button and panel radius",
                                            ),
                                            format!(
                                                "{} / {} px",
                                                design::RADIUS,
                                                design::PANEL_RADIUS
                                            ),
                                        ),
                                        (
                                            tr("Смена вида", "View transition"),
                                            format!("{} ms", design::VIEW_MS),
                                        ),
                                        (
                                            tr("Появление окна", "Sheet entrance"),
                                            format!("{} ms", design::SHEET_MS),
                                        ),
                                    ]
                                    .into_iter()
                                    .map(|(key, value)| {
                                        row()
                                            .justify_between()
                                            .child(design::hint(key, t))
                                            .child(design::label(value, t).font_family(MONO_FONT))
                                    }),
                                ),
                            ),
                    ),
            )
    }
}
