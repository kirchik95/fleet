//! Only a request accepted from this app can be run again. Worker history
//! tells us when it finished, never what to execute or which files to send.
use super::{ActiveModal, DockTab, FleetController};
use fleet_core::{
    HostStatus, L10n, RunTaskRequest, RunTaskResponse,
    cli::{JobIssue, UnconfirmedLaunch},
};
use gpui_kit::Context;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

type JobKey = (String, String);
const MAX_LAUNCHES: usize = 64;

// Commands can contain private values. Do not serialize, log or persist these records.
#[derive(Default)]
pub(super) struct LaunchHistory {
    launches: VecDeque<Launch>,
    checking: bool,
}

struct Launch {
    key: JobKey,
    ssh: String,
    request: RunTaskRequest,
    repeat: Repeat,
}

enum Repeat {
    Available,
    Submitting,
    Running(RepeatJob),
    Unconfirmed(RepeatJob),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RepeatJob {
    key: JobKey,
    ssh: Option<String>,
    checked: Option<Instant>,
    confirming: bool,
}

impl RepeatJob {
    fn new(hosts: &[HostStatus], host: &str, id: &str) -> Self {
        Self {
            key: (host.into(), id.into()),
            ssh: hosts.iter().find(|h| h.name == host).map(|h| h.ssh.clone()),
            checked: None,
            confirming: false,
        }
    }

    fn worker<'a>(&self, hosts: &'a [HostStatus]) -> Option<&'a HostStatus> {
        hosts.iter().find(|h| {
            h.name == self.key.0
                && Some(&h.ssh) == self.ssh.as_ref()
                && h.reachable
                && !matches!(h.transport.as_str(), "deferred" | "disabled")
                && h.admission_blocked.as_deref() != Some("off")
        })
    }

    fn active(&self, host: &HostStatus) -> bool {
        host.jobs.iter().any(|j| j.id == self.key.1)
    }
}

fn completed<'a>(hosts: &'a [HostStatus], key: &JobKey) -> Option<&'a HostStatus> {
    hosts.iter().find(|h| {
        h.name == key.0
            && h.reachable
            && !h.jobs.iter().any(|j| j.id == key.1)
            && h.history
                .iter()
                .any(|j| j.id == key.1 && (j.host.is_empty() || j.host == h.name))
    })
}

impl LaunchHistory {
    fn finish(
        &mut self,
        origin: Option<&JobKey>,
        result: &anyhow::Result<RunTaskResponse>,
        request: RunTaskRequest,
        hosts: &[HostStatus],
    ) {
        if let Some(key) = origin
            && let Some(source) = self.launches.iter_mut().find(|entry| &entry.key == key)
        {
            source.repeat = match result {
                Ok(job) => Repeat::Running(RepeatJob::new(hosts, &job.host, &job.job_id)),
                Err(err) => match err.downcast_ref::<UnconfirmedLaunch>() {
                    Some(launch) => {
                        let (host, id) = launch.job_key();
                        Repeat::Unconfirmed(RepeatJob::new(hosts, host, id))
                    }
                    None => Repeat::Available,
                },
            };
        }
        let Ok(job) = result else { return };
        let Some(host) = hosts.iter().find(|h| h.name == job.host) else {
            return;
        };
        if !job.ok || job.job_id.is_empty() || (request.host != "auto" && request.host != job.host)
        {
            return;
        }
        let key = (job.host.clone(), job.job_id.clone());
        self.launches.retain(|entry| entry.key != key);
        self.launches.push_front(Launch {
            key,
            ssh: host.ssh.clone(),
            request,
            repeat: Repeat::Available,
        });
        self.launches.truncate(MAX_LAUNCHES);
    }

    fn observe(&mut self, hosts: &[HostStatus]) {
        for entry in &mut self.launches {
            let (Repeat::Running(job) | Repeat::Unconfirmed(job)) = &entry.repeat else {
                continue;
            };
            let worker = job.worker(hosts);
            if worker.is_some_and(|h| job.active(h)) {
                if matches!(entry.repeat, Repeat::Unconfirmed(_)) {
                    entry.repeat = Repeat::Running(RepeatJob {
                        checked: None,
                        confirming: false,
                        ..job.clone()
                    });
                }
            } else if worker.is_some() && completed(hosts, &job.key).is_some() {
                entry.repeat = Repeat::Available;
            } else if matches!(entry.repeat, Repeat::Running(_)) {
                // A missing recent result is not proof of completion.
                entry.repeat = Repeat::Unconfirmed(job.clone());
            } else if job.confirming && worker.is_none_or(|h| h.starting_jobs != 0) {
                entry.repeat = Repeat::Unconfirmed(RepeatJob {
                    confirming: false,
                    ..job.clone()
                });
            }
        }
    }

    // Only check a visible source row. Bound concurrent lookups and avoid
    // sending a request on every poll for an unavailable result.
    fn next_check(&mut self, hosts: &[HostStatus], now: Instant) -> Option<(JobKey, RepeatJob)> {
        if self.checking {
            return None;
        }
        let (source, job) = self
            .launches
            .iter_mut()
            .filter_map(|entry| {
                let Repeat::Unconfirmed(job) = &mut entry.repeat else {
                    return None;
                };
                let worker = job.worker(hosts)?;
                (worker.starting_jobs == 0
                    && !job.active(worker)
                    && completed(hosts, &entry.key)?.ssh == entry.ssh
                    && job
                        .checked
                        .is_none_or(|t| now.duration_since(t) >= Duration::from_secs(60)))
                .then_some((&entry.key, job))
            })
            .min_by_key(|(_, job)| job.checked)?;
        job.checked = Some(now);
        job.confirming = false;
        self.checking = true;
        Some((source.clone(), job.clone()))
    }

    fn finish_check(
        &mut self,
        source: &JobKey,
        job: &RepeatJob,
        hosts: &[HostStatus],
        finished: bool,
    ) {
        self.checking = false;
        if finished
            && job.worker(hosts).is_some_and(|h| !job.active(h))
            && let Some(entry) = self.launches.iter_mut().find(|e| &e.key == source)
            && matches!(&entry.repeat, Repeat::Unconfirmed(next) if next == job)
            && completed(hosts, source).is_some_and(|h| h.ssh == entry.ssh)
        {
            entry.repeat = Repeat::Available;
        }
    }

    fn lookup(&self, host: &str, id: &str, hosts: &[HostStatus]) -> Option<&Launch> {
        let entry = self
            .launches
            .iter()
            .find(|e| e.key.0 == host && e.key.1 == id)?;
        let worker = completed(hosts, &entry.key)?;
        (entry.ssh == worker.ssh).then_some(entry)
    }

    // LOST can mean only the runner died. The command can still be active.
    // Acknowledge a manual check separately from requesting a new launch.
    fn manual_check(&mut self, source: &JobKey, expected: &RepeatJob, cancel: bool) {
        let Some(entry) = self.launches.iter_mut().find(|e| &e.key == source) else {
            return;
        };
        let Repeat::Unconfirmed(job) = &mut entry.repeat else {
            return;
        };
        if job != expected || job.checked.is_none() || self.checking {
            return;
        }
        if job.confirming && !cancel {
            entry.repeat = Repeat::Available;
        } else {
            job.confirming = !cancel;
        }
    }

    fn begin(&mut self, key: &JobKey) -> Option<RunTaskRequest> {
        let entry = self.launches.iter_mut().find(|e| &e.key == key)?;
        if !matches!(entry.repeat, Repeat::Available) {
            return None;
        }
        entry.repeat = Repeat::Submitting;
        Some(entry.request.clone())
    }
}

#[derive(Clone)]
pub(crate) struct RerunButton {
    pub label: &'static str,
    pub hint: String,
    pub enabled: bool,
    manual: Option<RepeatJob>,
}

impl RerunButton {
    pub fn confirming(&self) -> bool {
        self.manual.as_ref().is_some_and(|job| job.confirming)
    }

    /// A poll can replace one action with another under the pointer. A press must not go over.
    pub fn id(&self) -> &'static str {
        match &self.manual {
            None => "history-rerun",
            Some(job) if job.confirming => "history-confirm-stopped",
            Some(_) => "history-check",
        }
    }
}

impl FleetController {
    #[cfg(feature = "screenshots")]
    pub(crate) fn show_rerun_example(&mut self, confirming: bool) {
        let host = &self.hosts[0];
        let job = &host.history[0];
        let response = RunTaskResponse {
            ok: true,
            host: host.name.clone(),
            job_id: job.id.clone(),
            ..Default::default()
        };
        let request = RunTaskRequest {
            host: host.name.clone(),
            label: job.label.clone(),
            cmd: "cargo build".into(),
            groups: vec![],
            cwd: String::new(),
            bg: false,
            exclusive: false,
            locks: vec![],
            sync_local_dir: None,
            capture_changes: false,
            queue_priority: None,
            prefer_measured: false,
            forecast_choice: false,
        };
        self.finish_launch(None, &Ok(response), request);
        if confirming && let Some(source) = self.reruns.launches.front_mut() {
            self.auto_refresh = true;
            let mut job = RepeatJob::new(&self.hosts, &source.key.0, "104458-build-287dcf04");
            job.checked = Some(Instant::now());
            job.confirming = true;
            source.repeat = Repeat::Unconfirmed(job);
        }
    }

    pub(super) fn finish_launch(
        &mut self,
        origin: Option<&JobKey>,
        result: &anyhow::Result<RunTaskResponse>,
        request: RunTaskRequest,
    ) {
        self.reruns.finish(origin, result, request, &self.hosts);
    }

    pub(super) fn observe_reruns(&mut self, cx: &mut Context<Self>) {
        self.reruns.observe(&self.hosts);
        if !self.auto_refresh || self.client.is_demo() {
            return;
        }
        let Some((source, job)) = self.reruns.next_check(&self.hosts, Instant::now()) else {
            return;
        };
        let client = self.client.clone();
        let generation = self.monitor.generation;
        let target = job.clone();
        self.background(
            async move {
                let Some(ssh) = &target.ssh else {
                    return Ok(false);
                };
                Ok(client
                    .confirm_finished(&target.key.0, &target.key.1, ssh)
                    .await)
            },
            cx,
            move |ctrl, result, cx| {
                let finished = ctrl.auto_refresh
                    && ctrl.monitor.generation == generation
                    && ctrl.last_error.is_none()
                    && result.unwrap_or(false);
                ctrl.reruns
                    .finish_check(&source, &job, &ctrl.hosts, finished);
                cx.notify();
            },
        );
    }

    pub(crate) fn rerun_button(&self, host: &str, id: &str) -> Option<RerunButton> {
        let launch = self.reruns.lookup(host, id, &self.hosts)?;
        let lang = self.language;
        let label = L10n::pick(lang, "Повторить", "Run again");
        let (label, hint, enabled) = match launch.repeat {
            Repeat::Submitting => (
                L10n::pick(lang, "Запуск…", "Starting…"),
                L10n::pick(
                    lang,
                    "Fleet ждёт подтверждения запуска.",
                    "Waiting for launch confirmation.",
                ),
                false,
            ),
            Repeat::Running(_) => (
                L10n::pick(lang, "В работе", "Running"),
                L10n::pick(
                    lang,
                    "Дождитесь завершения повтора.",
                    "Wait for the new job to finish.",
                ),
                false,
            ),
            Repeat::Unconfirmed(ref job) => {
                let worker = job.worker(&self.hosts);
                let enabled = self.auto_refresh
                    && self.last_error.is_none()
                    && !self.busy_action
                    && self.active_modal == ActiveModal::None
                    && !self.reruns.checking
                    && job.checked.is_some()
                    && worker.is_some_and(|h| h.starting_jobs == 0 && !job.active(h));
                let hint = if worker.is_some() {
                    let command = JobIssue::ResultUnknown.next_step(&job.key.0, &job.key.1);
                    let check = L10n::pick(
                        lang,
                        "Проверьте задачу. При LOST или UNKNOWN команда может ещё работать.",
                        "Check the job. The command may still be running after LOST or UNKNOWN.",
                    );
                    format!("{check} {command}")
                } else {
                    let check = L10n::pick(
                        lang,
                        "Проверьте подключение к машине",
                        "Check the connection to",
                    );
                    format!("{check} {} · {}", job.key.0, job.key.1)
                };
                return Some(RerunButton {
                    label: if enabled && job.confirming {
                        L10n::pick(lang, "Команда остановлена", "I verified it stopped")
                    } else if enabled {
                        L10n::pick(lang, "Проверить…", "Check status…")
                    } else {
                        L10n::pick(lang, "Нет подтверждения", "Unconfirmed")
                    },
                    hint,
                    enabled,
                    manual: Some(job.clone()),
                });
            }
            Repeat::Available if self.last_error.is_some() => (
                label,
                L10n::pick(lang, "Обновите данные о машинах.", "Refresh worker status."),
                false,
            ),
            Repeat::Available if self.busy_action || self.active_modal != ActiveModal::None => (
                label,
                L10n::pick(
                    lang,
                    "Дождитесь завершения операции.",
                    "Wait for the current operation to finish.",
                ),
                false,
            ),
            Repeat::Available => (
                label,
                L10n::pick(
                    lang,
                    "Fleet повторит запуск с исходными параметрами. При копировании Fleet возьмёт текущие файлы проекта.",
                    "Run with the original settings. Sync uses the current project files.",
                ),
                true,
            ),
        };
        Some(RerunButton {
            label,
            hint: hint.into(),
            enabled,
            manual: None,
        })
    }

    pub(crate) fn rerun(
        &mut self,
        host: &str,
        id: &str,
        shown: &RerunButton,
        cancel: bool,
        cx: &mut Context<Self>,
    ) {
        // Never reinterpret a click on "Result unknown" as "Run again" after a refresh.
        if self.dock_tab != DockTab::History
            || self.queue_state.confirming_quit
            || !shown.enabled
            || !self
                .rerun_button(host, id)
                .is_some_and(|b| b.enabled && b.manual == shown.manual)
        {
            return;
        }
        let origin = (host.to_owned(), id.to_owned());
        if let Some(job) = &shown.manual {
            self.reruns.manual_check(&origin, job, cancel);
            cx.notify();
        } else if !cancel && let Some(request) = self.reruns.begin(&origin) {
            self.submit_run_task_inner(request, None, Some(origin), None, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fleet_core::{FleetJob, HistoryJob};

    fn request() -> RunTaskRequest {
        RunTaskRequest {
            host: "auto".into(),
            groups: vec!["local".into(), "spare".into()],
            cmd: format!("printf '%s' '{}'", "z".repeat(512)),
            label: "quoted command".into(),
            cwd: String::new(),
            bg: false,
            exclusive: false,
            locks: vec!["port-8100".into()],
            sync_local_dir: Some("/tmp/my project".into()),
            capture_changes: true,
            queue_priority: Some("high".into()),
            prefer_measured: true,
            forecast_choice: false,
        }
    }

    fn accepted(host: &str, id: &str) -> anyhow::Result<RunTaskResponse> {
        Ok(RunTaskResponse {
            ok: true,
            host: host.into(),
            job_id: id.into(),
            ..Default::default()
        })
    }

    fn worker(name: &str, id: &str) -> HostStatus {
        HostStatus {
            name: name.into(),
            ssh: format!("ssh-{name}"),
            reachable: true,
            history: vec![HistoryJob {
                id: id.into(),
                cmd: "do not execute this value".into(),
                label: "different label".into(),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[test]
    fn only_a_finished_local_launch_on_the_same_worker_is_available() {
        let mut book = LaunchHistory::default();
        let mut hosts = [worker("a", "1"), worker("b", "1")];
        assert!(book.lookup("a", "1", &hosts).is_none());
        book.finish(None, &accepted("a", "1"), request(), &hosts);
        assert!(book.lookup("b", "1", &hosts).is_none());
        assert!(book.lookup("a", "other", &hosts).is_none());
        let key = book.lookup("a", "1", &hosts).unwrap().key.clone();
        let rerun = book.begin(&key).unwrap();
        assert_eq!(rerun.cli_preview(), request().cli_preview());
        assert_eq!(rerun.cmd, request().cmd);
        assert_eq!(rerun.host, "auto");
        assert!(rerun.prefer_measured);
        assert_eq!(rerun.queue_priority.as_deref(), Some("high"));

        hosts[0].jobs.push(FleetJob {
            id: "1".into(),
            ..Default::default()
        });
        assert!(book.lookup("a", "1", &hosts).is_none());
        hosts[0].jobs.clear();
        hosts[0].ssh = "replacement".into();
        assert!(book.lookup("a", "1", &hosts).is_none());
        hosts[0].ssh = "ssh-a".into();
        hosts[0].history.clear();
        assert!(book.lookup("a", "1", &hosts).is_none());
    }

    #[test]
    fn duplicate_clicks_are_blocked_until_rejection_or_confirmed_completion() {
        let mut book = LaunchHistory::default();
        let mut hosts = [worker("a", "1"), worker("b", "other")];
        book.finish(None, &accepted("a", "1"), request(), &hosts);
        let key = ("a".into(), "1".into());
        let first = book.begin(&key).unwrap();
        assert!(book.begin(&key).is_none());
        book.finish(
            Some(&key),
            &Err(anyhow::anyhow!("cancelled")),
            first,
            &hosts,
        );
        let retry = book.begin(&key).unwrap();
        book.finish(Some(&key), &accepted("b", "1"), retry, &hosts);
        book.observe(&hosts);
        assert!(book.begin(&key).is_none());
        hosts[1] = worker("b", "1");
        book.observe(&hosts);
        assert!(book.lookup("b", "1", &hosts).is_some());
        assert!(book.begin(&key).is_some());
    }

    fn repeat_on_other_worker(hosts: &[HostStatus]) -> (LaunchHistory, JobKey) {
        let mut book = LaunchHistory::default();
        let key = ("a".into(), "original".into());
        book.finish(None, &accepted("a", "original"), request(), hosts);
        let again = book.begin(&key).unwrap();
        book.finish(Some(&key), &accepted("b", "repeat"), again, hosts);
        (book, key)
    }

    #[test]
    fn a_rerun_outside_recent_history_needs_a_confirmed_result() {
        let mut hosts = [worker("a", "original"), worker("b", "old")];
        let (mut book, key) = repeat_on_other_worker(&hosts);
        hosts[1].jobs.push(FleetJob {
            id: "repeat".into(),
            ..Default::default()
        });
        book.observe(&hosts);
        let now = Instant::now();
        assert!(book.next_check(&hosts, now).is_none());
        hosts[1].jobs.clear();
        hosts[1].history = (0..12)
            .map(|i| HistoryJob {
                id: format!("later-{i}"),
                host: "b".into(),
                ..Default::default()
            })
            .collect();
        book.observe(&hosts);
        assert!(matches!(
            book.lookup("a", "original", &hosts).unwrap().repeat,
            Repeat::Unconfirmed(_)
        ));
        let (source, job) = book.next_check(&hosts, now).unwrap();
        assert_eq!(source, key);
        assert_eq!(job.key, ("b".into(), "repeat".into()));
        assert!(book.next_check(&hosts, now).is_none());
        book.finish_check(&source, &job, &hosts, false);
        assert!(book.begin(&key).is_none());
        assert!(book.next_check(&hosts, now).is_none());
        let (_, retry) = book
            .next_check(&hosts, now + Duration::from_secs(61))
            .unwrap();
        book.finish_check(&source, &retry, &hosts, true);
        assert!(book.begin(&key).is_some());
    }

    #[test]
    fn lost_result_requires_manual_verification_then_a_separate_launch() {
        let hosts = [worker("a", "original"), worker("b", "old")];
        let (mut book, key) = repeat_on_other_worker(&hosts);
        book.observe(&hosts);
        let (_, target) = book.next_check(&hosts, Instant::now()).unwrap();
        book.finish_check(&key, &target, &hosts, false);
        assert!(book.begin(&key).is_none());
        book.manual_check(&key, &target, false);
        // A second click on the previous button cannot confirm anything.
        book.manual_check(&key, &target, false);
        assert!(book.begin(&key).is_none());
        let prompt = RepeatJob {
            confirming: true,
            ..target.clone()
        };
        book.manual_check(&key, &prompt, true);
        book.manual_check(&key, &prompt, false);
        assert!(book.begin(&key).is_none());
        book.manual_check(&key, &target, false);
        book.manual_check(&key, &prompt, false);
        assert!(matches!(
            book.lookup("a", "original", &hosts).unwrap().repeat,
            Repeat::Available
        ));
        assert_eq!(book.begin(&key).unwrap().cmd, request().cmd);
    }

    #[test]
    fn a_stale_manual_confirmation_cannot_release_an_active_repeat() {
        let mut hosts = [worker("a", "original"), worker("b", "old")];
        let (mut book, key) = repeat_on_other_worker(&hosts);
        book.observe(&hosts);
        let (_, target) = book.next_check(&hosts, Instant::now()).unwrap();
        book.finish_check(&key, &target, &hosts, false);
        book.manual_check(&key, &target, false);
        let prompt = RepeatJob {
            confirming: true,
            ..target
        };
        hosts[1].ssh = "replacement".into();
        book.observe(&hosts);
        book.manual_check(&key, &prompt, false);
        assert!(book.begin(&key).is_none());
        hosts[1].ssh = "ssh-b".into();
        hosts[1].jobs.push(FleetJob {
            id: "repeat".into(),
            ..Default::default()
        });
        book.observe(&hosts);
        book.manual_check(&key, &prompt, false);
        assert!(book.begin(&key).is_none());
    }

    #[test]
    fn offline_replaced_or_active_workers_cannot_unlock_a_repeat() {
        let mut hosts = [worker("a", "original"), worker("b", "old")];
        let (mut book, key) = repeat_on_other_worker(&hosts);
        let now = Instant::now();
        hosts[1].reachable = false;
        book.observe(&hosts);
        assert!(book.next_check(&hosts, now).is_none());
        hosts[1].reachable = true;
        hosts[1].transport = "disabled".into();
        book.observe(&hosts);
        assert!(book.next_check(&hosts, now).is_none());
        hosts[1].transport = "ssh".into();
        let (_, target) = book.next_check(&hosts, now).unwrap();
        hosts[1] = worker("b", "repeat");
        hosts[1].ssh = "replacement".into();
        book.observe(&hosts);
        book.finish_check(&key, &target, &hosts, true);
        assert!(book.begin(&key).is_none());
        assert!(
            book.next_check(&hosts, now + Duration::from_secs(61))
                .is_none()
        );
        hosts[1].ssh = "ssh-b".into();
        hosts[1].jobs.push(FleetJob {
            id: "repeat".into(),
            ..Default::default()
        });
        book.observe(&hosts);
        assert!(book.begin(&key).is_none());
        hosts[1].jobs.clear();
        book.observe(&hosts);
        assert!(book.begin(&key).is_some());
    }

    #[test]
    fn failed_submissions_and_old_launches_leave_no_replayable_command() {
        let mut book = LaunchHistory::default();
        let hosts = [worker("a", "0")];
        book.finish(None, &Err(anyhow::anyhow!("failed")), request(), &hosts);
        assert!(book.launches.is_empty());
        for i in 0..=MAX_LAUNCHES {
            book.finish(None, &accepted("a", &i.to_string()), request(), &hosts);
        }
        assert_eq!(book.launches.len(), MAX_LAUNCHES);
        assert!(book.lookup("a", "0", &hosts).is_none());
    }
}
