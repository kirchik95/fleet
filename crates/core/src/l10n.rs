#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Language {
    #[default]
    Ru,
    En,
}

impl Language {
    pub fn toggle(self) -> Self {
        match self {
            Language::Ru => Language::En,
            Language::En => Language::Ru,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Language::Ru => "ru",
            Language::En => "en",
        }
    }

    pub fn badge(self) -> &'static str {
        match self {
            Language::Ru => "RU",
            Language::En => "EN",
        }
    }

    pub fn from_code(raw: &str) -> Option<Self> {
        let low = raw.trim().to_ascii_lowercase();
        if low.starts_with("ru") {
            Some(Language::Ru)
        } else if low.starts_with("en") {
            Some(Language::En)
        } else {
            None
        }
    }
}

pub struct L10n;

impl L10n {
    pub fn pick<'a>(lang: Language, ru: &'a str, en: &'a str) -> &'a str {
        match lang {
            Language::Ru => ru,
            Language::En => en,
        }
    }

    pub fn admission_hint(lang: Language, h: &crate::HostStatus) -> Option<&'static str> {
        Some(match h.admission_blocked.as_deref()? {
            "drain" if !h.reachable => Self::pick(lang, "Нет связи", "Offline"),
            "drain" if h.occupied_slots() == 0 => {
                Self::pick(lang, "Готова к обслуживанию", "Drained")
            }
            reason => Self::policy_label(lang, reason),
        })
    }

    pub fn policy_label(lang: Language, reason: &str) -> &'static str {
        let (ru, en) = match reason {
            "off" => ("Отключена", "Disabled"),
            "drain" => ("Завершает задачи", "Draining"),
            "maintenance" => ("Обслуживание", "Maintenance"),
            "schedule" => ("Вне расписания", "Off hours"),
            "cpu" => ("Высокая загрузка CPU", "CPU limit"),
            "ram" => ("Мало памяти", "Low RAM"),
            "disk" => ("Мало места на диске", "Low disk space"),
            _ => ("Запуск приостановлен", "Launches paused"),
        };
        Self::pick(lang, ru, en)
    }

    pub fn issues_count(lang: Language, n: usize) -> String {
        if n == 0 {
            return Self::pick(lang, "чисто", "clean").to_string();
        }
        match lang {
            Language::Ru => format!("{n} {}", ru_plural(n, "проблема", "проблемы", "проблем")),
            Language::En => format!("{n} {}", if n == 1 { "issue" } else { "issues" }),
        }
    }

    pub fn remove_containers_cta(lang: Language, n: usize) -> String {
        if n == 0 {
            return Self::pick(lang, "Нечего удалять", "Nothing to remove").to_string();
        }
        match lang {
            Language::Ru => format!(
                "Удалить {n} {}",
                ru_plural(n, "контейнер", "контейнера", "контейнеров")
            ),
            Language::En => format!(
                "Remove {n} {}",
                if n == 1 { "container" } else { "containers" }
            ),
        }
    }

    pub fn conflicts_label(lang: Language, n: u32) -> String {
        match lang {
            Language::Ru => format!(
                "{n} {}",
                ru_plural(n as usize, "конфликт", "конфликта", "конфликтов")
            ),
            Language::En => format!("{n} {}", if n == 1 { "conflict" } else { "conflicts" }),
        }
    }

    pub fn duration(lang: Language, seconds: u64) -> String {
        let sec = Self::pick(lang, "с", "s");
        let min = Self::pick(lang, "мин", "min");
        let hour = Self::pick(lang, "ч", "h");
        match seconds {
            0..60 => format!("{seconds} {sec}"),
            60..3600 => format!("{} {min} {:02} {sec}", seconds / 60, seconds % 60),
            _ => format!("{} {hour} {:02} {min}", seconds / 3600, seconds / 60 % 60),
        }
    }

    /// One-line result of a finished job, used for the toast and the system notification.
    pub fn job_finished(
        lang: Language,
        name: &str,
        host: &str,
        duration_s: u64,
        exit_code: i32,
    ) -> String {
        let took = Self::duration(lang, duration_s);
        match (lang, exit_code == 0) {
            (Language::Ru, true) => format!("Готово: {name} на {host} · {took}"),
            (Language::Ru, false) => {
                format!("Ошибка (код {exit_code}): {name} на {host} · {took}")
            }
            (Language::En, true) => format!("Done: {name} on {host} · {took}"),
            (Language::En, false) => {
                format!("Failed (exit {exit_code}): {name} on {host} · {took}")
            }
        }
    }

    pub fn test_counts(lang: Language, tests: &crate::test_summary::TestSummary) -> [String; 3] {
        let (passed, failed, skipped) = (tests.passed, tests.failed, tests.skipped);
        match lang {
            Language::Ru => [
                format!("Успешно {passed}"),
                format!("С ошибкой {failed}"),
                format!("Пропущено {skipped}"),
            ],
            Language::En => [
                format!("{passed} passed"),
                format!("{failed} failed"),
                format!("{skipped} skipped"),
            ],
        }
    }

    pub fn benchmark_count(lang: Language, count: u64) -> String {
        match lang {
            Language::Ru => format!("Замеров {count}"),
            Language::En => format!("{count} measured"),
        }
    }

    pub fn no_tests(lang: Language) -> &'static str {
        Self::pick(lang, "Тесты не запускались", "No tests ran")
    }

    pub fn job_stopped(lang: Language, job_id: &str, host: &str) -> String {
        match lang {
            Language::Ru => format!("Остановлена задача {job_id} на {host}"),
            Language::En => format!("Stopped job {job_id} on {host}"),
        }
    }

    pub fn containers_stopped(lang: Language, n: usize, host: &str) -> String {
        match lang {
            Language::Ru => format!("На машине {host} остановлено контейнеров: {n}"),
            Language::En => format!("Stopped {n} container(s) on {host}"),
        }
    }

    pub fn log_removed(lang: Language) -> &'static str {
        match lang {
            Language::Ru => "Лог этой задачи удалён с машины. Запись осталась только в истории.",
            Language::En => {
                "The log of this job was removed from the host. Only the history entry remains."
            }
        }
    }

    pub fn protected_toggle(lang: Language, showing: bool, count: usize) -> String {
        match (lang, showing) {
            (Language::Ru, true) => format!("Скрыть защищённые ({count})"),
            (Language::Ru, false) => format!("Показать защищённые ({count})"),
            (Language::En, true) => format!("Hide protected ({count})"),
            (Language::En, false) => format!("Show protected ({count})"),
        }
    }
}

pub fn ru_plural<'a>(n: usize, one: &'a str, few: &'a str, many: &'a str) -> &'a str {
    let mod100 = n % 100;
    if (11..=14).contains(&mod100) {
        return many;
    }
    match n % 10 {
        1 => one,
        2..=4 => few,
        _ => many,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_finished_names_result_host_and_duration() {
        assert_eq!(
            L10n::job_finished(Language::En, "rspec", "homepc", 125, 0),
            "Done: rspec on homepc · 2 min 05 s"
        );
        assert_eq!(
            L10n::job_finished(Language::Ru, "rspec", "homepc", 30, 1),
            "Ошибка (код 1): rspec на homepc · 30 с"
        );
    }

    #[test]
    fn language_roundtrip_and_toggle() {
        assert_eq!(Language::from_code("ru-RU"), Some(Language::Ru));
        assert_eq!(Language::from_code("en_US"), Some(Language::En));
        assert_eq!(Language::Ru.toggle(), Language::En);
        assert_eq!(Language::En.toggle(), Language::Ru);
    }

    #[test]
    fn russian_and_english_plurals() {
        assert_eq!(L10n::issues_count(Language::Ru, 1), "1 проблема");
        assert_eq!(L10n::issues_count(Language::Ru, 3), "3 проблемы");
        assert_eq!(L10n::issues_count(Language::Ru, 5), "5 проблем");
        assert_eq!(L10n::issues_count(Language::Ru, 12), "12 проблем");
        assert_eq!(L10n::issues_count(Language::En, 1), "1 issue");
        assert_eq!(L10n::issues_count(Language::En, 5), "5 issues");
        assert_eq!(
            L10n::remove_containers_cta(Language::Ru, 1),
            "Удалить 1 контейнер"
        );
        assert_eq!(
            L10n::remove_containers_cta(Language::En, 1),
            "Remove 1 container"
        );
    }
}
