use super::*;
use fleet_core::{
    monitor::daemon::{
        Event, Events,
        statistics::{Launch, Outcome, Pressure, statistics_busy},
    },
    ssh_failure::NotConnected,
};

const BACKOFF_MS: [u64; 3] = [1_000, 2_000, 4_000];
const MAX_JITTER_MS: u64 = 250;

/// Bounded wait helper shared by auto-selection and pinned retries.
/// Subscribes to the local daemon lazily so uncontended launches open no extra sockets.
#[derive(Default)]
pub(super) struct Waiter {
    step: usize,
    events: Option<Events>,
    subscribed: bool,
    shown: Option<Pressure>,
}

impl Waiter {
    fn next_delay(&mut self, remaining: Duration) -> Duration {
        let base_ms = BACKOFF_MS[self.step.min(BACKOFF_MS.len() - 1)];
        self.step = (self.step + 1).min(BACKOFF_MS.len() - 1);
        // Clock jitter in [0, MAX_JITTER_MS] to prevent synchronized retries.
        let jitter_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::from(d.subsec_nanos()) % (MAX_JITTER_MS + 1));
        Duration::from_millis(base_ms + jitter_ms).min(remaining)
    }

    /// A long silent wait looks like a hang. Name the reason once, then again only when the
    /// kind of refusal changes: numbers such as free RAM differ on every attempt.
    fn notice(&mut self, kind: Pressure, why: &str, remaining: Duration) -> Option<String> {
        if self.shown.replace(kind) == Some(kind) {
            return None;
        }
        let seconds = remaining.as_secs_f64().ceil();
        Some(format!("fleet: waiting up to {seconds} s: {why}"))
    }

    fn relevant_event(event: &Event, target_host: Option<&str>) -> bool {
        match event.kind.as_str() {
            "catalog" | "resync" => true,
            "jobs" | "connected" => match (target_host, event.host.as_deref()) {
                (Some(wanted), Some(actual)) => wanted == actual,
                _ => true,
            },
            _ => false,
        }
    }

    pub async fn pause(
        &mut self,
        c: &Client<'_>,
        remaining: Duration,
        target_host: Option<&str>,
    ) -> Duration {
        if remaining.is_zero() {
            return Duration::ZERO;
        }
        let start = Instant::now();
        if !self.subscribed {
            self.subscribed = true;
            if let Some(ep) = c.endpoint() {
                self.events = ep.subscribe().await.ok();
            }
        }
        let delay = self.next_delay(remaining);
        let deadline = tokio::time::Instant::now() + delay;
        if let Some(events) = self.events.as_mut() {
            loop {
                let left = deadline.saturating_duration_since(tokio::time::Instant::now());
                if left.is_zero() {
                    break;
                }
                match tokio::time::timeout(left, events.next()).await {
                    Ok(Ok(event)) => {
                        if Self::relevant_event(&event, target_host) {
                            // Reset backoff when a worker actually changes state.
                            self.step = 0;
                            break;
                        }
                    }
                    Ok(Err(_)) => {
                        // Daemon disconnected; fall back to bounded sleep for the remainder.
                        self.events = None;
                        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
                        if !left.is_zero() {
                            sleep(left).await;
                        }
                        break;
                    }
                    Err(_) => break,
                }
            }
        } else {
            sleep(delay).await;
        }
        start.elapsed()
    }
}

/// Both submission paths enforce an empty worker by sending a limit of one.
/// Keep the original refusal for statistics and explain the limit to the caller.
pub(super) fn explain_refusal(stderr: &str, forecast_choice: bool) -> std::borrow::Cow<'_, str> {
    if !forecast_choice {
        return std::borrow::Cow::Borrowed(stderr);
    }
    static BUSY: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?mR)^FLEET_BUSY: slots full \(([1-9][0-9]*)/1\)$").unwrap());
    BUSY.replace_all(
        stderr,
        "FLEET_BUSY: the recommended worker must have no active or starting jobs (currently $1)",
    )
}

/// The worker explains a refusal on its last line. SSH may print warnings before it.
pub(super) fn refusal(stderr: &str) -> &str {
    let line = stderr.trim_end().lines().last().unwrap_or("");
    line.strip_prefix("FLEET_BUSY: ")
        .or_else(|| line.strip_prefix("FLEET_LOCKED: "))
        .unwrap_or(line)
}

/// One observation per actual run. Keep refusals and selection retries on that run.
#[derive(Default)]
pub(super) struct Observation {
    pub timing: Launch,
    pub host: Option<HostConfig>,
    pub accepted: bool,
    asked: bool,
}

impl Observation {
    /// Time one existing SSH exchange, including the worker's admission reply.
    pub async fn send_request(
        &mut self,
        mode: SubmitMode,
        command: tokio::process::Command,
        payload: &[u8],
    ) -> Result<std::process::Output> {
        let started = Instant::now();
        let result = capture(command, Some(payload), 20).await;
        self.timing
            .submission
            .record(mode, payload.len(), started.elapsed());
        result
    }

    /// A slot or a reservation was the obstacle. Load, disk and connection problems are not.
    pub fn admission_busy(&self) -> bool {
        matches!(
            self.timing.pressure,
            Some(Pressure::Resource | Pressure::Exclusive | Pressure::Slots)
        )
    }

    fn notify_wait(&self, waiter: &mut Waiter, c: &Client<'_>, why: &str, remaining: Duration) {
        // Callers often merge both streams, so a line on stderr would spoil the JSON answer.
        if !c.json
            && !c.a.get_flag("quiet")
            && let Some(kind) = self.timing.pressure
            && let Some(line) = waiter.notice(kind, why, remaining)
        {
            eprintln!("{line}");
        }
    }

    pub async fn pause_queued(
        &mut self,
        waiter: &mut Waiter,
        c: &Client<'_>,
        ticket: &crate::queue::Ticket,
        why: &str,
        local_only: bool,
    ) {
        let remaining = ticket.remaining();
        self.notify_wait(waiter, c, why, remaining);
        let start = Instant::now();
        let pinned = (value(c.a, "host") != "auto")
            .then(|| self.host.as_ref().map(|h| h.name.as_str()))
            .flatten();
        tokio::select! {
            () = ticket.interrupted() => {},
            // Local priority changes send no daemon event. No SSH probe occurs
            // while every suitable worker is already claimed by another ticket.
            () = sleep(Duration::from_secs(1)), if local_only => {},
            _ = waiter.pause(c, remaining, pinned), if !local_only => {},
        }
        self.timing.wait += start.elapsed();
    }

    pub async fn pause_with(
        &mut self,
        waiter: &mut Waiter,
        c: &mut Client<'_>,
        req: &Requirements,
        remaining: Duration,
        target_host: Option<&str>,
        why: &str,
    ) {
        self.notify_wait(waiter, c, why, remaining);
        if target_host.is_some() {
            self.suggest(c, req).await;
        }
        self.timing.wait += waiter.pause(c, remaining, target_host).await;
    }

    /// The named worker is busy. Say once per launch if another one could start the job now.
    pub async fn suggest(&mut self, c: &mut Client<'_>, req: &Requirements) {
        let silent = !c.json && c.a.get_flag("quiet");
        if silent || !self.admission_busy() || std::mem::replace(&mut self.asked, true) {
            return;
        }
        if let Some(busy) = &self.host
            && let Some(hint) = hint::free_worker(c, req, busy).await
        {
            if !c.json {
                eprintln!("fleet: {hint}");
            }
            c.extra["hint"] = hint.into();
        }
    }

    pub fn blocked(&mut self, message: &str) {
        // Only a category leaves this function. Never persist free-form worker errors.
        self.timing.pressure = Some(
            if message.contains("FLEET_LOCKED: resource ")
                || message.contains("resource lock active (")
            {
                Pressure::Resource
            } else if message.contains("exclusive lock")
                || message.contains("exclusive job")
                || message.contains("active job(s), cannot")
            {
                Pressure::Exclusive
            } else if message.contains("slots full") {
                Pressure::Slots
            } else if message.contains("avail RAM") || message.contains("policy: ram") {
                Pressure::Memory
            } else if message.contains("policy: cpu") {
                Pressure::Cpu
            } else if message.contains("low disk") || message.contains("policy: disk") {
                Pressure::Disk
            } else if message.contains("missing ") {
                Pressure::Capability
            } else if message.contains("policy:") {
                Pressure::Policy
            } else if message.contains("offline") || message.contains("unavailable") {
                Pressure::Offline
            } else {
                Pressure::Other
            },
        );
    }

    pub fn failed(&mut self, c: &Client<'_>, error: &anyhow::Error) {
        if self.accepted || c.a.get_flag("dry-run") || (c.stage == "queue" && c.code == 130) {
            return;
        }
        let outcome = match c.stage {
            "select" | "queue" if c.code == 75 => Outcome::Rejected,
            "select" => Outcome::NoWorker,
            "sync" => Outcome::SyncFailed,
            "launch" if error.is::<NotConnected>() => Outcome::NoWorker,
            "launch" if self.timing.submit.is_some() && c.code != 75 => Outcome::Unconfirmed,
            "launch" => {
                if c.code != 75 {
                    self.blocked(&error.to_string());
                }
                Outcome::Rejected
            }
            _ => Outcome::Invalid,
        };
        if let Some(ep) = c.endpoint()
            && let Err(err) =
                ep.record_launch(self.host.as_ref(), None, c.caller(), outcome, &self.timing)
        {
            eprintln!("Fleet statistics: {err}");
        }
    }

    pub fn started(&mut self, c: &Client<'_>, id: &str) -> Option<i64> {
        self.accepted = true;
        let at = fleet_core::monitor::timestamp();
        if let Err(err) = self.record_accepted(c, id, at) {
            if !c.a.get_flag("bg") && statistics_busy(&err) {
                return Some(at);
            }
            eprintln!("Fleet statistics: {err}");
        }
        None
    }

    pub fn record_accepted(&self, c: &Client<'_>, id: &str, at: i64) -> Result<()> {
        if let Some(ep) = c.endpoint() {
            ep.record_launch_at(
                self.host.as_ref(),
                Some(id),
                c.caller(),
                Outcome::Accepted,
                &self.timing,
                at,
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiter_backoff_caps_at_four_seconds_and_clamps_to_remaining() {
        let mut waiter = Waiter::default();
        let d1 = waiter.next_delay(Duration::from_secs(60));
        let d2 = waiter.next_delay(Duration::from_secs(60));
        let d3 = waiter.next_delay(Duration::from_secs(60));
        let d4 = waiter.next_delay(Duration::from_secs(60));
        assert!((Duration::from_secs(1)..=Duration::from_millis(1250)).contains(&d1));
        assert!((Duration::from_secs(2)..=Duration::from_millis(2250)).contains(&d2));
        assert!((Duration::from_secs(4)..=Duration::from_millis(4250)).contains(&d3));
        assert!((Duration::from_secs(4)..=Duration::from_millis(4250)).contains(&d4));
        assert_eq!(
            waiter.next_delay(Duration::from_millis(300)),
            Duration::from_millis(300)
        );
    }

    #[test]
    fn waiter_repeats_the_reason_only_when_its_kind_changes() {
        let mut waiter = Waiter::default();
        let mut notice = |kind, why, ms| waiter.notice(kind, why, Duration::from_millis(ms));
        assert_eq!(
            notice(Pressure::Memory, "w1: avail RAM 1G < 4G", 59_990).as_deref(),
            Some("fleet: waiting up to 60 s: w1: avail RAM 1G < 4G")
        );
        assert_eq!(
            notice(Pressure::Memory, "w1: avail RAM 2G < 4G", 58_000),
            None
        );
        assert_eq!(
            notice(Pressure::Slots, "w1: slots full (2/2)", 50_000).as_deref(),
            Some("fleet: waiting up to 50 s: w1: slots full (2/2)")
        );
        assert!(notice(Pressure::Memory, "w1: avail RAM 2G < 4G", 40_000).is_some());
    }

    #[test]
    fn only_a_forecast_slot_refusal_uses_the_empty_worker_message() {
        let text = "SSH notice\r\nFLEET_BUSY: slots full (1/1)\r\n";
        assert_eq!(explain_refusal(text, false), text);
        let explained = explain_refusal(text, true);
        let reason = "the recommended worker must have no active or starting jobs (currently 1)";
        assert_eq!(explained, format!("SSH notice\r\nFLEET_BUSY: {reason}\r\n"));
        assert_eq!(refusal(&explained), reason);
        for unchanged in [
            "FLEET_BUSY: slots full (4/4)",
            "FLEET_BUSY: admission lock timeout",
            "FLEET_LOCKED: resource db held by job x",
            "SSH warning: FLEET_BUSY: slots full (2/1)",
        ] {
            assert_eq!(explain_refusal(unchanged, true), unchanged);
        }
    }

    #[test]
    fn refusal_keeps_the_last_line_without_its_prefix() {
        let text = "Warning: a new host key\nFLEET_BUSY: slots full (2/2)\n\n";
        assert_eq!(refusal(text), "slots full (2/2)");
        assert_eq!(
            refusal("FLEET_LOCKED: resource db held by job x"),
            "resource db held by job x"
        );
        assert_eq!(refusal(""), "");
    }

    #[test]
    fn waiter_filters_daemon_events_by_kind_and_pinned_host() {
        let ev = |kind: &str, host: Option<&str>| Event {
            kind: kind.into(),
            host: host.map(str::to_owned),
        };
        assert!(!Waiter::relevant_event(&ev("ready", None), None));
        assert!(!Waiter::relevant_event(&ev("heartbeat", None), None));
        assert!(!Waiter::relevant_event(&ev("metrics", Some("w1")), None));
        assert!(Waiter::relevant_event(&ev("jobs", Some("w1")), None));
        assert!(Waiter::relevant_event(&ev("jobs", Some("w1")), Some("w1")));
        assert!(!Waiter::relevant_event(&ev("jobs", Some("w2")), Some("w1")));
        assert!(Waiter::relevant_event(
            &ev("connected", Some("w1")),
            Some("w1")
        ));
        assert!(Waiter::relevant_event(&ev("catalog", None), Some("w1")));
        assert!(Waiter::relevant_event(&ev("resync", None), Some("w1")));
    }
}
