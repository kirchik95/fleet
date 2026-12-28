//! Keep the estimated worker separate from the decision made at launch.
use fleet_core::{
    HostStatus, L10n, Language,
    monitor::{PickChange, PickRejection, Requirements},
};

fn rejection(lang: Language, reason: &PickRejection) -> String {
    use PickRejection::*;
    let text = |ru: &'static str, en: &'static str| L10n::pick(lang, ru, en);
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
        Disk { free, min } => format!("{} {free} < {min} GiB", text("Диск", "Disk")),
        Ram { free, min } => format!("RAM {free} < {min} GiB"),
    }
}

pub(crate) fn candidate(
    lang: Language,
    req: &Requirements,
    host: &HostStatus,
    winner: Option<&HostStatus>,
) -> String {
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
    let load = host.load1();
    let ram = host.ram_avail_gb;
    let cores = host.cores.max(1);
    match lang {
        Language::Ru => format!(
            "{label} · оценка {score:.2} · занято {slots} · нагрузка {load:.2}/{cores} · свободно {ram:.1} GiB RAM"
        ),
        Language::En => format!(
            "{label} · score {score:.2} · slots used {slots} · load {load:.2}/{cores} · {ram:.1} GiB RAM free"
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
                format!("{why} ({chosen:.3} < {previous:.3})")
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
        let describe = |lang, h: &HostStatus| candidate(lang, &req, h, req.pick([h]).ok());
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
    }
}
