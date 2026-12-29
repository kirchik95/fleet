use super::{ActiveModal, FleetController, HostsTab};
use fleet_core::{
    HostConfig,
    monitor::daemon::{
        Endpoint,
        protocol::validate_id,
        statistics::{JobTiming, RecentLaunches},
    },
};
use gpui_kit::Context;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum StatsTab {
    #[default]
    Load,
    Analytics,
    Performance,
    Compare,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SubmissionFilter {
    Agent,
    Script,
    Unknown,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Mode {
    #[default]
    Local,
    Workers,
    Single,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Side {
    A,
    B,
}

pub(crate) struct JobKey {
    pub host: String,
    pub id: String,
}

impl JobKey {
    fn valid(&self) -> bool {
        !self.host.is_empty() && validate_id(&self.id).is_ok()
    }

    fn worker<'a>(&self, hosts: &'a [HostConfig]) -> Option<&'a HostConfig> {
        let mut matching = hosts.iter().filter(|h| h.matches(&self.host));
        let worker = matching.next()?;
        matching.next().is_none().then_some(worker)
    }
}

#[derive(Default)]
pub(crate) struct Comparison {
    pub mode: Mode,
    revision: u64,
    pub state: State,
}

#[derive(Debug, Default)]
pub(crate) enum State {
    #[default]
    Empty,
    Reading,
    InvalidJob(Side),
    InvalidTime,
    UnknownWorker(Side),
    SameWorker,
    NoData(Side),
    Unsuccessful(Side),
    ReadError,
    Single {
        job: Box<JobTiming>,
    },
    Ready {
        job: Box<JobTiming>,
        local_seconds: u64,
    },
    Pair {
        a: Box<JobTiming>,
        b: Box<JobTiming>,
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

fn read_job(
    endpoint: &Endpoint,
    worker: &HostConfig,
    id: &str,
    days: u32,
    side: Side,
    mode: Mode,
    recent: &RecentLaunches,
) -> Result<Box<JobTiming>, State> {
    let job = endpoint
        .job_timing_with_history(worker, id, days, recent)
        .map_err(|_| State::ReadError)?
        .ok_or(State::NoData(side))?;
    // A submission can be measured before completion or even if execution failed.
    if mode != Mode::Single && (job.duration_s.is_none() || !job.successful()) {
        return Err(State::Unsuccessful(side));
    }
    Ok(Box::new(job))
}

impl FleetController {
    fn comparing(&self) -> bool {
        self.active_modal == ActiveModal::ManageHosts
            && self.editor.tab == HostsTab::Statistics
            && self.stats.tab == StatsTab::Compare
    }

    pub(crate) fn compare_job(
        &mut self,
        a: JobKey,
        b: JobKey,
        local: String,
        cx: &mut Context<Self>,
    ) {
        if !self.comparing() {
            return;
        }
        let comparison = &mut self.stats.comparison;
        comparison.clear();
        cx.notify();
        if !a.valid() {
            comparison.state = State::InvalidJob(Side::A);
            return;
        }
        let mode = comparison.mode;
        let local_seconds = match mode {
            Mode::Local => {
                let Some(seconds) = seconds(&local) else {
                    comparison.state = State::InvalidTime;
                    return;
                };
                Some(seconds)
            }
            Mode::Workers if !b.valid() => {
                comparison.state = State::InvalidJob(Side::B);
                return;
            }
            Mode::Workers | Mode::Single => None,
        };
        let Some(endpoint) = self.client.daemon().cloned() else {
            comparison.state = State::NoData(Side::A);
            return;
        };
        comparison.state = State::Reading;
        let revision = comparison.revision;
        let days = self.stats.days;
        let catalog = self.client.catalog().to_owned();
        let history_a = RecentLaunches::capture(&self.hosts, &a.id);
        let history_b = if comparison.mode == Mode::Workers {
            RecentLaunches::capture(&self.hosts, &b.id)
        } else {
            RecentLaunches::default()
        };
        let task = self
            .runtime
            .spawn_blocking(move || -> anyhow::Result<State> {
                let hosts = fleet_core::load_host_configs_from(&catalog)?;
                let Some(first) = a.worker(&hosts) else {
                    return Ok(State::UnknownWorker(Side::A));
                };
                let job_a = || read_job(&endpoint, first, &a.id, days, Side::A, mode, &history_a);
                if mode != Mode::Workers {
                    return Ok(match job_a() {
                        Ok(job) => match local_seconds {
                            Some(local_seconds) => State::Ready { job, local_seconds },
                            None => State::Single { job },
                        },
                        Err(error) => error,
                    });
                }
                let Some(second) = b.worker(&hosts) else {
                    return Ok(State::UnknownWorker(Side::B));
                };
                if first.name == second.name || first.ssh == second.ssh {
                    return Ok(State::SameWorker);
                }
                let jobs = job_a().and_then(|a| {
                    read_job(&endpoint, second, &b.id, days, Side::B, mode, &history_b)
                        .map(|b| (a, b))
                });
                Ok(match jobs {
                    Ok((a, b)) => State::Pair { a, b },
                    Err(error) => error,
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
    fn only_a_unique_worker_matches_the_requested_name_or_alias() {
        let hosts = ["studio", "forge"].map(|name| HostConfig {
            name: name.into(),
            ssh: format!("build@{name}"),
            aliases: vec!["shared".into()],
            ..Default::default()
        });
        let lookup = |host: &str| {
            JobKey {
                host: host.into(),
                id: "shared-id".into(),
            }
            .worker(&hosts)
        };
        assert_eq!(lookup("studio"), lookup("BUILD@studio"));
        assert_eq!(lookup("forge"), Some(&hosts[1]));
        assert!(lookup("missing").is_none());
        assert!(lookup("shared").is_none());
    }

    #[test]
    fn late_stats_cannot_replace_a_new_result_or_repopulate_a_cleared_form() {
        let mut comparison = Comparison::default();
        let first = comparison.revision;
        comparison.clear();
        comparison.finish(first, State::ReadError);
        assert!(matches!(comparison.state, State::Empty));
        comparison.finish(comparison.revision, State::NoData(Side::B));
        comparison.finish(first, State::ReadError);
        assert!(matches!(comparison.state, State::NoData(Side::B)));
    }
}
