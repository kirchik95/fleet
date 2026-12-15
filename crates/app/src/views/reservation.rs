//! An exclusive reservation prevents new jobs even when CPU and slots are idle.
use super::duration;
use crate::theme::FleetTheme;
use fleet_core::{FleetJob, HostStatus, L10n, Language};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::*;

pub(super) fn exclusive(host: &HostStatus) -> bool {
    host.reserved()
}

pub(super) fn label(lang: Language) -> &'static str {
    L10n::pick(lang, "Зарезервирована", "Reserved")
}

// A forced launch can coexist with a reservation. The lock identifies its owner.
fn lock_id(host: &HostStatus) -> Option<&str> {
    host.exclusive_lock
        .as_ref()?
        .get("id")?
        .as_str()
        .filter(|id| !id.is_empty())
}

pub(super) fn owns_lock(host: &HostStatus, job: &FleetJob) -> bool {
    lock_id(host).map_or(job.exclusive, |id| id == job.id)
}

fn hint(host: &HostStatus, lang: Language) -> Option<String> {
    if !host.reachable || !exclusive(host) {
        return None;
    }
    let job = host.jobs.iter().find(|job| owns_lock(host, job));
    // The worker may have reserved the machine before the job has started.
    // Older workers may supply only a PID. Never show raw lock data or commands.
    let lock = host.exclusive_lock.as_ref();
    let field = |key: &str| lock.and_then(|m| m.get(key)?.as_str()).unwrap_or_default();
    let elapsed;
    let parts = if let Some(job) = job {
        elapsed = duration(lang, job.elapsed_s);
        let caller = match job.origin() {
            "" => job.caller.as_str(),
            name => name,
        };
        let task = if job.label.is_empty() {
            &job.id
        } else {
            &job.label
        };
        [caller, &job.project, task, &elapsed]
    } else {
        let pending = lock.is_some_and(|m| m["pending"] == true) || host.starting_jobs > 0;
        let phase = if pending {
            L10n::pick(lang, "Запуск", "Starting")
        } else {
            ""
        };
        [field("caller"), field("project"), field("id"), phase]
    };
    let mut info = parts
        .into_iter()
        .filter(|s| !s.trim().is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    if !info.is_empty() {
        info.push('\n');
    }
    let used = host.occupied_slots();
    let max = host.effective_max_jobs();
    Some(match lang {
        Language::Ru => format!(
            "{info}Занято слотов {used} из {max}.\nЗадача с --exclusive резервирует всю машину.\nДо её завершения Fleet не запустит другие задачи."
        ),
        Language::En => format!(
            "{info}Slots in use: {used} of {max}.\nThis job reserves the entire worker with --exclusive.\nFleet cannot start other jobs here until it finishes."
        ),
    })
}

pub(super) fn with_hint(el: Stateful<Div>, host: &HostStatus, lang: Language) -> Stateful<Div> {
    if let Some(text) = hint(host, lang) {
        el.tooltip(move |window, cx| Tooltip::new(text.clone()).max_w(px(332.)).build(window, cx))
    } else {
        el
    }
}

/// Named resources belong to the job. Other slots remain available.
pub(super) fn resources(
    id: impl Into<ElementId>,
    job: &FleetJob,
    lang: Language,
    theme: &FleetTheme,
) -> Option<Stateful<Div>> {
    if job.locks.is_empty() {
        return None;
    }
    let title = L10n::pick(lang, "Занятые ресурсы", "Reserved resources");
    let list = format!("{title}\n{}", job.locks.join("\n"));
    Some(
        div()
            .id(id)
            .truncate()
            .text_size(px(11.))
            .text_color(theme.blue.fg)
            .child(format!("{title}  ·  {}", job.locks.join(", ")))
            .tooltip(move |window, cx| {
                Tooltip::new(list.clone()).max_w(px(480.)).build(window, cx)
            }),
    )
}

#[cfg(test)]
mod tests {
    use super::{FleetJob, HostStatus, Language, hint, owns_lock};
    use fleet_core::HostState;
    use serde_json::json;

    #[test]
    fn reservation_is_independent_of_load_and_does_not_claim_a_queue() {
        let mut h = HostStatus {
            reachable: true,
            state: HostState::Light,
            max_jobs: 5,
            cpu_pct: Some(6.1),
            jobs: vec![FleetJob {
                id: "run".into(),
                caller: "claude".into(),
                project: "search".into(),
                label: "benchmark".into(),
                elapsed_s: 286,
                exclusive: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        let ru = hint(&h, Language::Ru).unwrap();
        assert!(ru.contains("Claude · search · benchmark · 4 мин 46 с"));
        assert!(ru.contains("1 из 5") && ru.contains("--exclusive"));
        let en = hint(&h, Language::En).unwrap();
        assert!(en.contains("1 of 5") && en.contains("4 min 46 s"));
        h.jobs[0].exclusive = false;
        h.jobs[0].locks = vec!["search-index".into(), "cache".into()];
        assert!(hint(&h, Language::Ru).is_none());
        assert!(!owns_lock(&h, &h.jobs[0]));
        h.state = HostState::Busy;
        h.cpu_pct = Some(100.);
        assert!(hint(&h, Language::Ru).is_none());
    }

    #[test]
    fn pending_lock_does_not_belong_to_an_unrelated_job() {
        let mut h = HostStatus {
            reachable: true,
            state: HostState::Exclusive,
            max_jobs: 5,
            exclusive_lock: Some(
                json!({"pending":true,"id":"reserved","caller":"codex","project":"docs","cmd":"private"}),
            ),
            jobs: vec![FleetJob {
                id: "other".into(),
                caller: "other".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(!owns_lock(&h, &h.jobs[0]));
        let en = hint(&h, Language::En).unwrap();
        assert!(en.contains("codex · docs · reserved · Starting"));
        assert!(!en.contains("private") && !en.contains("0 s"));
        h.jobs[0].exclusive = true;
        h.jobs.push(FleetJob {
            id: "reserved".into(),
            caller: "codex".into(),
            elapsed_s: 61,
            ..Default::default()
        });
        assert!(!owns_lock(&h, &h.jobs[0]));
        assert!(owns_lock(&h, &h.jobs[1]));
        assert!(
            hint(&h, Language::En)
                .unwrap()
                .contains("Codex · reserved · 1 min 01 s")
        );
        h.jobs.clear();
        h.exclusive_lock = Some(json!({"raw":"private"}));
        let ru = hint(&h, Language::Ru).unwrap();
        assert!(ru.contains("--exclusive") && !ru.contains("private") && !ru.contains("other"));
        h.reachable = false;
        assert!(hint(&h, Language::Ru).is_none());
    }
}
