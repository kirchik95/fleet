use super::FleetController;
use fleet_core::HistoryJob;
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

impl FleetController {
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
