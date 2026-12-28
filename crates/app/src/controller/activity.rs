//! Short-lived map signals. Only an observed job and its matching history
//! record can produce a return signal. The first snapshot is a baseline.
use super::FleetController;
use fleet_core::{
    HostStatus,
    cli::{JobIssue, LaunchStep},
};
use gpui_kit::Context;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    time::{Duration, Instant},
};
use tokio::sync::watch;

pub(crate) const SIGNAL_TIME: Duration = Duration::from_millis(2400);
// Cover several idle polls, even if a stale poll finishes after admission.
const ADMISSION_TTL: Duration = Duration::from_secs(60);
const MAX_ADMISSIONS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Flow {
    Selecting,
    Submitting,
    Syncing,
    Starting,
    Started(Instant),
    Running,
    Downloading,
    Result(Instant, Option<JobIssue>),
}

impl Flow {
    pub(crate) fn elapsed(self, now: Instant) -> Option<Duration> {
        match self {
            Self::Started(at) | Self::Result(at, _) => Some(now.saturating_duration_since(at)),
            _ => None,
        }
    }

    fn current(self, now: Instant) -> bool {
        self.elapsed(now).is_none_or(|age| age < SIGNAL_TIME)
    }
}

struct Worker {
    ssh: String,
    running: HashSet<String>,
    awaiting: VecDeque<(String, Instant)>,
    signal: Option<Flow>,
}

impl Worker {
    fn new(host: &HostStatus) -> Self {
        Self {
            ssh: host.ssh.clone(),
            running: Self::running_ids(host),
            awaiting: VecDeque::new(),
            signal: None,
        }
    }

    fn running_ids(host: &HostStatus) -> HashSet<String> {
        host.jobs
            .iter()
            .filter(|j| !j.id.is_empty())
            .map(|j| j.id.clone())
            .collect()
    }

    fn knows(&self, id: &str) -> bool {
        self.running.contains(id) || self.awaiting.iter().any(|(job, _)| job == id)
    }

    fn expire_admissions(&mut self, now: Instant) {
        self.awaiting
            .retain(|(_, at)| now.saturating_duration_since(*at) < ADMISSION_TTL);
    }

    fn observe(&mut self, host: &HostStatus, now: Instant) {
        self.expire_admissions(now);
        let running = Self::running_ids(host);
        let history = host
            .history
            .iter()
            .filter(|j| j.host.is_empty() || j.host == host.name);
        let result = history
            .clone()
            .filter(|j| self.knows(&j.id) && !running.contains(&j.id))
            .max_by_key(|j| j.finished_at);
        self.signal = if let Some(job) = result {
            Some(Flow::Result(now, job.issue()))
        } else if running.iter().any(|id| !self.knows(id)) {
            Some(Flow::Started(now))
        } else {
            self.signal.filter(|flow| {
                flow.current(now)
                    && (!matches!(flow, Flow::Started(_))
                        || !running.is_empty()
                        || !self.awaiting.is_empty())
            })
        };
        // A poll that missed the launch cannot discard its acknowledgement.
        // Once the worker reports the ID, ordinary snapshot tracking takes over.
        self.awaiting
            .retain(|(id, _)| !running.contains(id) && !history.clone().any(|j| &j.id == id));
        self.running = running;
    }
}

#[derive(Default)]
pub(crate) struct MapActivity {
    pub(super) launch: Option<watch::Receiver<LaunchStep>>,
    pub(super) download: Option<String>,
    workers: HashMap<String, Worker>,
}

impl MapActivity {
    pub(crate) fn launching(&self) -> bool {
        self.launch.is_some()
    }

    /// A fast job may complete between submission and the next poll.
    pub(super) fn accepted(&mut self, host: &HostStatus, id: &str, now: Instant) {
        if host.reachable && !id.is_empty() && !host.history.iter().any(|j| j.id == id) {
            let worker = self
                .workers
                .entry(host.name.clone())
                .or_insert_with(|| Worker::new(host));
            if worker.ssh == host.ssh && !worker.knows(id) {
                if worker.awaiting.len() == MAX_ADMISSIONS {
                    worker.awaiting.pop_front();
                }
                worker.awaiting.push_back((id.to_owned(), now));
                worker.signal = Some(Flow::Started(now));
            }
        }
    }

    pub(super) fn observe(&mut self, hosts: &[HostStatus], now: Instant) {
        let mut previous = std::mem::take(&mut self.workers);
        for host in hosts.iter().filter(|h| h.reachable) {
            let worker = match previous.remove(&host.name) {
                Some(mut old) if old.ssh == host.ssh => {
                    old.observe(host, now);
                    old
                }
                _ => Worker::new(host),
            };
            self.workers.insert(host.name.clone(), worker);
        }
    }

    /// Reuse the controller's existing timer when there are no animation frames.
    pub(super) fn expire(&mut self, now: Instant) -> bool {
        let mut changed = false;
        for worker in self.workers.values_mut() {
            worker.expire_admissions(now);
            if worker.signal.is_some_and(|s| !s.current(now)) {
                worker.signal = None;
                changed = true;
            }
        }
        changed
    }

    pub(crate) fn local(&self) -> Option<Flow> {
        if self.download.is_some() {
            return Some(Flow::Downloading);
        }
        Some(match &*self.launch.as_ref()?.borrow() {
            LaunchStep::Selecting => Flow::Selecting,
            LaunchStep::Submitting => Flow::Submitting,
            LaunchStep::Syncing(_) => Flow::Syncing,
        })
    }

    pub(crate) fn worker(&self, host: &HostStatus, now: Instant) -> Option<Flow> {
        if !host.reachable {
            return None;
        }
        if self.download.as_ref() == Some(&host.name) {
            return Some(Flow::Downloading);
        }
        if self.launch.as_ref().is_some_and(
            |rx| matches!(&*rx.borrow(), LaunchStep::Syncing(target) if target == &host.name),
        ) {
            return Some(Flow::Syncing);
        }
        if host.starting_jobs > 0 {
            return Some(Flow::Starting);
        }
        self.workers
            .get(&host.name)
            .filter(|worker| worker.ssh == host.ssh)
            .and_then(|worker| worker.signal)
            .filter(|s| s.current(now))
            .or_else(|| (!host.jobs.is_empty()).then_some(Flow::Running))
    }
}

impl FleetController {
    /// A closed or superseded launch cannot publish another stage. The worker
    /// thread never waits for the UI, even if the window closes during a copy.
    pub(super) fn watch_launch(&mut self, cx: &mut Context<Self>) -> watch::Sender<LaunchStep> {
        let (tx, mut rx) = watch::channel(LaunchStep::Submitting);
        self.map.launch = Some(rx.clone());
        cx.spawn(async move |this, cx| {
            while rx.changed().await.is_ok() {
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        tx
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fleet_core::{FleetJob, HistoryJob};

    fn host() -> HostStatus {
        HostStatus {
            name: "one".into(),
            reachable: true,
            ..Default::default()
        }
    }

    #[test]
    fn selecting_and_submitting_cannot_assign_a_job_to_the_preview_worker() {
        let now = Instant::now();
        let mut h = host();
        let (tx, rx) = watch::channel(LaunchStep::Selecting);
        let mut map = MapActivity {
            launch: Some(rx),
            ..Default::default()
        };
        assert_eq!(map.local(), Some(Flow::Selecting));
        assert_eq!(map.worker(&h, now), None);
        tx.send_replace(LaunchStep::Syncing("other".into()));
        assert_eq!(map.worker(&h, now), None);
        tx.send_replace(LaunchStep::Syncing("one".into()));
        assert_eq!(map.worker(&h, now), Some(Flow::Syncing));
        tx.send_replace(LaunchStep::Submitting);
        assert_eq!(map.worker(&h, now), None);
        map.launch = None;
        map.download = Some("one".into());
        assert_eq!(map.worker(&h, now), Some(Flow::Downloading));
        h.reachable = false;
        assert_eq!(map.worker(&h, now), None);
    }

    #[test]
    fn startup_execution_and_result_use_distinct_signals_and_expire_once() {
        let mut map = MapActivity::default();
        let mut h = host();
        let now = Instant::now();
        h.starting_jobs = 1;
        map.observe(std::slice::from_ref(&h), now);
        assert_eq!(map.worker(&h, now), Some(Flow::Starting));
        h.starting_jobs = 0;
        h.jobs.push(FleetJob {
            id: "task".into(),
            ..Default::default()
        });
        map.observe(std::slice::from_ref(&h), now);
        assert_eq!(map.worker(&h, now), Some(Flow::Started(now)));
        let end = now + SIGNAL_TIME;
        assert_eq!(map.worker(&h, end), Some(Flow::Running));
        h.jobs.clear();
        h.history.push(HistoryJob {
            id: "task".into(),
            ..Default::default()
        });
        map.observe(std::slice::from_ref(&h), end);
        map.observe(std::slice::from_ref(&h), end + Duration::from_secs(1));
        assert_eq!(map.worker(&h, end), Some(Flow::Result(end, None)));
        assert!(map.expire(end + SIGNAL_TIME));
        assert_eq!(map.worker(&h, end + SIGNAL_TIME), None);
        assert!(!map.expire(end + SIGNAL_TIME));
    }

    #[test]
    fn an_acknowledged_short_job_can_finish_before_the_first_poll() {
        let mut map = MapActivity::default();
        let mut h = host();
        let now = Instant::now();
        map.accepted(&h, "task", now);
        // The outstanding poll read the worker just before admission.
        map.observe(std::slice::from_ref(&h), now);
        assert_eq!(map.worker(&h, now), Some(Flow::Started(now)));
        map.expire(now + SIGNAL_TIME);
        let next = now + Duration::from_secs(15);
        assert_eq!(map.worker(&h, next), None);
        h.history.push(HistoryJob {
            id: "task".into(),
            stopped: Some(true),
            ..Default::default()
        });
        map.observe(std::slice::from_ref(&h), next);
        assert_eq!(
            map.worker(&h, next),
            Some(Flow::Result(next, Some(JobIssue::Stopped)))
        );
        assert!(map.workers["one"].awaiting.is_empty());
    }

    #[test]
    fn admissions_are_bounded_and_a_running_job_consumes_its_acknowledgement() {
        let now = Instant::now();
        let mut map = MapActivity::default();
        let mut h = host();
        for id in 0..=MAX_ADMISSIONS {
            map.accepted(&h, &id.to_string(), now);
        }
        assert_eq!(map.workers["one"].awaiting.len(), MAX_ADMISSIONS);
        assert!(!map.workers["one"].knows("0"));
        h.jobs.push(FleetJob {
            id: "1".into(),
            ..Default::default()
        });
        map.observe(std::slice::from_ref(&h), now + SIGNAL_TIME);
        assert_eq!(map.worker(&h, now + SIGNAL_TIME), Some(Flow::Running));
        assert_eq!(map.workers["one"].awaiting.len(), MAX_ADMISSIONS - 1);
        map.expire(now + ADMISSION_TTL);
        assert!(map.workers["one"].awaiting.is_empty());
        h.history.push(HistoryJob {
            id: "2".into(),
            ..Default::default()
        });
        map.observe(std::slice::from_ref(&h), now + ADMISSION_TTL);
        assert_eq!(map.worker(&h, now + ADMISSION_TTL), Some(Flow::Running));
    }

    #[test]
    fn old_history_missing_rows_and_replaced_workers_are_not_completions() {
        let now = Instant::now();
        let mut map = MapActivity::default();
        let mut h = host();
        h.history.push(HistoryJob {
            id: "old".into(),
            ..Default::default()
        });
        map.observe(std::slice::from_ref(&h), now);
        assert_eq!(map.worker(&h, now), None);
        map.accepted(&h, "task", now);
        map.observe(std::slice::from_ref(&h), now);
        assert_eq!(map.worker(&h, now + SIGNAL_TIME), None);
        h.history.push(HistoryJob {
            host: "other".into(),
            id: "task".into(),
            ..Default::default()
        });
        map.observe(std::slice::from_ref(&h), now + SIGNAL_TIME);
        assert_eq!(map.worker(&h, now + SIGNAL_TIME), None);
        h.history.clear();
        h.ssh = "replacement".into();
        h.history.push(HistoryJob {
            id: "task".into(),
            ..Default::default()
        });
        map.observe(std::slice::from_ref(&h), now);
        assert_eq!(map.worker(&h, now), None);
    }
}
