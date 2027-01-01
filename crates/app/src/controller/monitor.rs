use super::{ActiveModal, DockTab, FleetController};
use fleet_core::{
    HistoryJob, HostStatus, L10n, StatusSnapshot, format_menu_bar_summary,
    monitor::daemon::Event as DaemonEvent,
};
use gpui_kit::Context;
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};
use tokio::{
    sync::{mpsc, oneshot},
    task::AbortHandle,
};

const NOTIFY_MIN_DURATION_S: u64 = 20;
const ACTIVE_SECONDS: u64 = 3;
const IDLE_SECONDS: u64 = 15;
const REX_SECONDS: u64 = 9;
const MUTAGEN_SECONDS: u64 = 60;
/// One frame of a 60 Hz screen.
const FRAME: Duration = Duration::from_millis(16);

struct FailedProbe {
    ssh: String,
    delay: Duration,
    retry_at: Instant,
    /// The start of the poll that reported the failure.
    seen: Instant,
}

#[derive(Default)]
struct Retries(HashMap<String, FailedProbe>);

impl Retries {
    // Only a completed failed probe creates a retry. The first snapshot, a
    // changed SSH target and a re-enabled machine have no matching retry.
    fn recovered(&self, host: &HostStatus) -> bool {
        host.reachable
            && !matches!(host.transport.as_str(), "disabled" | "deferred")
            && self
                .0
                .get(&host.name)
                .is_some_and(|last| last.ssh == host.ssh)
    }

    fn record(&mut self, hosts: &[HostStatus], started: Instant) {
        // Only a completed poll can forget a worker or change its retry interval.
        let mut previous = std::mem::take(&mut self.0);
        for host in hosts
            .iter()
            .filter(|h| !h.reachable && h.transport != "disabled")
        {
            let last = previous.remove(&host.name).filter(|p| p.ssh == host.ssh);
            if host.transport == "deferred" {
                if let Some(last) = last {
                    self.0.insert(host.name.clone(), last);
                }
                continue;
            }
            // The daemon can report an attempt that an earlier poll has already shown.
            let old = host
                .last_try_s
                .zip(last.as_ref())
                .is_some_and(|(age, last)| {
                    started.duration_since(last.seen) < Duration::from_secs(age + 1)
                });
            let delay = match last {
                Some(last) if old && started < last.retry_at => {
                    self.0.insert(host.name.clone(), last);
                    continue;
                }
                Some(last) if old => last.delay,
                Some(last) => (last.delay * 2).min(Duration::from_secs(60)),
                None => Duration::from_secs(15),
            };
            self.0.insert(
                host.name.clone(),
                FailedProbe {
                    ssh: host.ssh.clone(),
                    delay,
                    retry_at: started + delay,
                    seen: started,
                },
            );
        }
    }

    fn deferred(&self, now: Instant) -> Vec<(String, String)> {
        self.deferred_except(now, &[])
    }

    fn deferred_except(&self, now: Instant, wake_hosts: &[String]) -> Vec<(String, String)> {
        self.0
            .iter()
            .filter(|(name, probe)| now < probe.retry_at && !wake_hosts.contains(name))
            .map(|(name, probe)| (name.clone(), probe.ssh.clone()))
            .collect()
    }
}

#[derive(Default)]
enum QueuedPoll {
    #[default]
    None,
    Event(Vec<String>),
    Full,
    Explicit,
}

impl QueuedPoll {
    fn include(&mut self, host: Option<String>) {
        match (self, host) {
            (Self::Explicit | Self::Full, _) => {}
            (poll, None) => *poll = Self::Full,
            (poll @ Self::None, Some(name)) => *poll = Self::Event(vec![name]),
            (Self::Event(hosts), Some(name)) if !hosts.contains(&name) => hosts.push(name),
            (Self::Event(_), Some(_)) => {}
        }
    }

    fn take(&mut self, auto_refresh: bool) -> Self {
        let poll = std::mem::take(self);
        if auto_refresh || matches!(poll, Self::Explicit) {
            poll
        } else {
            Self::None
        }
    }
}

fn event_refresh_target(event: &DaemonEvent) -> Option<Option<String>> {
    match event.kind.as_str() {
        "metrics" | "heartbeat" => None,
        _ => Some(event.host.clone()),
    }
}

async fn forward_event(
    tx: &mpsc::Sender<Option<String>>,
    startup: &mut Option<oneshot::Sender<()>>,
    event: &DaemonEvent,
) -> bool {
    // Only skip ready when the initial snapshot is still waiting for this subscription.
    if event.kind == "ready" && startup.take().is_some_and(|gate| gate.send(()).is_ok()) {
        return true;
    }
    let Some(target) = event_refresh_target(event) else {
        return true;
    };
    // Backpressure keeps a full UI queue from dropping the only recovery signal.
    tx.send(target).await.is_ok()
}

#[derive(Default)]
pub(super) struct FleetMonitor {
    empty_catalog: bool,
    subscription: Option<AbortHandle>,
    initial_ready: Option<oneshot::Receiver<()>>,
    pub(super) generation: u64,
    task: Option<AbortHandle>,
    queued: QueuedPoll,
    pub(super) last_success: Option<Instant>,
    last_status: Option<Instant>,
    last_rex: Option<Instant>,
    last_mutagen: Option<Instant>,
    retries: Retries,
    seen_finished: HashSet<(String, String)>,
    history_primed_hosts: HashSet<String>,
}

impl FleetMonitor {
    fn cancel(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.queued = QueuedPoll::None;
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }

    fn should_notify(&mut self, job: &HistoryJob) -> bool {
        job.duration_s >= NOTIFY_MIN_DURATION_S
            && self
                .seen_finished
                .insert((job.host.clone(), job.id.clone()))
            && self.history_primed_hosts.contains(&job.host)
    }

    pub(super) fn checking_mutagen(&mut self) {
        self.last_mutagen = Some(Instant::now());
    }
}

impl Drop for FleetMonitor {
    fn drop(&mut self) {
        if let Some(task) = self.subscription.take() {
            task.abort();
        }
        self.cancel();
    }
}

fn due(last: Option<Instant>, seconds: u64) -> bool {
    last.is_none_or(|t| t.elapsed() >= Duration::from_secs(seconds))
}

/// Keep old cards in place while the corresponding workers are still responding.
/// A successful end marker authorizes removals and final configuration order.
#[derive(Default)]
struct PollOrder(HashMap<String, usize>);

impl PollOrder {
    fn apply(
        &mut self,
        hosts: &mut Vec<HostStatus>,
        index: usize,
        mut host: HostStatus,
        no_rex: bool,
    ) {
        self.0.insert(host.name.clone(), index);
        if let Some(old) = hosts.iter_mut().find(|h| h.name == host.name) {
            if host.transport == "deferred" && !old.reachable && host.ssh == old.ssh {
                host.error = old.error.take();
            }
            if no_rex && host.reachable && host.ssh == old.ssh && host.rex == old.rex {
                host.rex_blocks = std::mem::take(&mut old.rex_blocks);
            }
            *old = host;
        } else {
            // On the first poll, insert new cards in configuration order.
            let position = hosts
                .iter()
                .position(|other| self.0.get(&other.name).is_some_and(|&n| n > index))
                .unwrap_or(hosts.len());
            hosts.insert(position, host);
        }
    }

    fn finish(self, hosts: &mut Vec<HostStatus>) {
        hosts.retain(|host| self.0.contains_key(&host.name));
        hosts.sort_by_key(|host| self.0[&host.name]);
    }
}

impl FleetController {
    pub(crate) fn job_readings_current(&self) -> bool {
        self.auto_refresh
            && self.last_error.is_none()
            && self
                .monitor
                .last_success
                .is_some_and(|last| last.elapsed() < Duration::from_secs(3 * IDLE_SECONDS))
    }

    pub(crate) fn needs_first_worker(&self) -> bool {
        self.monitor.empty_catalog
            && self.hosts.is_empty()
            && self.last_error.is_none()
            && !self.is_polling
    }

    /// Every worker has answered, although the window may not show it yet.
    #[cfg(all(test, feature = "screenshots"))]
    pub(crate) fn all_answered(&self) -> bool {
        let task = self.monitor.task.as_ref();
        task.is_some_and(AbortHandle::is_finished)
    }

    #[cfg(feature = "screenshots")]
    pub(crate) fn show_demo_onboarding(&mut self) {
        self.monitor.empty_catalog = true;
    }

    /// Event bursts are hints to refresh once. Status rows still come from the normal
    /// ordered poll, including direct fallback for workers without a fresh snapshot.
    fn subscribe_to_jobs(&mut self, cx: &mut Context<Self>) {
        let Some(endpoint) = self.client.daemon().cloned() else {
            return;
        };
        let (tx, mut rx) = mpsc::channel(8);
        let (gate, ready) = oneshot::channel();
        self.monitor.initial_ready = Some(ready);
        let task = self.runtime.spawn(async move {
            let mut startup = Some(gate);
            loop {
                if let Ok(mut events) = endpoint.subscribe().await {
                    while let Ok(event) = events.next().await {
                        if !forward_event(&tx, &mut startup, &event).await {
                            return;
                        }
                    }
                    if tx.send(None).await.is_err() {
                        return;
                    }
                }
                // Failed first connection: release the direct poll before retrying.
                startup = None;
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
        });
        self.monitor.subscription = Some(task.abort_handle());
        cx.spawn(async move |this, cx| {
            while let Some(first) = rx.recv().await {
                if this
                    .update(cx, |ctrl, cx| {
                        if ctrl.auto_refresh {
                            ctrl.monitor.queued.include(first);
                            while let Ok(next) = rx.try_recv() {
                                ctrl.monitor.queued.include(next);
                            }
                            ctrl.poll_queued(cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn start_polling(&mut self, cx: &mut Context<Self>) {
        self.load_drafts();
        if self.queue_state.draft_error || !self.queue_state.drafts.is_empty() {
            self.dock_tab = super::DockTab::Queue;
        }
        self.subscribe_to_jobs(cx);
        self.refresh_status_opts(true, Vec::new(), false, cx);
        self.refresh_mutagen_background(cx);

        let rt = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            loop {
                if rt
                    .spawn(async { tokio::time::sleep(Duration::from_secs(ACTIVE_SECONDS)).await })
                    .await
                    .is_err()
                    || this.update(cx, |ctrl, cx| ctrl.poll_due(cx)).is_err()
                {
                    return;
                }
            }
        })
        .detach();
    }

    fn poll_due(&mut self, cx: &mut Context<Self>) {
        if self.map.expire(Instant::now()) {
            cx.notify();
        }
        self.update_due(cx);
        if self.active_modal == ActiveModal::ManageHosts
            && self.editor.tab == super::HostsTab::Monitoring
        {
            self.check_daemon(cx);
        }
        if self
            .toast
            .as_ref()
            .is_some_and(|toast| toast.created_at.elapsed() > Duration::from_secs(5))
        {
            self.toast = None;
            cx.notify();
        }
        if self.main_window_open()
            && (self.auto_refresh || self.queue_state.pending > 0)
            && !self.queue_state.loading
        {
            self.refresh_queue(cx);
        }
        if !self.auto_refresh {
            return;
        }
        if due(self.monitor.last_mutagen, MUTAGEN_SECONDS) {
            self.refresh_mutagen_background(cx);
        }
        let active = self.active_modal != ActiveModal::None
            || self
                .hosts
                .iter()
                .any(|h| !h.jobs.is_empty() || h.starting_jobs > 0);
        let interval = if active { ACTIVE_SECONDS } else { IDLE_SECONDS };
        if !self.is_polling && due(self.monitor.last_status, interval) {
            let include_rex = self.rex_visible() && due(self.monitor.last_rex, REX_SECONDS);
            let deferred = self.monitor.retries.deferred(Instant::now());
            self.refresh_status_opts(!include_rex, deferred, false, cx);
        }
    }

    fn poll_queued(&mut self, cx: &mut Context<Self>) {
        if self.is_polling {
            return;
        }
        let deferred = match self.monitor.queued.take(self.auto_refresh) {
            QueuedPoll::None => return,
            QueuedPoll::Explicit => return self.refresh_status(cx),
            QueuedPoll::Full => Vec::new(),
            QueuedPoll::Event(hosts) => {
                self.monitor.retries.deferred_except(Instant::now(), &hosts)
            }
        };
        self.refresh_status_opts(!self.rex_visible(), deferred, false, cx);
    }

    fn rex_visible(&self) -> bool {
        self.rex && self.dock_shown() && self.dock_tab == DockTab::RexTabs
    }

    pub fn refresh_status(&mut self, cx: &mut Context<Self>) {
        self.refresh_queue(cx);
        if self.is_polling {
            // Coalesce explicit requests. Timer ticks never add extra work.
            self.monitor.queued = QueuedPoll::Explicit;
        } else {
            self.refresh_status_opts(!self.rex_visible(), Vec::new(), true, cx);
        }
    }

    /// The current process may have loaded a previous hosts.json. Ignore its queued rows.
    pub(super) fn hosts_changed(&mut self, cx: &mut Context<Self>) {
        self.monitor.cancel();
        self.monitor.empty_catalog = false;
        self.monitor.retries = Retries::default();
        self.monitor.last_success = None;
        self.is_polling = false;
        self.cleanup.selected.clear();
        self.cleanup.confirm_delete = false;
        self.sync_cleanup_findings();
        self.refresh_status(cx);
    }

    pub(crate) fn refresh_status_opts(
        &mut self,
        no_rex: bool,
        deferred: Vec<(String, String)>,
        explicit: bool,
        cx: &mut Context<Self>,
    ) {
        self.is_polling = true;
        let started = Instant::now();
        self.monitor.last_status = Some(started);
        if !no_rex {
            self.monitor.last_rex = self.monitor.last_status;
        }
        let generation = self.monitor.generation;
        let cold_load = self.hosts.is_empty();
        let (tx, mut rx) = mpsc::channel(256);
        let client = self.client.clone();
        let runtime = self.runtime.clone();
        let initial_ready = self.monitor.initial_ready.take();
        let task = self.runtime.spawn(async move {
            if let Some(ready) = initial_ready {
                // A slow daemon must not hold up the initial SSH fallback.
                let _ = tokio::time::timeout(Duration::from_millis(50), ready).await;
            }
            client.stream_status(no_rex, &deferred, tx).await
        });
        self.monitor.task = Some(task.abort_handle());
        // The invitation to add a worker would blink at each poll of an empty catalog.
        if explicit || !self.monitor.empty_catalog || self.active_modal != ActiveModal::None {
            cx.notify();
        }

        cx.spawn(async move |this, cx| {
            let mut order = PollOrder::default();
            let mut answers = Vec::new();
            // The map keeps its last drawing until a notification, so show each answer without
            // waiting for a slow worker. The answers of one frame share a notification.
            while rx.recv_many(&mut answers, usize::MAX).await > 0 {
                let keep = this
                    .update(cx, |ctrl, cx| {
                        if ctrl.monitor.generation != generation {
                            return false;
                        }
                        for (index, host) in answers.drain(..) {
                            order.apply(&mut ctrl.hosts, index, host, no_rex);
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    return;
                }
                let _ = runtime
                    .spawn(async { tokio::time::sleep(FRAME).await })
                    .await;
            }
            let result = task.await.unwrap_or_else(|e| Err(e.into()));
            let _ = this.update(cx, |ctrl, cx| {
                if ctrl.monitor.generation != generation {
                    return;
                }
                ctrl.monitor.task = None;
                ctrl.is_polling = false;
                ctrl.monitor.empty_catalog = false;
                match result {
                    Ok(elapsed_ms) => {
                        order.finish(&mut ctrl.hosts);
                        if ctrl.notifications.recoveries {
                            for host in &ctrl.hosts {
                                if ctrl.monitor.retries.recovered(host) {
                                    ctrl.notifications.post_recovery(
                                        host,
                                        ctrl.language,
                                        ctrl.client.is_demo(),
                                    );
                                }
                            }
                        }
                        ctrl.monitor.retries.record(&ctrl.hosts, started);
                        ctrl.commit_status(elapsed_ms, cx);
                    }
                    Err(err)
                        if cold_load
                            && !ctrl.client.is_demo()
                            && err.is::<fleet_core::monitor::EmptyCatalog>() =>
                    {
                        ctrl.monitor.empty_catalog = true;
                        ctrl.last_error = None;
                    }
                    Err(err) => {
                        ctrl.last_error = Some(err.to_string());
                        ctrl.cleanup.confirm_delete = false;
                        ctrl.cleanup.selected.clear();
                    }
                }
                ctrl.poll_queued(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn commit_status(&mut self, elapsed_ms: u64, cx: &mut Context<Self>) {
        self.record_direct();
        self.probe_ms = elapsed_ms;
        self.monitor.last_success = Some(Instant::now());
        self.last_error = None;
        self.map.observe(&self.hosts, Instant::now());
        cx.emit(super::AppEvent::StatusUpdated);
        self.sync_cleanup_findings();
        self.observe_reruns(cx);
        self.parallel.observe(&self.hosts);
        let history = StatusSnapshot::history_from(&self.hosts);
        self.announce_finished_jobs(&history, cx);
        self.history = history;
        if !self
            .hosts
            .iter()
            .any(|host| host.name == self.selected_host)
        {
            self.selected_host = self
                .hosts
                .first()
                .map(|h| h.name.clone())
                .unwrap_or_default();
        }
        if let Some(bar) = &mut self.status_bar {
            let tooltip = if self.hosts.is_empty() {
                "Fleet Next …".to_string()
            } else {
                format!("Fleet Next — {}", format_menu_bar_summary(&self.hosts))
            };
            bar.set_tooltip(&tooltip);
        }
        self.refresh_selected_log(cx);
    }

    fn announce_finished_jobs(&mut self, history: &[HistoryJob], cx: &mut Context<Self>) {
        let reachable: Vec<String> = self
            .hosts
            .iter()
            .filter(|h| h.reachable)
            .map(|h| h.name.clone())
            .collect();
        let mut last: Option<(String, bool)> = None;
        // Oldest first, so the toast shows the most recent result.
        for job in history.iter().rev() {
            if !self.monitor.should_notify(job) {
                continue;
            }
            let name = if job.label.is_empty() {
                job.id.as_str()
            } else {
                job.label.as_str()
            };
            let text = if job.stopped == Some(true) {
                L10n::job_stopped(self.language, name, self.title(&job.host))
            } else {
                L10n::job_finished(
                    self.language,
                    name,
                    self.title(&job.host),
                    job.duration_s,
                    job.exit_code,
                )
            };
            // Keep the in-app result and deduplication independent of macOS banners.
            self.notify_job_result(job, &text, cx);
            last = Some((text, job.exit_code != 0));
        }
        self.monitor.history_primed_hosts.extend(reachable);
        if let Some((text, is_error)) = last {
            self.set_toast(text, is_error, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fleet_core::RexBlock;

    fn host(name: &str) -> HostStatus {
        HostStatus {
            name: name.into(),
            reachable: true,
            ..Default::default()
        }
    }

    #[test]
    fn a_recovery_follows_an_actual_failure_once_across_deferred_polls() {
        let mut retries = Retries::default();
        let mut worker = host("test");
        worker.ssh = "test-worker".into();
        let mut poll = |reachable: bool, transport: &str| {
            worker.reachable = reachable;
            worker.transport = transport.into();
            let recovered = retries.recovered(&worker);
            retries.record(std::slice::from_ref(&worker), Instant::now());
            recovered
        };
        assert!(!poll(true, "daemon"));
        assert!(!poll(true, "ssh"));
        assert!(!poll(false, "deferred"));
        assert!(!poll(true, "ssh"));
        assert!(!poll(false, "ssh"));
        assert!(!poll(false, "deferred"));
        assert!(poll(true, "daemon"));
        assert!(!poll(true, "daemon"));
        assert!(!poll(false, "ssh"));
        assert!(poll(true, "ssh"));
    }

    #[test]
    fn new_changed_removed_and_reenabled_workers_do_not_trigger_recovery() {
        let mut retries = Retries::default();
        let mut online = host("mac");
        online.ssh = "worker".into();
        let mut offline = online.clone();
        offline.reachable = false;
        offline.transport = "ssh".into();
        let now = Instant::now();
        assert!(!retries.recovered(&online));
        retries.record(std::slice::from_ref(&offline), now);
        assert!(!retries.recovered(&HostStatus {
            ssh: "replacement".into(),
            ..online.clone()
        }));
        assert!(!retries.recovered(&HostStatus {
            name: "new".into(),
            ..online.clone()
        }));
        retries.record(&[], now);
        assert!(!retries.recovered(&online));
        retries.record(std::slice::from_ref(&offline), now);
        offline.transport = "disabled".into();
        retries.record(&[offline], now);
        assert!(!retries.recovered(&online));
    }

    #[test]
    fn retry_intervals_ignore_skipped_polls_and_reset_on_recovery() {
        let mut retries = Retries::default();
        let mut now = Instant::now();
        let mut worker = host("test");
        worker.reachable = false;
        worker.ssh = "worker".into();
        for seconds in [15, 30, 60, 60] {
            worker.transport = "ssh".into();
            retries.record(&[worker.clone()], now);
            worker.transport = "deferred".into();
            retries.record(&[worker.clone()], now + Duration::from_secs(3));
            now += Duration::from_secs(seconds);
            assert_eq!(retries.deferred(now - Duration::from_secs(1)).len(), 1);
            assert!(retries.deferred(now).is_empty());
        }
        retries.record(&[host("test")], now);
        assert!(retries.0.is_empty());
        worker.transport = "ssh".into();
        retries.record(&[worker], now);
        assert!(retries.deferred(now + Duration::from_secs(15)).is_empty());
    }

    #[test]
    fn fast_cards_appear_before_slow_and_removed_hosts_drop_only_at_commit() {
        let mut hosts = vec![];
        let mut order = PollOrder::default();
        order.apply(&mut hosts, 1, host("fast"), true);
        assert_eq!(hosts[0].name, "fast");
        order.apply(&mut hosts, 0, host("slow"), true);
        assert_eq!(hosts[0].name, "slow");
        order.finish(&mut hosts);
        let mut next = PollOrder::default();
        next.apply(&mut hosts, 0, host("fast"), true);
        assert_eq!(hosts.len(), 2);
        next.finish(&mut hosts);
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0].name, "fast");
    }

    #[test]
    fn lightweight_poll_preserves_rex_until_a_full_check() {
        let mut old = host("a");
        old.rex_blocks.push(RexBlock::default());
        let mut hosts = vec![old];
        PollOrder::default().apply(&mut hosts, 0, host("a"), true);
        assert_eq!(hosts[0].rex_blocks.len(), 1);
        PollOrder::default().apply(&mut hosts, 0, host("a"), false);
        assert!(hosts[0].rex_blocks.is_empty());
    }

    #[test]
    fn existing_history_is_silent_and_each_new_long_job_is_announced_once() {
        let mut monitor = FleetMonitor::default();
        let mut job = HistoryJob {
            host: "a".into(),
            id: "old".into(),
            duration_s: 25,
            ..Default::default()
        };
        assert!(!monitor.should_notify(&job));
        monitor.history_primed_hosts.insert("a".into());
        assert!(!monitor.should_notify(&job));
        job.id = "new".into();
        assert!(monitor.should_notify(&job));
        assert!(!monitor.should_notify(&job));
        job.id = "short".into();
        job.duration_s = 1;
        assert!(!monitor.should_notify(&job));
    }

    #[test]
    fn daemon_events_merge_across_batches_and_respect_pause() {
        let mut queued = QueuedPoll::None;
        for host in ["a", "a", "b"] {
            queued.include(Some(host.into()));
        }
        assert!(matches!(&queued, QueuedPoll::Event(hosts) if hosts == &["a", "b"]));
        queued.include(None);
        queued.include(Some("c".into()));
        assert!(matches!(queued.take(true), QueuedPoll::Full));
        assert!(matches!(queued, QueuedPoll::None));
        queued.include(None);
        assert!(matches!(queued.take(false), QueuedPoll::None));
        queued = QueuedPoll::Explicit;
        queued.include(None);
        assert!(matches!(queued.take(false), QueuedPoll::Explicit));
    }

    #[tokio::test]
    async fn daemon_events_only_coalesce_ready_with_a_pending_startup_poll() {
        let ready = DaemonEvent {
            kind: "ready".into(),
            host: None,
        };
        let (tx, mut rx) = mpsc::channel(1);
        let (gate, mut initial) = oneshot::channel();
        let mut startup = Some(gate);
        assert!(forward_event(&tx, &mut startup, &ready).await);
        initial.try_recv().unwrap();
        assert!(rx.try_recv().is_err());
        assert!(forward_event(&tx, &mut startup, &ready).await);
        assert_eq!(rx.try_recv().unwrap(), None);

        // A first subscription that arrived after direct fallback must also refresh.
        let (gate, initial) = oneshot::channel();
        drop(initial);
        let mut startup = Some(gate);
        assert!(forward_event(&tx, &mut startup, &ready).await);
        assert_eq!(rx.try_recv().unwrap(), None);
    }

    #[tokio::test]
    async fn daemon_events_keep_resync_when_queue_is_full() {
        let (tx, mut rx) = mpsc::channel(1);
        tx.try_send(Some("a".into())).unwrap();
        let mut startup = None;
        let gap = DaemonEvent {
            kind: "resync".into(),
            host: None,
        };
        let (sent, first) = tokio::join!(
            biased;
            forward_event(&tx, &mut startup, &gap),
            rx.recv()
        );
        assert!(sent);
        assert_eq!(first, Some(Some("a".into())));
        assert_eq!(rx.try_recv().unwrap(), None);
    }

    #[test]
    fn an_old_failure_of_the_daemon_does_not_extend_the_pause() {
        let mut retries = Retries::default();
        let mut now = Instant::now();
        let mut worker = host("test");
        worker.reachable = false;
        worker.transport = "daemon".into();
        // Every poll asks the daemon for a new attempt, but gets the last one.
        for (age, pause) in [
            (1, 15),
            (16, 15),
            (31, 15),
            (3, 30),
            (33, 30),
            (2, 60),
            (1, 60),
        ] {
            worker.last_try_s = Some(age);
            retries.record(&[worker.clone()], now);
            now += Duration::from_secs(pause);
            assert_eq!(retries.deferred(now - Duration::from_secs(1)).len(), 1);
            assert!(retries.deferred(now).is_empty(), "{age} {pause}");
        }
        // A refresh by hand in the middle of the pause shows the same failure again.
        retries.record(&[worker.clone()], now);
        worker.last_try_s = Some(4);
        retries.record(&[worker], now + Duration::from_secs(3));
        assert!(retries.deferred(now + Duration::from_secs(60)).is_empty());
    }

    #[test]
    fn daemon_events_ignore_metrics_and_preserve_unrelated_offline_backoff() {
        for kind in ["metrics", "heartbeat"] {
            assert!(
                event_refresh_target(&DaemonEvent {
                    kind: kind.into(),
                    host: None,
                })
                .is_none()
            );
        }
        assert_eq!(
            event_refresh_target(&DaemonEvent {
                kind: "connected".into(),
                host: Some("mac1".into()),
            }),
            Some(Some("mac1".into()))
        );
        let mut retries = Retries::default();
        let now = Instant::now();
        let mut a = host("a");
        a.reachable = false;
        a.ssh = "a".into();
        a.transport = "ssh".into();
        let mut b = host("b");
        b.reachable = false;
        b.ssh = "b".into();
        b.transport = "ssh".into();
        retries.record(&[a, b], now);
        let deferred = retries.deferred_except(now + Duration::from_secs(1), &["a".into()]);
        assert_eq!(deferred, vec![("b".into(), "b".into())]);
    }
}
