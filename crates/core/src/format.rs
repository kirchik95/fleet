use crate::models::{HostState, HostStatus};

pub fn format_duration(seconds: u64) -> String {
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3600 {
        format!("{}m {:02}s", seconds / 60, seconds % 60)
    } else {
        format!("{}h {:02}m", seconds / 3600, (seconds % 3600) / 60)
    }
}

pub fn format_duration_compact(seconds: u64) -> String {
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3600 {
        format!("{}m", seconds / 60)
    } else {
        format!("{}h", seconds / 3600)
    }
}

pub fn format_gb_short(gb: f64) -> String {
    if gb >= 100.0 || (gb - gb.round()).abs() < 0.05 {
        format!("{:.0}G", gb)
    } else {
        format!("{:.1}G", gb)
    }
}

pub fn compact_cmd(cmd: &str) -> String {
    let trimmed = cmd.trim();
    if let Some(rest) = trimmed.strip_prefix("/home/")
        && let Some((_, tail)) = rest.split_once('/')
    {
        return format!("~/{tail}");
    }
    if let Some(rest) = trimmed.strip_prefix("/Users/")
        && let Some((_, tail)) = rest.split_once('/')
    {
        return format!("~/{tail}");
    }
    // Also shorten inline `/home/<user>/` or `/Users/<user>/`
    let mut out = trimmed.to_string();
    for prefix in [" /home/", " /Users/"] {
        while let Some(idx) = out.find(prefix) {
            let after_prefix = &out[idx + prefix.len()..];
            if let Some((user, _)) = after_prefix.split_once('/') {
                let full_seg = format!("{prefix}{user}/");
                out = out.replacen(&full_seg, " ~/", 1);
            } else {
                break;
            }
        }
    }
    out
}

/// Compact menu bar summary string matching `fleet status --swiftbar`:
/// e.g. `PC:EXCL M3:ok M1:ok M2:1j`
pub fn format_menu_bar_summary(hosts: &[HostStatus]) -> String {
    if hosts.is_empty() {
        return "FLEET …".to_string();
    }
    hosts
        .iter()
        .map(|h| {
            let short = if !h.short_name.is_empty() {
                h.short_name.as_str()
            } else {
                h.name.as_str()
            };
            if !h.reachable {
                format!("{short}:off")
            } else if h.state == HostState::Exclusive {
                format!("{short}:EXCL")
            } else if h.occupied_slots() != 0 {
                format!("{short}:{}j", h.occupied_slots())
            } else {
                let cpu = h.sum_proc_cpu() as u32;
                if cpu >= 15 {
                    format!("{short}:{cpu}%")
                } else {
                    format!("{short}:ok")
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Mirrors `fleet pick`'s scoring locally so the Run Task sheet gives an instant
/// preview of which host `--host auto` will choose.
pub fn pick_auto_host_preview<'a>(
    hosts: &'a [HostStatus],
    prefer_fast_single: bool,
) -> Option<&'a HostStatus> {
    pick_auto_host_preview_for(hosts, prefer_fast_single, false)
}

/// Forecast only. The CLI rechecks the worker on admission and can use project affinity.
pub fn pick_auto_host_preview_for(
    hosts: &[HostStatus],
    prefer_fast_single: bool,
    exclusive: bool,
) -> Option<&HostStatus> {
    let mut best: Option<(f64, &'a HostStatus)> = None;
    for h in hosts {
        let max_jobs = h.effective_max_jobs() as usize;
        if !h.reachable
            || h.state == HostState::Exclusive
            || h.occupied_slots() >= max_jobs
            || (exclusive && h.occupied_slots() > 0)
            || h.disk_free_gb < h.effective_min_free_disk_gb()
        {
            continue;
        }
        let cores = h.cores.max(1) as f64;
        let load_ratio = h.load1() / cores;
        let state_pen = match h.state {
            HostState::Idle => 0.0,
            HostState::Light => 2.0,
            HostState::Busy => 10.0,
            HostState::Exclusive | HostState::Offline => 50.0,
        };
        let job_pen = (h.occupied_slots() as f64 / max_jobs as f64) * 4.0;
        let proc_pen = h.sum_proc_cpu() / (cores * 25.0);
        let mut pref_pen = 0.0;
        if prefer_fast_single
            && h.capabilities
                .iter()
                .any(|c| c.eq_ignore_ascii_case("fast-single-core"))
        {
            pref_pen -= 1.5;
        } else if h.primary {
            pref_pen -= 1.0;
        }
        let prio_pen = h.overflow_priority as f64 * 0.05;
        let score = state_pen + load_ratio * 2.0 + job_pen + proc_pen + pref_pen + prio_pen;
        if best.is_none_or(|(b, _)| score < b) {
            best = Some((score, h));
        }
    }
    best.map(|(_, h)| h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ActiveProc, FleetJob};

    fn sample_host(name: &str, short_name: &str, state: HostState) -> HostStatus {
        let is_mac = name.starts_with("worker-");
        HostStatus {
            name: name.to_string(),
            short_name: short_name.to_string(),
            primary: !is_mac,
            overflow_priority: if is_mac { 1 } else { 10 },
            reachable: state != HostState::Offline,
            state,
            cores: 10,
            load: vec![1.2, 1.1, 1.0],
            ram_used_gb: 7.8,
            ram_total_gb: 16.0,
            ram_avail_gb: 8.2,
            disk_free_gb: 62.0,
            disk_total_gb: 228.0,
            disk_used_pct: 69,
            capabilities: if is_mac {
                vec!["macos".into(), "fast-single-core".into()]
            } else {
                vec!["linux".into(), "docker".into(), "heavy-ram".into()]
            },
            ..Default::default()
        }
    }

    #[test]
    fn menu_bar_summary_matches_swiftbar_convention() {
        let mut pc = sample_host("linux-box", "PC", HostState::Exclusive);
        pc.jobs.push(FleetJob::default());
        let w3 = sample_host("worker-3", "W3", HostState::Idle);
        let w1 = sample_host("worker-1", "W1", HostState::Idle);
        let mut w2 = sample_host("worker-2", "W2", HostState::Light);
        w2.jobs.push(FleetJob::default());
        assert_eq!(
            format_menu_bar_summary(&[pc, w3, w1, w2]),
            "PC:EXCL W3:ok W1:ok W2:1j"
        );
    }

    #[test]
    fn cpu_pct_measures_whole_machine_with_fallback() {
        let mut h = sample_host("linux-box", "PC", HostState::Exclusive);
        h.cores = 16;
        h.load = vec![1.04];
        h.active_procs.push(ActiveProc {
            pcpu: 96.4,
            ..Default::default()
        });
        // Fallback without explicit cpu_pct still scales across all 16 threads
        assert_eq!(h.display_cpu_pct(), 7);
        assert_eq!(h.peak_core_pct(), 96);

        // Explicit whole-machine cpu_pct from fleet takes precedence
        h.cpu_pct = Some(12.6);
        assert_eq!(h.display_cpu_pct(), 13);
    }

    #[test]
    fn auto_host_skips_exclusive_and_prefers_idle_worker() {
        let pc = sample_host("linux-box", "PC", HostState::Exclusive);
        let w3 = sample_host("worker-3", "W3", HostState::Idle);
        let mut w1 = sample_host("worker-1", "W1", HostState::Idle);
        w1.overflow_priority = 2;
        w1.load = vec![1.6];
        let hosts = vec![pc, w3, w1];
        let winner = pick_auto_host_preview(&hosts, true).expect("winner");
        assert_eq!(winner.name, "worker-3");
    }

    #[test]
    fn auto_host_skips_full_slots_and_low_disk() {
        let mut full_w3 = sample_host("worker-3", "W3", HostState::Busy);
        full_w3.max_jobs = 2;
        full_w3.jobs.push(FleetJob::default());
        full_w3.jobs.push(FleetJob::default());

        let mut low_disk_w1 = sample_host("worker-1", "W1", HostState::Idle);
        low_disk_w1.disk_free_gb = 10.0;
        low_disk_w1.min_free_disk_gb = 15.0;

        let mut ok_pc = sample_host("linux-box", "PC", HostState::Light);
        ok_pc.os = "linux".into();
        ok_pc.max_jobs = 5;
        ok_pc.jobs.push(FleetJob::default());
        assert_eq!(ok_pc.slots_label(), "1/5");

        let hosts = vec![full_w3, low_disk_w1, ok_pc];
        let winner = pick_auto_host_preview(&hosts, true).expect("winner");
        assert_eq!(winner.name, "linux-box");
    }

    #[test]
    fn reservations_and_exclusive_match_worker_admission() {
        let mut h = sample_host("m", "M", HostState::Light);
        h.max_jobs = 2;
        h.starting_jobs = 1;
        assert_eq!(h.slots_label(), "1/2");
        assert!(pick_auto_host_preview_for(&[h.clone()], false, true).is_none());
        assert!(pick_auto_host_preview(&[h.clone()], false).is_some());
        h.jobs.push(FleetJob::default());
        assert!(pick_auto_host_preview(&[h], false).is_none());
    }

    #[test]
    fn missing_disk_limit_is_distinct_from_zero() {
        let missing: HostStatus = serde_json::from_str("{}").unwrap();
        let zero: HostStatus =
            serde_json::from_str(r#"{"min_free_disk_gb":0,"overflow_priority":0}"#).unwrap();
        assert_eq!(
            (missing.min_free_disk_gb, missing.overflow_priority),
            (15.0, 5)
        );
        assert_eq!(
            (zero.effective_min_free_disk_gb(), zero.overflow_priority),
            (0.0, 0)
        );
    }

    #[test]
    fn compact_cmd_shortens_home_paths() {
        assert_eq!(
            compact_cmd("bash /home/alice/work/app/run.sh"),
            "bash ~/work/app/run.sh"
        );
        assert_eq!(
            compact_cmd("/Users/alice/projects/app/test.sh"),
            "~/projects/app/test.sh"
        );
    }

    #[test]
    fn duration_formats_cleanly() {
        assert_eq!(format_duration(19), "19s");
        assert_eq!(format_duration(632), "10m 32s");
        assert_eq!(format_duration(4135), "1h 08m");
    }
}
