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
use tokio::task::AbortHandle;

const NOTIFY_MIN_DURATION_S: u64 = 20;
const ACTIVE_SECONDS: u64 = 3;
const IDLE_SECONDS: u64 = 15;
const REX_SECONDS: u64 = 9;
const MUTAGEN_SECONDS: u64 = 60;

struct FailedProbe {
    ssh: String,
    delay: Duration,
    retry_at: Instant,
}

#[derive(Default)]
struct Retries(HashMap<String, FailedProbe>);

impl Retries {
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
            let delay = last.map_or(Duration::from_secs(15), |p| {
                (p.delay * 2).min(Duration::from_secs(60))
            });
            self.0.insert(
                host.name.clone(),
                FailedProbe {
                    ssh: host.ssh.clone(),
                    delay,
                    retry_at: started + delay,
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
    Explicit,
}

fn event_refresh_target(event: &DaemonEvent) -> Option<Option<String>> {
    if matches!(event.kind.as_str(), "metrics" | "heartbeat" | "ready") {
        return None;
    }
    Some(event.host.clone())
}

#[derive(Default)]
pub(super) struct FleetMonitor {
    started: bool,
    subscription: Option<AbortHandle>,
    generation: u64,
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
    ) -> bool {
        self.0.insert(host.name.clone(), index);
        if let Some(old) = hosts.iter_mut().find(|h| h.name == host.name) {
            if host.transport == "deferred" && !old.reachable && host.ssh == old.ssh {
                host.error = old.error.take();
            }
            if no_rex && host.reachable && host.ssh == old.ssh && host.rex == old.rex {
                host.rex_blocks = std::mem::take(&mut old.rex_blocks);
            }
            *old = host;
            false
        } else {
            // On the first poll, insert new cards in configuration order.
            let position = hosts
                .iter()
                .position(|other| self.0.get(&other.name).is_some_and(|&n| n > index))
                .unwrap_or(hosts.len());
            hosts.insert(position, host);
            true
        }
    }

    fn finish(self, hosts: &mut Vec<HostStatus>) {
        hosts.retain(|host| self.0.contains_key(&host.name));
        hosts.sort_by_key(|host| self.0[&host.name]);
    }
}

impl FleetController {
    /// Event bursts are hints to refresh once. Status rows still come from the normal
    /// ordered poll, including direct fallback for workers without a fresh snapshot.
    fn subscribe_to_jobs(&mut self, cx: &mut Context<Self>) {
        let Some(endpoint) = self.client.daemon().cloned() else {
            return;
        };
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Option<String>>(8);
        let task = self.runtime.spawn(async move {
            loop {
                if let Ok(mut events) = endpoint.subscribe().await {
                    while let Ok(event) = events.next().await {
                        if let Some(target) = event_refresh_target(&event) {
                            let _ = tx.try_send(target);
                        }
                    }
                    let _ = tx.try_send(None);
                }
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
        });
        self.monitor.subscription = Some(task.abort_handle());
        cx.spawn(async move |this, cx| {
            while let Some(first) = rx.recv().await {
                let mut wake_hosts = Vec::new();
                if let Some(host) = first {
                    wake_hosts.push(host);
                }
                while let Ok(next) = rx.try_recv() {
                    if let Some(host) = next
                        && !wake_hosts.contains(&host)
                    {
                        wake_hosts.push(host);
                    }
                }
                if this
                    .update(cx, |ctrl, cx| {
                        if ctrl.auto_refresh {
                            ctrl.refresh_from_event(&wake_hosts, cx);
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
        if self.monitor.started {
            return;
        }
        self.monitor.started = true;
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
            let include_rex = self.dock_tab == DockTab::RexTabs
                && self.dock_shown()
                && due(self.monitor.last_rex, REX_SECONDS);
            let deferred = self.monitor.retries.deferred(Instant::now());
            self.refresh_status_opts(!include_rex, deferred, false, cx);
        }
    }

    fn refresh_from_event(&mut self, wake_hosts: &[String], cx: &mut Context<Self>) {
        if self.is_polling {
            match &mut self.monitor.queued {
                QueuedPoll::Explicit => {}
                QueuedPoll::Event(hosts) => {
                    for host in wake_hosts {
                        if !hosts.contains(host) {
                            hosts.push(host.clone());
                        }
                    }
                }
                QueuedPoll::None => {
                    self.monitor.queued = QueuedPoll::Event(wake_hosts.to_vec());
                }
            }
        } else {
            let rex_visible = self.dock_shown() && self.dock_tab == DockTab::RexTabs;
            let deferred = self
                .monitor
                .retries
                .deferred_except(Instant::now(), wake_hosts);
            self.refresh_status_opts(!rex_visible, deferred, false, cx);
        }
    }

    pub fn refresh_status(&mut self, cx: &mut Context<Self>) {
        if self.is_polling {
            // Coalesce explicit requests. Timer ticks never add extra work.
            self.monitor.queued = QueuedPoll::Explicit;
        } else {
            let rex_visible = self.dock_shown() && self.dock_tab == DockTab::RexTabs;
            self.refresh_status_opts(!rex_visible, Vec::new(), true, cx);
        }
    }

    /// The current process may have loaded a previous hosts.json. Ignore its queued rows.
    pub(super) fn hosts_changed(&mut self, cx: &mut Context<Self>) {
        self.monitor.cancel();
        self.monitor.retries = Retries::default();
        self.monitor.last_success = None;
        self.is_polling = false;
        self.cleanup.selected.clear();
        self.cleanup.confirm_delete = false;
        self.sync_cleanup_findings();
        self.refresh_status(cx);
    }

    fn refresh_status_opts(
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
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);
        let client = self.client.clone();
        let task = self
            .runtime
            .spawn(async move { client.stream_status(no_rex, &deferred, tx).await });
        self.monitor.task = Some(task.abort_handle());
        if explicit || cold_load || self.active_modal != ActiveModal::None {
            cx.notify();
        }

        cx.spawn(async move |this, cx| {
            let mut order = PollOrder::default();
            while let Some((index, host)) = rx.recv().await {
                let keep = this
                    .update(cx, |ctrl, cx| {
                        if ctrl.monitor.generation != generation {
                            return false;
                        }
                        let inserted = order.apply(&mut ctrl.hosts, index, host, no_rex);
                        if cold_load || inserted {
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    task.abort();
                    return;
                }
            }
            let result = task.await.unwrap_or_else(|e| Err(e.into()));
            let _ = this.update(cx, |ctrl, cx| {
                if ctrl.monitor.generation != generation {
                    return;
                }
                ctrl.monitor.task = None;
                ctrl.is_polling = false;
                match result {
                    Ok(elapsed_ms) => {
                        order.finish(&mut ctrl.hosts);
                        ctrl.monitor.retries.record(&ctrl.hosts, started);
                        ctrl.commit_status(elapsed_ms, cx);
                    }
                    Err(err) => {
                        ctrl.last_error = Some(err.to_string());
                        ctrl.cleanup.confirm_delete = false;
                        ctrl.cleanup.selected.clear();
                    }
                }
                match std::mem::take(&mut ctrl.monitor.queued) {
                    QueuedPoll::Explicit => ctrl.refresh_status(cx),
                    QueuedPoll::Event(hosts) => ctrl.refresh_from_event(&hosts, cx),
                    QueuedPoll::None => {}
                }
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
        self.sync_cleanup_findings();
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
            let text = L10n::job_finished(
                self.language,
                name,
                &job.host,
                job.duration_s,
                job.exit_code,
            );
            // Keep the in-app result and deduplication independent of macOS banners.
            self.notifications.post(job, &text, self.client.is_demo());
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
    fn daemon_events_ignore_ready_and_preserve_unrelated_offline_backoff() {
        for kind in ["ready", "metrics", "heartbeat"] {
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

    #[test]
    fn poll_order_distinguishes_initial_insertions_from_in_place_updates() {
        let mut hosts = vec![];
        let mut order = PollOrder::default();
        assert!(order.apply(&mut hosts, 0, host("a"), true));
        let mut next = PollOrder::default();
        assert!(!next.apply(&mut hosts, 0, host("a"), true));
        assert!(next.apply(&mut hosts, 1, host("b"), true));
    }
}
