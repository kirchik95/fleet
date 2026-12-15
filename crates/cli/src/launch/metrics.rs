use super::*;
use fleet_core::monitor::daemon::statistics::{Launch, Outcome, Pressure};

/// One observation per actual run. Keep refusals and selection retries on that run.
#[derive(Default)]
pub(super) struct Observation {
    pub timing: Launch,
    pub host: Option<HostConfig>,
    pub accepted: bool,
}

impl Observation {
    pub fn resource_blocked(&self) -> bool {
        matches!(self.timing.pressure, Some(Pressure::Resource))
    }

    pub fn admission_busy(&self) -> bool {
        matches!(
            self.timing.pressure,
            Some(Pressure::Resource | Pressure::Exclusive | Pressure::Slots)
        )
    }

    pub async fn pause(&mut self) {
        let start = Instant::now();
        sleep(Duration::from_secs(1)).await;
        self.timing.wait += start.elapsed();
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
        if self.accepted || c.a.get_flag("dry-run") {
            return;
        }
        let outcome = match c.stage {
            "select" if c.code == 75 => Outcome::Rejected,
            "select" => Outcome::NoWorker,
            "sync" => Outcome::SyncFailed,
            "launch" if self.timing.submit.is_some() && c.code != 75 => Outcome::Unconfirmed,
            "launch" => {
                if c.code != 75 {
                    self.blocked(&error.to_string());
                }
                Outcome::Rejected
            }
            _ => Outcome::Invalid,
        };
        self.record(c, None, outcome);
    }

    pub fn started(&mut self, c: &Client<'_>, id: &str) {
        self.accepted = true;
        self.record(c, Some(id), Outcome::Accepted);
    }

    fn record(&self, c: &Client<'_>, id: Option<&str>, outcome: Outcome) {
        if let Some(ep) = c.endpoint()
            && let Err(err) =
                ep.record_launch(self.host.as_ref(), id, c.caller(), outcome, &self.timing)
        {
            eprintln!("Fleet statistics: {err}");
        }
    }
}
