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
    let mcp_owner = controller.clone();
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
            design::full_click(design::panel(theme).id("settings-rex"), true)
                .debug_selector(|| "settings-rex".into())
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
        .child(
            design::full_click(design::panel(theme).id("settings-mcp"), true)
                .debug_selector(|| "settings-mcp".into())
                .flex_row()
                .items_center()
                .cursor_pointer()
                .hover(|s| s.bg(theme.surface_subtle))
                .child(design::heading(
                    icons::PLUG,
                    "MCP",
                    L10n::pick(
                        lang,
                        "Разрешить ИИ-агентам чтение данных Fleet",
                        "Allow AI agents to read Fleet data",
                    ),
                    theme,
                ))
                .child(design::switch(ctrl.mcp, theme))
                .on_click(move |_, _, cx| mcp_owner.update(cx, |c, cx| c.toggle_mcp(cx))),
        )
        .child(
            design::hint(
                L10n::pick(
                    lang,
                    "Команда fleet mcp --project DIR открывает доступ к состоянию машин, задачам проекта и итогам тестов.\nПараметр --logs открывает журналы. В них могут быть секреты.",
                    "Run fleet mcp --project DIR to share machine status, project jobs and test results.\nAdd --logs to share log tails, which may contain secrets.",
                ),
                theme,
            )
            .px(px(4.)),
        )
}
