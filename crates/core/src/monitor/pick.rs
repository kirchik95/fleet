use crate::{HostConfig, HostState, HostStatus};

/// Names must remain unambiguous in the worker's space-delimited reservation file.
pub fn valid_locks(names: &[String]) -> bool {
    let alnum = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    names.len() <= 16
        && names.iter().enumerate().all(|(i, name)| {
            name.len() <= 64
                && name.bytes().next().is_some_and(alnum)
                && name.bytes().all(|c| alnum(c) || b"._-".contains(&c))
                && !names[..i].contains(name)
        })
}

const UNRESOLVED: &str = "offline (name does not resolve)";

/// Used by both the GUI preview and the CLI. The caller still rechecks availability at launch.
#[derive(Default, Debug)]
pub struct Requirements {
    pub needs: Vec<String>,
    pub min_ram_gb: f64,
    pub fast_single: bool,
    pub exclusive: bool,
    pub locks: Vec<String>,
}

impl Requirements {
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
        if let Some(reason) = config.fleet_policy.blocked() {
            return Some(format!("policy: {reason}"));
        }
        let missing = self.missing_capabilities(config);
        if !missing.is_empty() {
            return Some(format!("missing {}", missing.join(",")));
        }
        None
    }

    /// Capabilities come from the catalog only, so waiting for a slot or a lock never adds one.
    pub fn missing_capabilities(&self, config: &HostConfig) -> Vec<String> {
        self.normalized_needs()
            .into_iter()
            .filter(|n| {
                !config
                    .capabilities
                    .iter()
                    .any(|c| c.eq_ignore_ascii_case(n))
            })
            .collect()
    }

    pub fn pick<'a>(
        &self,
        hosts: impl IntoIterator<Item = &'a HostStatus>,
    ) -> Result<&'a HostStatus, String> {
        let needs = self.normalized_needs();
        let mut best: Option<(f64, &HostStatus)> = None;
        let mut rejected = Vec::new();
        let mut all_blocked = true;
        let mut all_unresolved = true;
        for host in hosts {
            match self.score(host, &needs) {
                Ok(score) if best.is_none_or(|(old, _)| score < old) => best = Some((score, host)),
                Ok(_) => {}
                Err(why) => {
                    all_blocked &= why == "ssh blocked locally";
                    all_unresolved &= why == UNRESOLVED;
                    rejected.push(format!("{}: {why}", host.name));
                }
            }
        }
        if let Some((_, host)) = best {
            Ok(host)
        } else if rejected.is_empty() {
            Err("no available hosts".into())
        } else if all_blocked {
            Err("local sandbox blocks ssh, the workers are not offline: rerun this command with network access (sandbox escalation)".into())
        } else if all_unresolved {
            Err(format!(
                "{}. No worker name resolves: check the network connection. In a sandbox, rerun this command with network access",
                rejected.join("; ")
            ))
        } else {
            Err(rejected.join("; "))
        }
    }

    fn score(&self, h: &HostStatus, needs: &[String]) -> Result<f64, String> {
        if let Some(reason) = &h.admission_blocked {
            return Err(format!("policy: {reason}"));
        }
        if !h.reachable {
            let failed = |text| h.error.as_deref().is_some_and(|s| s.contains(text));
            return Err(if failed("sandbox blocked ssh transport") {
                "ssh blocked locally"
            } else if failed("worker name did not resolve") {
                UNRESOLVED
            } else {
                "offline"
            }
            .into());
        }
        // A worker without the requested platform cannot be freed by waiting for a lock.
        let has = |cap: &str| h.capabilities.iter().any(|c| c.eq_ignore_ascii_case(cap));
        let missing: Vec<_> = needs
            .iter()
            .filter(|n| !has(n))
            .map(String::as_str)
            .collect();
        if !missing.is_empty() {
            return Err(format!("missing {}", missing.join(",")));
        }
        if h.reserved() {
            return Err("exclusive lock active".into());
        }
        let max = h.effective_max_jobs() as usize;
        let active = h.occupied_slots();
        if self.exclusive && active > 0 {
            return Err(format!("{active} active job(s), cannot take --exclusive"));
        }
        if let Some(name) = self.conflicting_lock(h) {
            return Err(format!("resource lock active ({name})"));
        }
        if active >= max {
            return Err(format!("slots full ({active}/{max})"));
        }
        if h.disk_free_gb < h.effective_min_free_disk_gb() {
            return Err(format!(
                "low disk {:?}G < {:?}G",
                h.disk_free_gb, h.min_free_disk_gb
            ));
        }
        if self.min_ram_gb > 0.0 && h.ram_avail_gb < self.min_ram_gb {
            return Err(format!(
                "avail RAM {:?}G < {:?}G",
                h.ram_avail_gb, self.min_ram_gb
            ));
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
