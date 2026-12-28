use super::FleetController;
use fleet_core::test_summary::TestSummary;
use fleet_core::{HistoryJob, HostStatus, L10n, Language};
use fleet_macos::{
    defaults::{
        job_notifications_enabled, recovery_notifications_enabled, save_job_notifications,
        save_recovery_notifications,
    },
    notifications::{NotificationCenter, Permission},
};
use gpui_kit::Context;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum NotificationKind {
    Job,
    Recovery,
}

impl NotificationKind {
    fn save(self, enabled: bool) {
        match self {
            Self::Job => save_job_notifications(enabled),
            Self::Recovery => save_recovery_notifications(enabled),
        }
    }
}

pub(crate) struct Notifications {
    center: Option<NotificationCenter>,
    pub(crate) jobs: bool,
    pub(crate) recoveries: bool,
    pending: Vec<NotificationKind>,
    pub(crate) permission: Permission,
    revision: u64,
}

impl Notifications {
    pub(super) fn new() -> Self {
        Self::with_preferences(
            NotificationCenter::for_app(),
            job_notifications_enabled(),
            recovery_notifications_enabled(),
        )
    }

    fn with_preferences(center: Option<NotificationCenter>, jobs: bool, recoveries: bool) -> Self {
        Self {
            center,
            jobs,
            recoveries,
            pending: Vec::new(),
            permission: Permission::Undetermined,
            revision: 0,
        }
    }

    pub(crate) fn available(&self) -> bool {
        self.center.is_some()
    }

    pub(crate) fn requesting(&self) -> bool {
        !self.pending.is_empty()
    }

    pub(crate) fn checked(&self, kind: NotificationKind) -> bool {
        let enabled = match kind {
            NotificationKind::Job => self.jobs,
            NotificationKind::Recovery => self.recoveries,
        };
        enabled || self.pending.contains(&kind)
    }

    fn set(&mut self, kind: NotificationKind, enabled: bool) {
        match kind {
            NotificationKind::Job => self.jobs = enabled,
            NotificationKind::Recovery => self.recoveries = enabled,
        }
    }

    fn disable(&mut self, kind: NotificationKind) {
        self.pending.retain(|&other| other != kind);
        self.set(kind, false);
        if !self.requesting() {
            self.revision += 1;
            if !self.jobs && !self.recoveries {
                self.permission = Permission::Undetermined;
            }
        }
    }

    /// Both switches can share one macOS prompt. A passive check never joins it.
    fn begin_check(&mut self, request: Option<NotificationKind>) -> Option<u64> {
        let waiting = self.requesting();
        if let Some(kind) = request
            && !self.checked(kind)
        {
            self.pending.push(kind);
        }
        if waiting {
            return None;
        }
        self.revision += 1;
        Some(self.revision)
    }

    /// Only switches still pending when the reply arrives may change.
    fn complete(&mut self, revision: u64, permission: Permission) -> Vec<NotificationKind> {
        if self.revision != revision {
            return Vec::new();
        }
        self.permission = permission;
        let pending = std::mem::take(&mut self.pending);
        for &kind in &pending {
            self.set(kind, permission == Permission::Allowed);
        }
        pending
    }

    pub(super) fn post(&self, job: &HistoryJob, text: &str, demo: bool) {
        if self.jobs
            && let Some(center) = &self.center
        {
            let id = format!("fleet.job.{}.{}", job.host, job.id);
            center.post(&id, title(demo), text);
        }
    }

    pub(super) fn post_recovery(&self, host: &HostStatus, lang: Language, demo: bool) {
        if self.recoveries
            && let Some(center) = &self.center
        {
            let id = format!("fleet.recovery.{}", host.name);
            center.post(&id, title(demo), &recovery_body(host.title(), lang));
        }
    }
}

fn title(demo: bool) -> &'static str {
    if demo {
        "Fleet Next · Demo"
    } else {
        "Fleet Next Live"
    }
}

fn recovery_body(machine: &str, lang: Language) -> String {
    match lang {
        Language::Ru => format!("Машина «{machine}» снова в сети."),
        Language::En => format!("{machine} is back online."),
    }
}

fn notification_body(text: String, tests: Option<&TestSummary>, lang: Language) -> String {
    let Some(tests) = tests else { return text };
    let summary = if tests.no_tests {
        L10n::no_tests(lang).to_owned()
    } else if tests.measured > 0 {
        let count = L10n::benchmark_count(lang, tests.measured);
        if tests.passed == 0 && tests.failed == 0 && tests.skipped == 0 {
            count
        } else {
            format!("{} · {count}", L10n::test_counts(lang, tests).join(" · "))
        }
    } else {
        L10n::test_counts(lang, tests).join(" · ")
    };
    format!("{text}\n{summary}")
}

impl FleetController {
    pub(super) fn notify_job_result(&self, job: &HistoryJob, text: &str, cx: &mut Context<Self>) {
        if !self.notifications.jobs || !self.notifications.available() {
            return;
        }
        let client = self.client.clone();
        let demo = client.is_demo();
        if demo || job.stopped == Some(true) {
            self.notifications.post(job, text, demo);
            return;
        }
        let (host, id) = (job.host.clone(), job.id.clone());
        let job = job.clone();
        let text = text.to_owned();
        let lang = self.language;
        self.background(
            async move {
                Ok(client
                    .finished_log(&host, &id, 0)
                    .await
                    .and_then(|result| result.tests))
            },
            cx,
            move |ctrl, result, _| {
                let tests = result.ok().flatten();
                let body = notification_body(text, tests.as_ref(), lang);
                // post() checks again in case the user disabled alerts during the read.
                ctrl.notifications.post(&job, &body, false);
            },
        );
    }

    pub(crate) fn toggle_notifications(&mut self, kind: NotificationKind, cx: &mut Context<Self>) {
        let state = &mut self.notifications;
        if state.checked(kind) {
            state.disable(kind);
            kind.save(false);
            cx.notify();
        } else {
            self.check_notification_permission(Some(kind), cx);
        }
    }

    pub(super) fn refresh_notification_permission(&mut self, cx: &mut Context<Self>) {
        if self.notifications.jobs || self.notifications.recoveries {
            self.check_notification_permission(None, cx);
        }
    }

    fn check_notification_permission(
        &mut self,
        request: Option<NotificationKind>,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.notifications;
        if !state.available() {
            return;
        }
        let revision = state.begin_check(request);
        cx.notify();
        let (Some(revision), Some(center)) = (revision, &state.center) else {
            return;
        };
        let mut reply = if request.is_some() {
            center.request_permission()
        } else {
            center.permission()
        };
        cx.spawn(async move |this, cx| {
            let permission = reply.recv().await.unwrap_or(Permission::Failed);
            let _ = this.update(cx, |ctrl, cx| {
                for kind in ctrl.notifications.complete(revision, permission) {
                    kind.save(permission == Permission::Allowed);
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use NotificationKind::{Job, Recovery};

    #[test]
    fn a_zero_run_with_a_successful_exit_still_warns_in_the_selected_language() {
        let tests =
            fleet_core::test_summary::parse_tests(include_str!("../screenshots/test-empty.txt"))
                .unwrap();
        assert_eq!(tests.filtered_out, 5);
        let body = |tests| notification_body("Done".into(), tests, Language::En);
        assert_eq!(body(None), "Done");
        assert_eq!(body(Some(&tests)), "Done\nNo tests ran");
        let tests =
            fleet_core::test_summary::parse_tests(include_str!("../screenshots/test-failure.txt"))
                .unwrap();
        assert_eq!(
            notification_body("Ошибка".into(), Some(&tests), Language::Ru),
            "Ошибка\nУспешно 3 · С ошибкой 1 · Пропущено 1"
        );
    }

    #[test]
    fn benchmark_notifications_distinguish_measurements_from_empty_runs() {
        let tests = TestSummary {
            framework: "cargo".into(),
            measured: 3,
            ..Default::default()
        };
        assert_eq!(
            notification_body("Done".into(), Some(&tests), Language::En),
            "Done\n3 measured"
        );
        assert_eq!(
            notification_body("Готово".into(), Some(&tests), Language::Ru),
            "Готово\nЗамеров 3"
        );
    }

    #[test]
    fn only_a_granted_request_turns_on_notifications() {
        for kind in [Job, Recovery] {
            let mut state = Notifications::with_preferences(None, false, false);
            for reply in [Permission::Denied, Permission::Failed, Permission::Allowed] {
                let revision = state.begin_check(Some(kind)).unwrap();
                assert!(state.checked(kind));
                assert!(!state.jobs && !state.recoveries);
                assert_eq!(state.complete(revision, reply), [kind]);
                let allowed = reply == Permission::Allowed;
                assert_eq!(state.jobs, allowed && kind == Job);
                assert_eq!(state.recoveries, allowed && kind == Recovery);
                assert!(!state.requesting());
            }
            state.disable(kind);
            assert!(!state.jobs && !state.recoveries);
        }
    }

    #[test]
    fn turning_off_while_the_prompt_is_open_ignores_a_late_grant() {
        let mut state = Notifications::with_preferences(None, true, false);
        let revision = state.begin_check(Some(Recovery)).unwrap();
        state.disable(Recovery);
        assert!(state.complete(revision, Permission::Allowed).is_empty());
        assert!(state.jobs);
        assert!(!state.recoveries);
        assert!(!state.requesting());
    }

    #[test]
    fn a_shared_permission_reply_only_affects_switches_still_selected() {
        let mut state = Notifications::with_preferences(None, false, false);
        let revision = state.begin_check(Some(Job)).unwrap();
        assert!(state.begin_check(Some(Recovery)).is_none());
        state.disable(Job);
        assert_eq!(state.complete(revision, Permission::Allowed), [Recovery]);
        assert!(!state.jobs && state.recoveries);
        let revision = state.begin_check(Some(Job)).unwrap();
        assert_eq!(state.complete(revision, Permission::Denied), [Job]);
        assert!(!state.jobs && state.recoveries);
    }

    #[test]
    fn reading_system_settings_preserves_the_saved_preference() {
        for saved in [(true, false), (false, true), (true, true), (false, false)] {
            let mut state = Notifications::with_preferences(None, saved.0, saved.1);
            let revision = state.begin_check(None).unwrap();
            assert!(state.complete(revision, Permission::Denied).is_empty());
            assert_eq!((state.jobs, state.recoveries), saved);
            assert_eq!(state.permission, Permission::Denied);
        }
    }

    #[test]
    fn recovery_uses_the_machine_label_in_the_selected_language() {
        assert_eq!(
            recovery_body("Mac mini", Language::En),
            "Mac mini is back online."
        );
        assert_eq!(
            recovery_body("Mac mini", Language::Ru),
            "Машина «Mac mini» снова в сети."
        );
    }
}
