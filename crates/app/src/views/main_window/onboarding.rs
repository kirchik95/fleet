use super::MainWindowView;
use crate::assets::icons;
use crate::theme::{FleetTheme, MONO_FONT};
use crate::views::design::{self, Action};
use fleet_core::{L10n, Language};
use gpui_kit::*;

fn step(n: &'static str, title: &'static str, detail: &'static str, t: &FleetTheme) -> Div {
    div()
        .flex()
        .gap(px(14.))
        .child(
            div()
                .size(px(26.))
                .flex_shrink_0()
                .rounded_full()
                .bg(t.amber.bg)
                .text_color(t.amber.fg)
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .flex()
                .items_center()
                .justify_center()
                .child(n),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    design::label(title, t)
                        .text_size(px(15.))
                        .line_height(px(20.)),
                )
                .child(
                    design::hint(detail, t)
                        .text_size(px(13.))
                        .line_height(px(19.)),
                ),
        )
}

impl MainWindowView {
    pub(super) fn onboarding(&self, lang: Language, t: &FleetTheme) -> Div {
        let owner = self.controller.clone();
        let line = || div().w(px(52.)).h(px(2.)).bg(t.border_strong);
        let link = div()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(self.art.device_icon("laptop", false, "", false, 92.))
            .child(line())
            .child(
                div()
                    .font_family(MONO_FONT)
                    .text_size(px(12.))
                    .text_color(t.text_secondary)
                    .child("SSH"),
            )
            .child(line())
            .child(self.art.device_icon("tower", true, "", true, 92.));
        let steps = div()
            .w(px(530.))
            .flex()
            .flex_col()
            .gap(px(18.))
            .my(px(12.))
            .child(step(
                "1",
                L10n::pick(lang, "Подготовьте доступ по SSH", "Set up SSH access"),
                L10n::pick(
                    lang,
                    "Убедитесь, что с этого Mac можно войти на машину без запроса пароля.",
                    "Make sure you can sign in to the worker from this Mac without a password prompt.",
                ),
                t,
            ))
            .child(step(
                "2",
                L10n::pick(lang, "Проверьте подключение", "Check the connection"),
                L10n::pick(
                    lang,
                    "Укажите псевдоним SSH или user@host. Fleet определит систему и число ядер. Проверьте данные и добавьте машину.",
                    "Enter an SSH alias or user@host. Fleet detects the operating system and core count. Review the details and add the worker.",
                ),
                t,
            ))
            .child(step(
                "3",
                L10n::pick(lang, "Запустите первую задачу", "Run your first task"),
                L10n::pick(
                    lang,
                    "Откройте «Новая задача» и выполните uname -sm. В журнале появятся название системы и архитектура процессора.",
                    "Open New task and run uname -sm. The log will show the operating system and processor architecture.",
                ),
                t,
            ));

        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(14.))
            .child(link)
            .child(
                design::title(
                    L10n::pick(
                        lang,
                        "Подключите первую машину",
                        "Connect your first worker",
                    ),
                    t,
                )
                .text_size(px(26.))
                .line_height(px(32.)),
            )
            .child(
                design::hint(
                    L10n::pick(
                        lang,
                        "Запускайте сборки и тесты с этого Mac на машине с Linux или macOS.",
                        "Run builds and tests from this Mac on a Linux or macOS worker.",
                    ),
                    t,
                )
                .text_size(px(14.)),
            )
            .child(steps)
            .child(
                design::button("first-worker-add", Action::Primary, t)
                    .debug_selector(|| "first-worker-add".into())
                    .h(px(40.))
                    .px(px(20.))
                    .child(
                        svg()
                            .path(icons::PLUS)
                            .size(px(14.))
                            .text_color(t.primary_btn_fg),
                    )
                    .child(L10n::pick(lang, "Добавить машину", "Add machine"))
                    .on_click(move |_, _, cx| owner.update(cx, |c, cx| c.open_first_worker(cx))),
            )
            .child(design::hint(
                L10n::pick(
                    lang,
                    "Для запуска задач по SSH агент не нужен.",
                    "You can run jobs over SSH without installing an agent.",
                ),
                t,
            ))
    }
}
