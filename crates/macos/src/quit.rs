use fleet_core::{L10n, Language, ThemePreference, l10n::ru_plural};
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSAlert, NSAlertSecondButtonReturn, NSAlertStyle, NSAlertThirdButtonReturn, NSAppearance,
    NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
};
use objc2_foundation::{NSString, ns_string};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingLaunches {
    pub queued: usize,
    pub direct: bool,
}

fn message(lang: Language, pending: PendingLaunches) -> String {
    let mut paragraphs = Vec::new();
    if pending.direct {
        paragraphs.push(L10n::pick(
            lang,
            "Fleet ещё не подтвердил запуск задачи без очереди. Если Fleet не успеет отправить команду до выхода, задача не запустится. Перед повтором проверьте состояние задачи на машине.",
            "Fleet hasn’t confirmed the direct launch yet. If Fleet quits before sending the command, the task won’t start. Check the worker before trying again.",
        ).to_owned());
    }
    let count = pending.queued;
    if count > 0 {
        paragraphs.push(match lang {
            Language::Ru => format!(
                "В очереди {count} {} из этого приложения. При выходе Fleet отменит заявки, которые ещё ждут свободную машину. Задачи с пометкой «Запуск…» ещё могут запуститься.",
                ru_plural(count, "заявка", "заявки", "заявок")
            ),
            Language::En => format!(
                "This app has {count} queued {}. Quitting cancels requests still waiting for a worker. Tasks marked “Submitting…” may still start.",
                if count == 1 { "request" } else { "requests" }
            ),
        });
    }
    paragraphs.push(
        L10n::pick(
            lang,
            "Заявки из терминала останутся в очереди. Запущенные задачи продолжат работу.",
            "Terminal requests stay queued. Running jobs continue.",
        )
        .to_owned(),
    );
    paragraphs.join("\n\n")
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum QuitChoice {
    Stay,
    Quit,
    Save,
}

fn save_notice(lang: Language) -> &'static str {
    L10n::pick(
        lang,
        "«Сохранить и выйти» сохранит названия, пути и параметры ожидающих заявок на этом Mac без шифрования. Не сохраняйте секреты. Fleet не сохранит команды и заявки со статусом «Запуск…». До конца срока ожидания введите команду заново и подтвердите заявку в «Очереди».",
        "Save and Quit saves waiting task names, paths and options in plain text on this Mac. Leave out secrets. Fleet skips commands and requests marked “Submitting…”. Before the original deadline, enter the command again and confirm in Queue.",
    )
}

pub fn confirm_quit(
    lang: Language,
    theme: ThemePreference,
    pending: PendingLaunches,
) -> QuitChoice {
    show_alert(
        lang,
        theme,
        pending,
        L10n::pick(lang, "Выйти из Fleet Next?", "Quit Fleet Next?"),
        L10n::pick(lang, "Выйти", "Quit"),
        pending.queued > 0,
    )
}

pub fn confirm_quit_for_update(
    lang: Language,
    theme: ThemePreference,
    pending: PendingLaunches,
) -> bool {
    show_alert(
        lang,
        theme,
        pending,
        L10n::pick(
            lang,
            "Выйти для обновления Fleet Next?",
            "Quit to update Fleet Next?",
        ),
        L10n::pick(lang, "Выйти и обновить", "Quit and update"),
        false,
    ) == QuitChoice::Quit
}

/// An app-modal alert also works when only the menu bar is visible.
fn show_alert(
    lang: Language,
    theme: ThemePreference,
    pending: PendingLaunches,
    title: &str,
    action: &str,
    offer_save: bool,
) -> QuitChoice {
    let Some(mtm) = MainThreadMarker::new() else {
        return QuitChoice::Stay;
    };
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&NSString::from_str(title));
    let mut body = message(lang, pending);
    if offer_save {
        body.push_str("\n\n");
        body.push_str(save_notice(lang));
    }
    alert.setInformativeText(&NSString::from_str(&body));
    let stay = alert.addButtonWithTitle(&NSString::from_str(L10n::pick(
        lang,
        "Продолжить ожидание",
        "Keep waiting",
    )));
    stay.setKeyEquivalent(ns_string!("\u{1b}"));
    let quit = alert.addButtonWithTitle(&NSString::from_str(action));
    quit.setHasDestructiveAction(true);
    if offer_save {
        let _ = alert.addButtonWithTitle(&NSString::from_str(L10n::pick(
            lang,
            "Сохранить и выйти",
            "Save and Quit",
        )));
    }
    let window = alert.window();
    window.setInitialFirstResponder(Some(&stay));
    // SAFETY: AppKit provides these immutable names on every supported macOS version.
    let appearance = match theme {
        ThemePreference::System => None,
        ThemePreference::Light => NSAppearance::appearanceNamed(unsafe { NSAppearanceNameAqua }),
        ThemePreference::Dark => NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }),
    };
    window.setAppearance(appearance.as_deref());
    let choice = alert.runModal();
    if choice == NSAlertSecondButtonReturn {
        QuitChoice::Quit
    } else if offer_save && choice == NSAlertThirdButtonReturn {
        QuitChoice::Save
    } else {
        QuitChoice::Stay
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quit_warning_identifies_the_affected_requests_in_both_languages() {
        for (count, noun) in [(1, "заявка"), (2, "заявки"), (11, "заявок"), (21, "заявка")]
        {
            let pending = PendingLaunches {
                queued: count,
                direct: false,
            };
            let ru = message(Language::Ru, pending);
            assert!(ru.contains(&format!("{count} {noun} из этого приложения")));
            assert!(!ru.contains("те из них"));
            assert!(ru.contains("«Запуск…»"));
            assert!(ru.contains("Заявки из терминала останутся в очереди"));
            let en = message(Language::En, pending);
            let requests = if count == 1 { "request" } else { "requests" };
            assert!(en.contains(&format!("This app has {count} queued {requests}.")));
            assert!(en.contains("Submitting…"));
            assert!(en.contains("Running jobs continue"));
        }
    }

    #[test]
    fn a_direct_launch_is_unconfirmed_and_separate_from_the_queue() {
        for queued in [0, 1] {
            let pending = PendingLaunches {
                queued,
                direct: true,
            };
            let ru = message(Language::Ru, pending);
            assert!(ru.contains("ещё не подтвердил запуск задачи без очереди"));
            assert!(ru.contains("Перед повтором проверьте"));
            assert_eq!(ru.contains("В очереди"), queued > 0);
            let en = message(Language::En, pending);
            assert!(en.contains("hasn’t confirmed the direct launch"));
            assert!(en.contains("Check the worker"));
            assert_eq!(en.contains("Submitting…"), queued > 0);
        }
    }
}
