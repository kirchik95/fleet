use super::{ActiveModal, FleetController, HostsTab};
use fleet_core::monitor::daemon::{protocol::validate_id, statistics::JobTiming};
use gpui_kit::Context;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum StatsTab {
    #[default]
    Load,
    Analytics,
    Compare,
}

#[derive(Default)]
pub(crate) struct Comparison {
    revision: u64,
    pub state: State,
}

#[derive(Debug, Default)]
pub(crate) enum State {
    #[default]
    Empty,
    Reading,
    InvalidJob,
    InvalidTime,
    UnknownWorker,
    NoData,
    Unsuccessful,
    ReadError,
    Ready {
        job: Box<JobTiming>,
        local_seconds: u64,
    },
}

impl Comparison {
    /// Editing any input, changing the period or refreshing invalidates pending reads too.
    pub fn clear(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.state = State::Empty;
    }

    fn finish(&mut self, revision: u64, state: State) {
        if self.revision == revision {
            self.state = state;
        }
    }
}

fn seconds(text: &str) -> Option<u64> {
    let value = text.parse::<u64>().ok()?;
    // Keep the local measurement representable in the CLI's signed milliseconds.
    (value > 0 && value <= i64::MAX as u64 / 1000).then_some(value)
}

impl FleetController {
    fn comparing(&self) -> bool {
        self.active_modal == ActiveModal::ManageHosts
            && self.editor.tab == HostsTab::Statistics
            && self.stats.tab == StatsTab::Compare
    }

    pub(crate) fn compare_job(
        &mut self,
        host: String,
        id: String,
        local: String,
        cx: &mut Context<Self>,
    ) {
        if !self.comparing() {
            return;
        }
        let comparison = &mut self.stats.comparison;
        comparison.clear();
        cx.notify();
        if host.is_empty() || validate_id(&id).is_err() {
            comparison.state = State::InvalidJob;
            return;
        }
        let Some(local_seconds) = seconds(&local) else {
            comparison.state = State::InvalidTime;
            return;
        };
        let Some(endpoint) = self.client.daemon().cloned() else {
            comparison.state = State::NoData;
            return;
        };
        comparison.state = State::Reading;
        let revision = comparison.revision;
        let days = self.stats.days;
        let catalog = self.client.catalog().to_owned();
        let task = self
            .runtime
            .spawn_blocking(move || -> anyhow::Result<State> {
                let hosts = fleet_core::load_host_configs_from(&catalog)?;
                let mut matching = hosts.iter().filter(|h| h.matches(&host));
                let (Some(worker), None) = (matching.next(), matching.next()) else {
                    return Ok(State::UnknownWorker);
                };
                Ok(match endpoint.job_timing(worker, &id, days)? {
                    None => State::NoData,
                    Some(job) if job.duration_s.is_none() || !job.successful() => {
                        State::Unsuccessful
                    }
                    Some(job) => State::Ready {
                        job: Box::new(job),
                        local_seconds,
                    },
                })
            });
        Self::on_done(async move { task.await? }, cx, move |c, result, cx| {
            if c.comparing() {
                c.stats
                    .comparison
                    .finish(revision, result.unwrap_or(State::ReadError));
                cx.notify();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_duration_must_be_a_positive_whole_number_of_seconds() {
        for bad in ["", "0", "-1", "1.5", "1,5", "2s", "18446744073709551615"] {
            assert_eq!(seconds(bad), None);
        }
        assert_eq!(seconds("120"), Some(120));
    }

    #[test]
    fn late_stats_cannot_replace_a_new_result_or_repopulate_a_cleared_form() {
        let mut comparison = Comparison::default();
        let first = comparison.revision;
        comparison.clear();
        comparison.finish(first, State::ReadError);
        assert!(matches!(comparison.state, State::Empty));
        comparison.finish(comparison.revision, State::NoData);
        comparison.finish(first, State::ReadError);
        assert!(matches!(comparison.state, State::NoData));
    }
}
