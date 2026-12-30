//! Keep the estimated worker separate from the decision made at launch.
use crate::views::{decimal, gib, number};
use fleet_core::{
    HostStatus, L10n, Language,
    monitor::{PickChange, PickRejection, Requirements},
};
use std::{collections::HashSet, path::Path};

/// Keep only worker names in the view. The catalog and the physical path stay local.
#[derive(Default)]
pub(crate) enum ProjectAccess {
    #[default]
    NoCopy,
    Checking,
    InvalidFolder,
    CatalogError,
    Allowed(HashSet<String>),
}

impl ProjectAccess {
    pub(crate) fn load(catalog: &Path, source: &str) -> Self {
        let Ok(dir) = fleet_core::workers::project_source(source.trim()) else {
            return Self::InvalidFolder;
        };
        let Ok(configs) = fleet_core::load_host_configs_from(catalog) else {
            return Self::CatalogError;
        };
        Self::Allowed(
            configs
                .into_iter()
                .filter(|h| h.allows_project(&dir))
                .map(|h| h.name)
                .collect(),
        )
    }

    pub(crate) fn error(&self, lang: Language) -> Option<&'static str> {
        Some(match self {
            Self::Checking => L10n::pick(
                lang,
                "Fleet проверяет доступ к проекту.",
                "Checking project access.",
            ),
            Self::InvalidFolder => L10n::pick(
                lang,
                "Проверьте папку проекта на этом Mac.",
                "Check the project folder on this Mac.",
            ),
            Self::CatalogError => L10n::pick(
                lang,
                "Fleet не смог прочитать список машин.",
                "Fleet could not read the worker catalog.",
            ),
            _ => return None,
        })
    }

    pub(crate) fn denied(&self, h: &HostStatus) -> bool {
        matches!(self, Self::Allowed(names) if !names.contains(&h.name))
    }

    pub(crate) fn pick<'a>(
        &self,
        req: &Requirements,
        hosts: &'a [HostStatus],
    ) -> Option<&'a HostStatus> {
        match self {
            Self::NoCopy | Self::Allowed(_) => {
                req.pick(hosts.iter().filter(|h| !self.denied(h))).ok()
            }
            _ => None,
        }
    }
}

pub(crate) fn rejection(lang: Language, reason: &PickRejection) -> String {
    use PickRejection::*;
    let text = |ru: &'static str, en: &'static str| L10n::pick(lang, ru, en);
    let shortage = |label: &str, free: &f64, min: &f64| {
        format!(
            "{label} {} < {} {}",
            number(lang, free),
            number(lang, min),
            gib(lang)
        )
    };
    match reason {
        Policy(code) => L10n::policy_label(lang, code).into(),
        Project => text("Нет доступа к проекту", "Project access denied").into(),
        OutsideGroup => text("Вне выбранных групп", "Outside selected groups").into(),
        BlockedSsh => text("Этот Mac блокирует SSH", "SSH blocked locally").into(),
        Unresolved => text("Не удалось найти адрес", "Name resolution failed").into(),
        Offline => text("Нет связи", "Offline").into(),
        Missing(needs) => format!("{} {}", text("Не хватает", "Missing"), needs.join(", ")),
        Reserved => text("Машина зарезервирована", "Worker reserved").into(),
        Exclusive(active) => match lang {
            Language::Ru => format!("Задач в работе — {active}. Нужна свободная машина"),
            Language::En => format!("Active jobs — {active}. An empty worker is required"),
        },
        Resource(name) => format!("{} {name}", text("Занят ресурс", "Resource in use")),
        Slots { used, max } => format!("{} {used}/{max}", text("Все слоты заняты", "Slots full")),
        Disk { free, min } => shortage(text("Диск", "Disk"), free, min),
        Ram { free, min } => shortage("RAM", free, min),
    }
}

pub(crate) fn candidate(
    lang: Language,
    req: &Requirements,
    project: &ProjectAccess,
    host: &HostStatus,
    winner: Option<&HostStatus>,
) -> String {
    if project.denied(host) {
        return rejection(lang, &PickRejection::Project);
    }
    let score = match req.evaluate(host) {
        Ok(score) => score,
        Err(reason) => return rejection(lang, &reason),
    };
    let label = if winner.is_some_and(|h| h.name == host.name) {
        L10n::pick(lang, "Первый выбор", "First choice")
    } else {
        L10n::pick(lang, "Подходит", "Eligible")
    };
    let slots = host.slots_label();
    let score = number(lang, format_args!("{score:.2}"));
    let load = number(lang, format_args!("{:.2}", host.load1()));
    let ram = decimal(lang, host.ram_avail_gb);
    let unit = gib(lang);
    let cores = host.cores.max(1);
    match lang {
        Language::Ru => format!(
            "{label} · оценка {score} · занято {slots} · нагрузка {load}/{cores} · свободно {ram} {unit} RAM"
        ),
        Language::En => format!(
            "{label} · score {score} · slots used {slots} · load {load}/{cores} · {ram} {unit} RAM free"
        ),
    }
}

pub(crate) fn changed(lang: Language, previous: &str, change: Option<&PickChange>) -> String {
    let why = match change {
        Some(PickChange::Rejected(reason)) => rejection(lang, reason),
        Some(PickChange::RefusedAtLaunch) => {
            L10n::pick(lang, "Машина отклонила запуск", "Worker refused the launch").into()
        }
        Some(PickChange::PreferredGroup) => L10n::pick(
            lang,
            "Выше приоритет другой группы",
            "Another group had higher priority",
        )
        .into(),
        Some(PickChange::NotInSelection) => L10n::pick(
            lang,
            "Машина не участвовала в выборе",
            "Worker absent from the final selection",
        )
        .into(),
        Some(PickChange::NoAnswer) => {
            L10n::pick(lang, "Машина не ответила вовремя", "No answer in time").into()
        }
        Some(PickChange::Ranked { chosen, previous }) if chosen == previous => L10n::pick(
            lang,
            "Оценки равны. Решил порядок в списке",
            "Scores tied. Catalog order decided",
        )
        .into(),
        Some(PickChange::Ranked { chosen, previous }) if chosen < previous => {
            let why = L10n::pick(
                lang,
                "При запуске у выбранной машины оценка ниже",
                "The selected worker scored lower at launch",
            );
            if previous - chosen >= 0.001 {
                let chosen = number(lang, format_args!("{chosen:.3}"));
                let previous = number(lang, format_args!("{previous:.3}"));
                format!("{why} ({chosen} < {previous})")
            } else {
                why.into()
            }
        }
        Some(PickChange::Ranked { .. }) => L10n::pick(
            lang,
            "При запуске у другой машины приоритет выше",
            "Another worker took priority at launch",
        )
        .into(),
        None => L10n::pick(
            lang,
            "CLI не сообщил причину смены машины",
            "CLI did not report why the worker changed",
        )
        .into(),
    };
    format!(
        "{} {previous} · {why}",
        L10n::pick(lang, "Прогноз", "Estimate")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use fleet_core::{FleetJob, HostState};

    #[test]
    fn forecast_updates_after_a_lock_a_pending_job_and_a_memory_shortage_clear() {
        let req = Requirements {
            locks: vec!["test-db".into()],
            min_ram_gb: 8.,
            ..Default::default()
        };
        let mut host = HostStatus {
            name: "test".into(),
            state: HostState::Light,
            reachable: true,
            max_jobs: 1,
            jobs: vec![FleetJob {
                cmd: "private".into(),
                locks: vec!["test-db".into()],
                ..Default::default()
            }],
            ..Default::default()
        };
        let describe = |lang, h: &HostStatus| {
            candidate(lang, &req, &ProjectAccess::NoCopy, h, req.pick([h]).ok())
        };
        for lang in [Language::En, Language::Ru] {
            let label = describe(lang, &host);
            assert!(label.contains("test-db") && !label.contains("private"));
        }
        host.jobs.clear();
        host.starting_jobs = 1;
        assert_eq!(describe(Language::En, &host), "Slots full 1/1");
        assert_eq!(describe(Language::Ru, &host), "Все слоты заняты 1/1");
        host.starting_jobs = 0;
        assert_eq!(describe(Language::En, &host), "RAM 0 < 8 GiB");
        host.ram_avail_gb = 12.;
        assert!(describe(Language::Ru, &host).contains("Первый выбор"));
        assert!(describe(Language::En, &host).contains("First choice"));
    }

    #[test]
    fn estimates_localize_measurements_without_changing_worker_names() {
        let host = HostStatus {
            name: "mac.local".into(),
            state: HostState::Idle,
            reachable: true,
            ram_avail_gb: 10.9,
            disk_free_gb: 120.,
            ..Default::default()
        };
        let describe = |lang| {
            candidate(
                lang,
                &Requirements::default(),
                &ProjectAccess::NoCopy,
                &host,
                Some(&host),
            )
        };
        assert!(describe(Language::Ru).contains("10,9 ГиБ RAM"));
        assert!(describe(Language::En).contains("10.9 GiB RAM"));
        let reason = PickRejection::Disk {
            free: 8.5,
            min: 10.25,
        };
        assert_eq!(rejection(Language::Ru, &reason), "Диск 8,5 < 10,25 ГиБ");
        assert_eq!(rejection(Language::En, &reason), "Disk 8.5 < 10.25 GiB");
        let rank = PickChange::Ranked {
            chosen: 1.25,
            previous: 2.5,
        };
        let msg = changed(Language::Ru, &host.name, Some(&rank));
        assert!(msg.contains(&host.name));
        assert!(msg.contains("1,250 < 2,500"));
    }

    #[test]
    fn launch_explains_the_final_choice_or_reports_missing_evidence() {
        let reason = PickChange::Rejected(PickRejection::Resource("port-5432".into()));
        let msg = changed(Language::Ru, "alpha", Some(&reason));
        assert!(msg.contains("alpha") && msg.contains("port-5432"));
        let tie = PickChange::Ranked {
            chosen: 2.,
            previous: 2.,
        };
        assert!(changed(Language::En, "alpha", Some(&tie)).contains("Catalog order"));
        assert!(changed(Language::En, "alpha", None).contains("did not report"));
        let late = Some(&PickChange::NoAnswer);
        assert!(changed(Language::En, "alpha", late).contains("No answer in time"));
    }
}
