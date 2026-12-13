use crate::models::ThemePreference;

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
        let (ru, en) = match h.admission_blocked.as_deref()? {
            "off" => ("Отключена", "Disabled"),
            "drain" if !h.reachable => ("Нет связи", "Offline"),
            "drain" if h.occupied_slots() == 0 => ("Готова к обслуживанию", "Drained"),
            "drain" => ("Завершает задачи", "Draining"),
            "maintenance" => ("Обслуживание", "Maintenance"),
            "schedule" => ("Вне расписания", "Off hours"),
            "cpu" => ("Высокая загрузка CPU", "CPU limit"),
            "ram" => ("Мало памяти", "Low RAM"),
            "disk" => ("Мало места на диске", "Low disk space"),
            _ => ("Запуск приостановлен", "Launches paused"),
        };
        Some(Self::pick(lang, ru, en))
    }

    pub fn theme_label(lang: Language, pref: ThemePreference) -> &'static str {
        match (lang, pref) {
            (Language::Ru, ThemePreference::System) => "Авто",
            (Language::Ru, ThemePreference::Light) => "Светлая",
            (Language::Ru, ThemePreference::Dark) => "Тёмная",
            (Language::En, ThemePreference::System) => "Auto",
            (Language::En, ThemePreference::Light) => "Light",
            (Language::En, ThemePreference::Dark) => "Dark",
        }
    }

    pub fn online_count(lang: Language, online: usize, total: usize) -> String {
        match lang {
            Language::Ru => format!("{online}/{total} онлайн"),
            Language::En => format!("{online}/{total} online"),
        }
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

    pub fn confirm_remove_containers_cta(lang: Language, n: usize) -> String {
        match lang {
            Language::Ru => format!(
                "Подтвердить удаление ({n} {})",
                ru_plural(n, "контейнер", "контейнера", "контейнеров")
            ),
            Language::En => format!(
                "Confirm remove ({n} {})",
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

    pub fn ssd_free_short(lang: Language, gb: f64) -> String {
        match lang {
            Language::Ru => format!("SSD {:.0}G своб.", gb),
            Language::En => format!("SSD {:.0}G free", gb),
        }
    }

    pub fn ssd_free_with_pct(lang: Language, gb: f64, pct: u32) -> String {
        match lang {
            Language::Ru => format!("SSD {:.0}G своб. ({pct}%)", gb),
            Language::En => format!("SSD {:.0}G free ({pct}%)", gb),
        }
    }

    pub fn disk_free_card(lang: Language, gb: f64) -> String {
        match lang {
            Language::Ru => format!("{:.0}G своб.", gb),
            Language::En => format!("{:.0}G free", gb),
        }
    }

    pub fn disk_total_free_suffix(lang: Language, total_gb: f64) -> String {
        match lang {
            Language::Ru => format!("/ {:.0} ГБ своб.", total_gb),
            Language::En => format!("/ {:.0} GB free", total_gb),
        }
    }

    pub fn disk_used_pct(lang: Language, pct: u32) -> String {
        match lang {
            Language::Ru => format!("{pct}% занято"),
            Language::En => format!("{pct}% used"),
        }
    }

    pub fn mem_free(lang: Language, avail_gb: f64) -> String {
        match lang {
            Language::Ru => format!("{:.1}G своб.", avail_gb),
            Language::En => format!("{:.1}G free", avail_gb),
        }
    }

    pub fn cpu_detail_summary(lang: Language, total_pct: u32, peak_core_pct: u32) -> String {
        if peak_core_pct >= 50 {
            match lang {
                Language::Ru => format!("{total_pct}% · пик {peak_core_pct}%"),
                Language::En => format!("{total_pct}% · peak {peak_core_pct}%"),
            }
        } else {
            format!("{total_pct}% CPU")
        }
    }

    pub fn idle_subtitle(lang: Language, docker_mode: &str) -> String {
        let docker_label = match docker_mode {
            "native" => "Native Docker",
            "docker-desktop" => "Docker Desktop",
            "colima (4c/6G)" => "Colima 4c/6G",
            other if !other.is_empty() => other,
            _ => "Docker",
        };
        match lang {
            Language::Ru => format!("Свободен · {docker_label}"),
            Language::En => format!("Idle · {docker_label}"),
        }
    }

    pub fn processes_docker_header(lang: Language, total: usize, stale: usize) -> String {
        match lang {
            Language::Ru => {
                if stale == 0 {
                    format!("ПРОЦЕССЫ И DOCKER · {total} КОНТЕЙНЕРОВ")
                } else {
                    format!("ПРОЦЕССЫ И DOCKER · {total} КОНТЕЙНЕРОВ ({stale} СТАРЫХ)")
                }
            }
            Language::En => {
                if stale == 0 {
                    format!("PROCESSES & DOCKER · {total} CONTAINERS")
                } else {
                    format!("PROCESSES & DOCKER · {total} CONTAINERS ({stale} STALE)")
                }
            }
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
        let took = crate::format::format_duration(duration_s);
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

    pub fn containers_removed(lang: Language, n: usize, host: &str) -> String {
        match lang {
            Language::Ru => format!("Удалено контейнеров на {host}: {n}"),
            Language::En => format!("Removed {n} container(s) on {host}"),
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

fn ru_plural<'a>(n: usize, one: &'a str, few: &'a str, many: &'a str) -> &'a str {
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
            "Done: rspec on homepc · 2m 05s"
        );
        assert_eq!(
            L10n::job_finished(Language::Ru, "rspec", "homepc", 30, 1),
            "Ошибка (код 1): rspec на homepc · 30s"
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
        assert_eq!(
            L10n::confirm_remove_containers_cta(Language::Ru, 2),
            "Подтвердить удаление (2 контейнера)"
        );
        assert_eq!(
            L10n::confirm_remove_containers_cta(Language::En, 2),
            "Confirm remove (2 containers)"
        );
    }
}
