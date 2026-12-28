use crate::assets::icons;
use crate::controller::FleetController;
use crate::theme::FleetTheme;
use crate::views::design;
use fleet_core::L10n;
use gpui_kit::*;

pub(super) fn render(
    controller: &Entity<FleetController>,
    ctrl: &FleetController,
    theme: &FleetTheme,
) -> Div {
    let owner = controller.clone();
    let lang = ctrl.language;
    let detail = if ctrl.rex {
        L10n::pick(
            lang,
            "Если Rex установлен, Fleet открывает отдельную вкладку для каждой новой фоновой задачи.",
            "If Rex is installed, Fleet opens a separate tab for each new background job.",
        )
    } else {
        L10n::pick(
            lang,
            "Открытые вкладки останутся в Rex. Журналы новых задач доступны в Fleet и CLI.",
            "Existing tabs stay open in Rex. Logs for new jobs are available in Fleet and the CLI.",
        )
    };

    div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(
            design::panel(theme)
                .id("settings-rex")
                .flex_row()
                .items_center()
                .cursor_pointer()
                .hover(|s| s.bg(theme.surface_subtle))
                .child(design::heading(
                    icons::TERMINAL,
                    "Rex",
                    L10n::pick(
                        lang,
                        "Открывать вкладки для фоновых задач",
                        "Open tabs for background jobs",
                    ),
                    theme,
                ))
                .child(design::switch(ctrl.rex, theme))
                .on_click(move |_, _, cx| owner.update(cx, |c, cx| c.toggle_rex(cx))),
        )
        .child(design::hint(detail, theme).px(px(4.)))
}
