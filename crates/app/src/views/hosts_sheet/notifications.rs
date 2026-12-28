use crate::assets::icons;
use crate::controller::{FleetController, NotificationKind};
use crate::theme::FleetTheme;
use crate::views::controls::render_toggle_row;
use crate::views::design;
use fleet_core::L10n;
use fleet_macos::notifications::Permission;
use gpui_kit::*;

pub(super) fn render(
    controller: &Entity<FleetController>,
    ctrl: &FleetController,
    theme: &FleetTheme,
) -> Div {
    let owner = controller.clone();
    let recovery_owner = controller.clone();
    let lang = ctrl.language;
    let state = &ctrl.notifications;
    let panel = div()
        .flex()
        .flex_col()
        .gap(px(14.))
        .text_size(px(13.))
        .child(
            design::panel(theme)
                .bg(theme.surface_subtle)
                .child(design::heading(
                    icons::BELL,
                    L10n::pick(lang, "Уведомления macOS", "macOS notifications"),
                    L10n::pick(
                        lang,
                        "Fleet отправляет уведомления, даже когда его окно закрыто.",
                        "Get alerts even when the Fleet window is closed.",
                    ),
                    theme,
                )),
        );
    if !state.available() {
        return panel.child(L10n::pick(
            lang,
            "Чтобы получать уведомления, запустите Fleet из приложения .app.",
            "Launch the Fleet .app bundle to use macOS notifications.",
        ));
    }
    let hint = if state.requesting() {
        L10n::pick(
            lang,
            "Ожидаем разрешения macOS…",
            "Waiting for permission from macOS…",
        )
    } else {
        match state.permission {
            Permission::Denied => L10n::pick(
                lang,
                "macOS блокирует уведомления. Откройте «Системные настройки» → «Уведомления» и разрешите уведомления для Fleet.",
                "macOS is blocking alerts. Allow Fleet in System Settings → Notifications.",
            ),
            Permission::Failed => L10n::pick(
                lang,
                "Не удалось проверить разрешение macOS. Попробуйте ещё раз.",
                "Could not check notification permissions. Try again.",
            ),
            _ if state.jobs || state.recoveries => L10n::pick(
                lang,
                "Вид баннеров можно изменить в системных настройках macOS.",
                "Choose a banner style in macOS System Settings.",
            ),
            _ => L10n::pick(
                lang,
                "При первом включении macOS запросит разрешение.",
                "macOS will ask for permission the first time you enable notifications.",
            ),
        }
    };
    panel
        .child(render_toggle_row(
            "settings-job-notifications",
            L10n::pick(lang, "Завершение задач", "Task completion"),
            L10n::pick(
                lang,
                "Для задач, которые выполнялись не менее 20 секунд",
                "For tasks that ran for at least 20 seconds",
            ),
            state.checked(NotificationKind::Job),
            theme,
            move |_, _, cx| {
                owner.update(cx, |c, cx| {
                    c.toggle_notifications(NotificationKind::Job, cx)
                })
            },
        ))
        .child(render_toggle_row(
            "settings-recovery-notifications",
            L10n::pick(lang, "Машина снова в сети", "Machine back online"),
            L10n::pick(
                lang,
                "Когда Fleet восстановит связь с машиной",
                "When Fleet reconnects to a machine after losing contact",
            ),
            state.checked(NotificationKind::Recovery),
            theme,
            move |_, _, cx| {
                recovery_owner.update(cx, |c, cx| {
                    c.toggle_notifications(NotificationKind::Recovery, cx)
                })
            },
        ))
        .child(
            div()
                .px(px(4.0))
                .flex()
                .flex_col()
                .gap(px(5.0))
                .line_height(px(17.0))
                .text_color(theme.text_secondary)
                .child(hint)
                .child(L10n::pick(
                    lang,
                    "Сообщения в окне Fleet останутся видны при любом выборе.",
                    "Fleet still shows results in the app when notifications are off.",
                )),
        )
}
