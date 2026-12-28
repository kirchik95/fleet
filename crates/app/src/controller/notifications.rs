use super::FleetController;
use fleet_core::test_summary::TestSummary;
use fleet_core::{HistoryJob, L10n, Language};
use fleet_macos::{
    defaults::{job_notifications_enabled, save_job_notifications},
    notifications::{NotificationCenter, Permission},
};
use gpui_kit::Context;

pub(crate) struct JobNotifications {
    center: Option<NotificationCenter>,
    pub(crate) enabled: bool,
    pub(crate) requesting: bool,
    pub(crate) permission: Permission,
    revision: u64,
}

impl JobNotifications {
    pub(super) fn new() -> Self {
        Self::with_preference(NotificationCenter::for_app(), job_notifications_enabled())
    }

    fn with_preference(center: Option<NotificationCenter>, enabled: bool) -> Self {
        Self {
            center,
            enabled,
            requesting: false,
            permission: Permission::Undetermined,
            revision: 0,
        }
    }

    pub(crate) fn available(&self) -> bool {
        self.center.is_some()
    }

    fn disable(&mut self) {
        self.revision += 1;
        self.enabled = false;
        self.requesting = false;
        self.permission = Permission::Undetermined;
    }

    fn begin_check(&mut self, request: bool) -> u64 {
        self.requesting = request;
        self.revision += 1;
        self.revision
    }

    /// Only the latest explicit request may change the saved preference.
    fn complete(&mut self, revision: u64, permission: Permission) -> Option<bool> {
        if self.revision != revision {
            return None;
        }
        self.permission = permission;
        if !self.requesting {
            return None;
        }
        self.requesting = false;
        self.enabled = permission == Permission::Allowed;
        Some(self.enabled)
    }

    pub(super) fn post(&self, job: &HistoryJob, text: &str, demo: bool) {
        if self.enabled
            && let Some(center) = &self.center
        {
            let id = format!("fleet.job.{}.{}", job.host, job.id);
            center.post(
                &id,
                if demo {
                    "Fleet Next · Demo"
                } else {
                    "Fleet Next Live"
                },
                text,
            );
        }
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
        if !self.notifications.enabled || !self.notifications.available() {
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

    pub(crate) fn toggle_notifications(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.notifications;
        if state.enabled || state.requesting {
            state.disable();
            save_job_notifications(false);
            cx.notify();
        } else {
            self.check_notification_permission(true, cx);
        }
    }

    pub(super) fn refresh_notification_permission(&mut self, cx: &mut Context<Self>) {
        if self.notifications.enabled && !self.notifications.requesting {
            self.check_notification_permission(false, cx);
        }
    }

    fn check_notification_permission(&mut self, request: bool, cx: &mut Context<Self>) {
        let state = &mut self.notifications;
        let Some(center) = &state.center else { return };
        let mut reply = if request {
            center.request_permission()
        } else {
            center.permission()
        };
        let revision = state.begin_check(request);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let permission = reply.recv().await.unwrap_or(Permission::Failed);
            let _ = this.update(cx, |ctrl, cx| {
                if let Some(enabled) = ctrl.notifications.complete(revision, permission) {
                    save_job_notifications(enabled);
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
        let mut state = JobNotifications::with_preference(None, false);
        for reply in [Permission::Denied, Permission::Failed, Permission::Allowed] {
            let revision = state.begin_check(true);
            assert!(!state.enabled);
            let expected = reply == Permission::Allowed;
            assert_eq!(state.complete(revision, reply), Some(expected));
            assert_eq!(state.enabled, expected);
            assert!(!state.requesting);
        }
        state.disable();
        assert!(!state.enabled);
    }

    #[test]
    fn turning_off_while_the_prompt_is_open_ignores_a_late_grant() {
        let mut state = JobNotifications::with_preference(None, false);
        let revision = state.begin_check(true);
        state.disable();
        assert_eq!(state.complete(revision, Permission::Allowed), None);
        assert!(!state.enabled);
        assert!(!state.requesting);
    }

    #[test]
    fn reading_system_settings_preserves_the_saved_preference() {
        for saved in [true, false] {
            let mut state = JobNotifications::with_preference(None, saved);
            let revision = state.begin_check(false);
            assert_eq!(state.complete(revision, Permission::Denied), None);
            assert_eq!(state.enabled, saved);
            assert_eq!(state.permission, Permission::Denied);
        }
    }
}
