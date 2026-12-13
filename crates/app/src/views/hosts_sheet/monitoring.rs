use crate::controller::FleetController;
use crate::theme::{FleetTheme, MONO_FONT};
use crate::views::controls::render_toggle_row;
use fleet_core::L10n;
use gpui_kit::*;

pub(super) fn render(
    controller: &Entity<FleetController>,
    ctrl: &FleetController,
    theme: &FleetTheme,
) -> Div {
    let lang = ctrl.language;
    let state = &ctrl.daemon;
    let mut panel = div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .text_size(px(12.))
        .text_color(theme.text_secondary);
    if !state.known {
        if let Some(error) = &state.error {
            return panel.child(div().text_color(theme.orange.fg).child(error.clone()));
        }
        return panel.child(if ctrl.client.is_demo() {
            L10n::pick(
                lang,
                "Мониторинг по SSH доступен в Fleet Next Live.",
                "SSH monitoring is available in Fleet Next Live.",
            )
        } else {
            L10n::pick(
                lang,
                "Проверяем состояние демона…",
                "Checking daemon status…",
            )
        });
    }
    let owner = controller.clone();
    let running = state.status.is_some();
    let hint = if state.changing {
        L10n::pick(lang, "Обновляем состояние…", "Updating…")
    } else {
        L10n::pick(
            lang,
            "Приложение и CLI используют одно соединение SSH с каждой машиной.",
            "The app and CLI share one SSH monitoring connection per worker.",
        )
    };
    panel = panel.child(render_toggle_row(
        "settings-daemon",
        L10n::pick(lang, "Фоновый мониторинг", "Background monitoring"),
        hint,
        running,
        theme,
        move |_, _, cx| owner.update(cx, |c, cx| c.toggle_daemon(!running, cx)),
    ));
    if let Some(status) = &state.status {
        if let Some(error) = &status.catalog_error {
            panel = panel.child(div().text_color(theme.orange.fg).child(error.clone()));
        }
        let mut table = div()
            .flex()
            .flex_col()
            .rounded(px(8.))
            .border_1()
            .border_color(theme.border);
        for (i, w) in status.workers.iter().enumerate() {
            let (label, color) = if w.connected {
                (L10n::pick(lang, "Поток", "Streaming"), theme.green.fg)
            } else if w.retries > 0 || w.age_ms.is_some() {
                (
                    L10n::pick(lang, "Прямой опрос SSH", "Direct SSH fallback"),
                    theme.amber.fg,
                )
            } else {
                (
                    L10n::pick(lang, "Подключение…", "Connecting…"),
                    theme.text_muted,
                )
            };
            let mut row = div()
                .flex()
                .items_center()
                .gap(px(10.))
                .py(px(9.))
                .px(px(12.));
            if i > 0 {
                row = row.border_t_1().border_color(theme.border);
            }
            let age = match (w.connected, w.age_ms) {
                (true, Some(ms)) => format!(
                    "{:.1} {}",
                    ms as f64 / 1000.,
                    L10n::pick(lang, "с назад", "s ago")
                ),
                _ => "—".into(),
            };
            table = table.child(
                row.child(div().size(px(7.)).rounded_full().bg(color))
                    .child(
                        div()
                            .flex_1()
                            .text_color(theme.text)
                            .font_family(MONO_FONT)
                            .child(w.name.clone()),
                    )
                    .child(div().text_color(color).child(label))
                    .child(
                        div()
                            .w(px(100.))
                            .text_right()
                            .text_color(theme.text_muted)
                            .child(age),
                    ),
            );
        }
        panel = panel.child(table);
    }
    if state
        .status
        .as_ref()
        .is_none_or(|status| status.workers.iter().any(|w| !w.connected && w.retries > 0))
    {
        panel = panel.child(div().line_height(px(18.)).child(L10n::pick(
            lang,
            "Для потока данных запустите fleet-agent на рабочей машине. Проверьте его командой fleet agent status HOST.",
            "Streaming needs fleet-agent on the worker. Check it with fleet agent status HOST.",
        )));
    }
    panel.child(div().line_height(px(18.)).child(L10n::pick(lang,
        "Демон работает после закрытия Fleet. После перезагрузки Mac включите его снова.",
        "The daemon keeps running when Fleet quits. Start it again after restarting your Mac.")))
        .child(L10n::pick(lang,
            "Если выключить мониторинг, Fleet перейдёт на прямой опрос SSH. Задачи продолжат работу.",
            "Turning this off restores direct SSH polling. Running jobs continue." ))
}
