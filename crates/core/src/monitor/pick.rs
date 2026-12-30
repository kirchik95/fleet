use crate::{HostConfig, HostState, HostStatus, Language, ssh_failure::SshFailure};
use serde::{Deserialize, Serialize};

fn valid_name(name: &str) -> bool {
    let alnum = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    name.len() <= 64
        && name.bytes().next().is_some_and(alnum)
        && name.bytes().all(|c| alnum(c) || b"._-".contains(&c))
}

/// Names must remain unambiguous in the worker's space-delimited reservation file.
pub fn valid_locks(names: &[String]) -> bool {
    names.len() <= 16
        && names
            .iter()
            .enumerate()
            .all(|(i, name)| valid_name(name) && !names[..i].contains(name))
}

/// Group membership is a local catalog label. Workers need no new protocol fields.
pub fn worker_groups(capabilities: &[String]) -> impl Iterator<Item = &str> {
    capabilities
        .iter()
        .filter_map(|s| s.strip_prefix("group:"))
        .filter(|name| valid_name(name))
}

pub fn valid_groups(names: &[String]) -> bool {
    names.len() <= 2
        && names.iter().all(|name| valid_name(name))
        && (names.len() < 2 || names[0] != names[1])
}

pub(super) fn group_priority(groups: &[String], capabilities: &[String]) -> Option<usize> {
    if groups.is_empty() {
        return Some(0);
    }
    groups
        .iter()
        .position(|name| worker_groups(capabilities).any(|g| g == name))
}

/// Only the admission constraint, never command lines, SSH diagnostics or raw worker data.
/// Display preserves the diagnostic strings used by CLI consumers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PickRejection {
    Policy(String),
    Project,
    OutsideGroup,
    BlockedSsh,
    Unresolved,
    Offline,
    Missing(Vec<String>),
    Reserved,
    Exclusive(usize),
    Resource(String),
    Slots { used: usize, max: usize },
    Disk { free: f64, min: f64 },
    Ram { free: f64, min: f64 },
}

impl std::fmt::Display for PickRejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Policy(reason) => write!(f, "policy: {reason}"),
            Self::Project => f.write_str(crate::hosts_config::PROJECT_DENIED),
            Self::OutsideGroup => f.write_str("outside selected groups"),
            Self::BlockedSsh => f.write_str("ssh blocked locally"),
            Self::Unresolved => f.write_str("offline (name does not resolve)"),
            Self::Offline => f.write_str("offline"),
            Self::Missing(needed) => write!(f, "missing {}", needed.join(",")),
            Self::Reserved => f.write_str("exclusive lock active"),
            Self::Exclusive(active) => write!(f, "{active} active job(s), cannot take --exclusive"),
            Self::Resource(name) => write!(f, "resource lock active ({name})"),
            Self::Slots { used, max } => write!(f, "slots full ({used}/{max})"),
            Self::Disk { free, min } => write!(f, "low disk {free:?}G < {min:?}G"),
            Self::Ram { free, min } => write!(f, "avail RAM {free:?}G < {min:?}G"),
        }
    }
}

/// Why the launch picked a different worker than the last preview. The CLI computes
/// this from its actual selection snapshot, before staging the job changes the load.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PickChange {
    Rejected(PickRejection),
    RefusedAtLaunch,
    PreferredGroup,
    NotInSelection,
    /// The worker did not answer in the time that a launch gives it.
    NoAnswer,
    Ranked {
        chosen: f64,
        previous: f64,
    },
}

/// Used by both the GUI preview and the CLI. The caller still rechecks availability at launch.
#[derive(Default, Debug)]
pub struct Requirements {
    /// Local sync source. Never part of a worker command or of a job's display metadata.
    pub project_dir: Option<std::path::PathBuf>,
    pub needs: Vec<String>,
    /// Ordered allowlist for this task. Empty means unrestricted, second is an explicit fallback.
    pub groups: Vec<String>,
    pub min_ram_gb: f64,
    pub fast_single: bool,
    pub exclusive: bool,
    pub locks: Vec<String>,
}

impl Requirements {
    pub fn allows_project(&self, config: &HostConfig) -> bool {
        self.project_dir
            .as_deref()
            .is_none_or(|dir| config.allows_project(dir))
    }

    pub fn group_priority(&self, capabilities: &[String]) -> Option<usize> {
        group_priority(&self.groups, capabilities)
    }

    pub fn allows_group(&self, capabilities: &[String]) -> bool {
        self.group_priority(capabilities).is_some()
    }

    /// Advisory only. Admission checks starting jobs and rechecks the full set atomically.
    pub fn conflicting_lock<'a>(&'a self, host: &HostStatus) -> Option<&'a str> {
        self.locks
            .iter()
            .find(|name| host.jobs.iter().any(|job| job.locks.contains(name)))
            .map(String::as_str)
    }

    fn normalized_needs(&self) -> Vec<String> {
        let mut needs: Vec<_> = self
            .needs
            .iter()
            .map(|n| n.trim().to_ascii_lowercase())
            .filter(|n| !n.is_empty())
            .collect();
        needs.sort();
        needs.dedup();
        needs
    }

    /// Reject workers that cannot satisfy static catalog constraints without probing over SSH.
    pub fn static_rejection(&self, config: &HostConfig) -> Option<String> {
        self.catalog_rejection(config).map(|why| why.to_string())
    }

    pub fn catalog_rejection(&self, config: &HostConfig) -> Option<PickRejection> {
        if !self.allows_project(config) {
            return Some(PickRejection::Project);
        }
        if let Some(reason) = config.fleet_policy.blocked() {
            return Some(PickRejection::Policy(reason.into()));
        }
        if !self.allows_group(&config.capabilities) {
            return Some(PickRejection::OutsideGroup);
        }
        let missing = self.missing_capabilities(&config.capabilities);
        if !missing.is_empty() {
            return Some(PickRejection::Missing(missing));
        }
        None
    }

    /// Capabilities come from the catalog only, so waiting for a slot or a lock never adds one.
    pub fn missing_capabilities(&self, offered: &[String]) -> Vec<String> {
        self.normalized_needs()
            .into_iter()
            .filter(|n| !offered.iter().any(|c| c.eq_ignore_ascii_case(n)))
            .collect()
    }

    pub fn pick<'a>(
        &self,
        hosts: impl IntoIterator<Item = &'a HostStatus>,
    ) -> Result<&'a HostStatus, String> {
        let needs = self.normalized_needs();
        let mut best: Option<((usize, f64), &HostStatus)> = None;
        let mut rejected = Vec::new();
        let mut all_blocked = true;
        let mut all_unresolved = true;
        let mut advice = Vec::new();
        for host in hosts {
            match self.score(host, &needs) {
                Ok(score) => {
                    // A faster fallback must never displace an eligible first choice.
                    let Some(priority) = self.group_priority(&host.capabilities) else {
                        continue;
                    };
                    let rank = (priority, score);
                    if best.is_none_or(|(old, _)| rank < old) {
                        best = Some((rank, host));
                    }
                }
                Err(why) => {
                    all_blocked &= why == PickRejection::BlockedSsh;
                    all_unresolved &= why == PickRejection::Unresolved;
                    let failure = (why == PickRejection::Offline)
                        .then(|| SshFailure::find(host.error.as_deref()?))
                        .flatten();
                    rejected.push(match failure {
                        Some(failure) => {
                            advice.push(failure.advice(&host.ssh, Language::En));
                            format!("{}: {why} ({})", host.name, failure.reason())
                        }
                        None => format!("{}: {why}", host.name),
                    });
                }
            }
        }
        if let Some((_, host)) = best {
            Ok(host)
        } else if rejected.is_empty() && !self.groups.is_empty() {
            Err(format!(
                "no available hosts in groups {}",
                self.groups.join(", ")
            ))
        } else if rejected.is_empty() {
            Err("no available hosts".into())
        } else if all_blocked {
            Err("local sandbox blocks ssh, the workers are not offline: rerun this command with network access (sandbox escalation)".into())
        } else if all_unresolved {
            Err(format!(
                "{}. No worker name resolves: check the network connection. In a sandbox, rerun this command with network access",
                rejected.join("; ")
            ))
        } else if let ([_], [advice]) = (&rejected[..], &advice[..]) {
            Err(format!("{}. {advice}", rejected[0]))
        } else {
            Err(rejected.join("; "))
        }
    }

    /// Preview only. Use pick() for the actual winner, including the catalog tie-break.
    pub fn evaluate(&self, h: &HostStatus) -> Result<f64, PickRejection> {
        self.score(h, &self.normalized_needs())
    }

    pub fn explain_change(&self, chosen: &HostStatus, previous: Option<&HostStatus>) -> PickChange {
        let Some(previous) = previous else {
            return PickChange::NotInSelection;
        };
        match (self.evaluate(chosen), self.evaluate(previous)) {
            (_, Err(why)) => PickChange::Rejected(why),
            (Ok(_), Ok(_))
                if self.group_priority(&chosen.capabilities)
                    < self.group_priority(&previous.capabilities) =>
            {
                PickChange::PreferredGroup
            }
            (Ok(chosen), Ok(previous)) => PickChange::Ranked { chosen, previous },
            _ => PickChange::NotInSelection,
        }
    }

    fn score(&self, h: &HostStatus, needs: &[String]) -> Result<f64, PickRejection> {
        if let Some(reason) = &h.admission_blocked {
            return Err(PickRejection::Policy(reason.clone()));
        }
        if !self.allows_group(&h.capabilities) {
            return Err(PickRejection::OutsideGroup);
        }
        if !h.reachable {
            let failed = |text| h.error.as_deref().is_some_and(|s| s.contains(text));
            return Err(if failed("sandbox blocked ssh transport") {
                PickRejection::BlockedSsh
            } else if failed("worker name did not resolve") {
                PickRejection::Unresolved
            } else {
                PickRejection::Offline
            });
        }
        // A worker without the requested platform cannot be freed by waiting for a lock.
        let has = |cap: &str| h.capabilities.iter().any(|c| c.eq_ignore_ascii_case(cap));
        let missing = self.missing_capabilities(&h.capabilities);
        if !missing.is_empty() {
            return Err(PickRejection::Missing(missing));
        }
        if h.reserved() {
            return Err(PickRejection::Reserved);
        }
        let max = h.effective_max_jobs() as usize;
        let active = h.occupied_slots();
        if self.exclusive && active > 0 {
            return Err(PickRejection::Exclusive(active));
        }
        if let Some(name) = self.conflicting_lock(h) {
            return Err(PickRejection::Resource(name.into()));
        }
        if active >= max {
            return Err(PickRejection::Slots { used: active, max });
        }
        if h.disk_free_gb < h.effective_min_free_disk_gb() {
            return Err(PickRejection::Disk {
                free: h.disk_free_gb,
                min: h.min_free_disk_gb,
            });
        }
        if self.min_ram_gb > 0.0 && h.ram_avail_gb < self.min_ram_gb {
            return Err(PickRejection::Ram {
                free: h.ram_avail_gb,
                min: self.min_ram_gb,
            });
        }
        let state = match h.state {
            HostState::Idle => 0.0,
            HostState::Light => 2.0,
            HostState::Busy => 10.0,
            _ => 50.0,
        };
        let cores = h.cores.max(1) as f64;
        let preference = if self.fast_single && has("fast-single-core") {
            -1.5
        } else if needs
            .iter()
            .any(|n| matches!(n.as_str(), "docker" | "heavy-ram"))
            && (h.primary || has("heavy-ram"))
        {
            -2.5
        } else if needs.is_empty() && h.primary {
            -1.0
        } else {
            0.0
        };
        let affinity = if h.affinity { -3.0 } else { 0.0 };
        // A missing image costs a build, which usually takes longer than a short test.
        let images = if h.images_ready { -3.0 } else { 0.0 };
        Ok(state
            + h.load1() / cores * 2.0
            + active as f64 / max as f64 * 4.0
            + h.sum_proc_cpu() / (cores * 25.0)
            + preference
            + affinity
            + images
            + h.overflow_priority as f64 * 0.05)
    }
}

pub fn selection_reason(host: &HostStatus) -> String {
    format!(
        "state={}, slots={}/{}, load={:.2}/{}c, avail_ram={:?}G, disk_free={:?}G{}",
        host.state.as_str(),
        host.occupied_slots(),
        host.effective_max_jobs(),
        host.load1(),
        host.cores,
        host.ram_avail_gb,
        host.disk_free_gb,
        if host.images_ready {
            ", images=ready"
        } else {
            ""
        }
    )
}
