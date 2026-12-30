//! Local admission policy. Never stop an already running job to enforce a limit.
use crate::{HostConfig, HostStatus};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Active,
    Drain,
    Maintenance,
    Off,
}

/// Local wall clock. An interval crossing midnight ends on the following day.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Policy {
    pub mode: Mode,
    pub until: Option<i64>,
    pub hours: Option<String>,
    pub cpu_limit: Option<u8>,
    pub enforce_limits: bool,
    pub cleanup_days: Option<u16>,
    pub cleanup_target: Option<String>,
}

fn minute(value: &str) -> Result<u16> {
    let (h, m) = value
        .split_once(':')
        .ok_or_else(|| anyhow::anyhow!("Expected HH:MM"))?;
    ensure!(
        h.len() == 2 && m.len() == 2 && h.bytes().chain(m.bytes()).all(|n| n.is_ascii_digit()),
        "Expected HH:MM"
    );
    let (h, m) = (h.parse::<u16>()?, m.parse::<u16>()?);
    ensure!(h < 24 && m < 60, "Invalid time");
    Ok(h * 60 + m)
}

fn hours(s: &str) -> Result<(u16, u16)> {
    let (a, b) = s
        .split_once('-')
        .ok_or_else(|| anyhow::anyhow!("Expected HH:MM-HH:MM"))?;
    let (a, b) = (minute(a)?, minute(b)?);
    ensure!(a != b, "Working interval cannot be empty");
    Ok((a, b))
}

impl Policy {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }

    pub fn validate(&self) -> Result<()> {
        if let Some(window) = &self.hours {
            hours(window)?;
        }
        if let Some(limit) = self.cpu_limit {
            ensure!((1..=100).contains(&limit), "CPU limit must be 1..100");
        }
        if let Some(days) = self.cleanup_days {
            ensure!(
                (1..=3650).contains(&days)
                    && self.cleanup_target.as_ref().is_some_and(|s| !s.is_empty()),
                "Cleanup requires a worker and 1..3650 days"
            );
        }
        Ok(())
    }

    pub fn current_mode(&self) -> Mode {
        self.mode_at(crate::monitor::timestamp())
    }
    fn mode_at(&self, now: i64) -> Mode {
        if self.until.is_some_and(|t| t <= now) {
            Mode::Active
        } else {
            self.mode
        }
    }

    fn reason_at(&self, now: i64, local_minute: u16) -> Option<&'static str> {
        match self.mode_at(now) {
            Mode::Off => return Some("off"),
            Mode::Drain => return Some("drain"),
            Mode::Maintenance => return Some("maintenance"),
            Mode::Active => {}
        }
        if let Some(window) = &self.hours {
            let Ok((a, b)) = hours(window) else {
                return Some("invalid schedule");
            };
            let open = if a < b {
                (a..b).contains(&local_minute)
            } else {
                local_minute >= a || local_minute < b
            };
            if !open {
                return Some("schedule");
            }
        }
        None
    }

    /// Blocked until somebody changes the policy. An end time or working hours can open the
    /// worker at any moment, so they do not count.
    pub fn blocks_without_end(&self) -> bool {
        self.mode != Mode::Active && self.until.is_none()
    }

    pub fn blocked(&self) -> Option<&'static str> {
        let now = crate::monitor::timestamp();
        let local = if self.hours.is_some() {
            let time = chrono::Local::now().format("%H:%M").to_string();
            let Ok(min) = minute(&time) else {
                return Some("invalid schedule");
            };
            min
        } else {
            0
        };
        self.reason_at(now, local)
    }
}

/// Free space, in GiB, below which automatic cleanup does not wait for the end of its period.
/// It is twice the limit, because a worker below the limit gets no more jobs from `--host auto`.
pub fn cleanup_below_gb(min_free_disk_gb: f64) -> f64 {
    2.0 * min_free_disk_gb
}

impl HostConfig {
    pub fn admission(&self, reading: &HostStatus) -> Option<&'static str> {
        let policy = &self.fleet_policy;
        if let Some(reason) = policy.blocked() {
            return Some(reason);
        }
        if let Some(limit) = policy.cpu_limit
            && reading.cpu_pct.is_none_or(|v| v >= f64::from(limit))
        {
            return Some("cpu");
        }
        if policy.enforce_limits {
            if reading.ram_avail_gb < self.min_free_ram_gb {
                return Some("ram");
            }
            if reading.disk_free_gb < self.min_free_disk_gb {
                return Some("disk");
            }
        }
        None
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    pub name: String,
    pub ssh: String,
    pub revision: String,
    pub policy: Policy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_projects: Option<Vec<std::path::PathBuf>>,
    pub max_jobs: u32,
    pub min_free_ram_gb: f64,
    pub min_free_disk_gb: f64,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overnight_includes_start_excludes_end() {
        let mut p = Policy {
            hours: Some("21:30-06:00".into()),
            ..Default::default()
        };
        assert_eq!(p.reason_at(0, 21 * 60 + 30), None);
        assert_eq!(p.reason_at(0, 0), None);
        assert_eq!(p.reason_at(0, 360), Some("schedule"));
        p.hours = Some("09:00-17:00".into());
        assert_eq!(p.reason_at(0, 540), None);
        assert_eq!(p.reason_at(0, 1020), Some("schedule"));
        for bad in [
            "12:00-12:00",
            "09:00-24:00",
            "ab:cd",
            "9:00-12:00",
            "12:60-13:00",
        ] {
            assert!(hours(bad).is_err());
        }
    }
    #[test]
    fn expiry_and_limits() {
        let mut c = HostConfig {
            fleet_policy: Policy {
                mode: Mode::Drain,
                until: Some(20),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(c.fleet_policy.reason_at(19, 0), Some("drain"));
        assert_eq!(c.fleet_policy.reason_at(20, 0), None);
        let mut row = HostStatus {
            cpu_pct: Some(84.),
            ..Default::default()
        };
        assert_eq!(c.admission(&row), None);
        c.fleet_policy.cpu_limit = Some(84);
        assert_eq!(c.admission(&row), Some("cpu"));
        row.cpu_pct = Some(20.);
        c.fleet_policy.enforce_limits = true;
        assert_eq!(c.admission(&row), Some("ram"));
        row.ram_avail_gb = 100.;
        assert_eq!(c.admission(&row), Some("disk"));
    }
}
