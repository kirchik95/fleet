//! Parse the line protocol of the read-only worker script, including legacy Docker rows.
use super::{Machine, Reading, timestamp};
use crate::{ActiveProc, DockerContainer, HostState, HostStatus};
use anyhow::{Context, Result};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::LazyLock;

pub(super) fn reading(host: HostStatus, worker: &Machine, data: &str) -> Result<Reading> {
    let mut row = Reading::new(host);
    let mut section = "";
    let mut metadata = Metadata {
        now: timestamp(),
        page_size: 16384.0,
        ..Default::default()
    };
    for line in data.lines() {
        match line {
            "===META===" | "===JOBS===" | "===HIST===" | "===DOCKER===" | "===PROCS===" => {
                section = line;
                continue;
            }
            _ => {}
        }
        match section {
            "===META===" => match line {
                "CARGO_CACHE=1" => row.cargo_cache = Some(true),
                "CARGO_CACHE=0" => row.cargo_cache = Some(false),
                "IMAGE_CACHE=1" => row.image_cache = Some(true),
                "IMAGE_CACHE=0" => row.image_cache = Some(false),
                _ => metadata.parse(&mut row.host, line)?,
            },
            "===JOBS===" => parse_job(&mut row, line, metadata.now)?,
            "===HIST===" => parse_history(&mut row, line),
            "===DOCKER===" => parse_container(&mut row.host, worker, line),
            "===PROCS===" => {
                if let Some(proc) = parse_process(line) {
                    row.host.active_procs.push(proc);
                }
            }
            _ => {}
        }
    }
    metadata.apply(&mut row.host);
    row.host.reachable = true;
    row.host.admission_blocked = worker.config.admission(&row.host).map(str::to_owned);
    row.host.state = state(&row.host, worker);
    Ok(row)
}

pub(super) fn state(host: &HostStatus, worker: &Machine) -> HostState {
    let cores = host.cores.max(1) as f64;
    let busy_cpu = worker
        .original
        .get("busy_cpu_pct")
        .and_then(Value::as_f64)
        .unwrap_or(cores * 40.0);
    if host.reserved() {
        HostState::Exclusive
    } else if host.occupied_slots() >= host.max_jobs as usize
        || host.sum_proc_cpu() >= busy_cpu
        || host.load1() >= cores * 0.65
        || host.ram_avail_gb < worker.config.min_free_ram_gb
    {
        HostState::Busy
    } else if host.occupied_slots() > 0 || !host.active_procs.is_empty() {
        HostState::Light
    } else {
        HostState::Idle
    }
}

#[derive(Default)]
struct Metadata {
    now: i64,
    cpu: f64,
    total_kb: f64,
    available_kb: f64,
    total_bytes: f64,
    page_size: f64,
    pages: HashMap<String, f64>,
}

fn decimal(value: &str) -> Option<f64> {
    value
        .trim()
        .replace(',', ".")
        .parse::<f64>()
        .ok()
        .filter(|x| x.is_finite())
}

fn tenth(value: f64) -> f64 {
    (value * 10.0).round_ties_even() / 10.0
}

const KB_PER_GB: f64 = 1024.0 * 1024.0;
const BYTES_PER_GB: f64 = KB_PER_GB * 1024.0;

impl Metadata {
    fn parse(&mut self, host: &mut HostStatus, line: &str) -> Result<()> {
        if let Some((key, value)) = line.split_once('=') {
            let value = value.trim();
            match key {
                "CORES" if !value.is_empty() => {
                    host.cores = value.parse().context("invalid CORES")?
                }
                "NOW" => self.now = value.parse().unwrap_or(self.now),
                "AFFINITY" => host.affinity = true,
                "IMAGES" => host.images_ready = true,
                "CPU_SUM" => self.cpu = decimal(value).unwrap_or_default(),
                "MEMTOTAL" if !value.is_empty() => {
                    self.total_bytes = value.parse().context("invalid MEMTOTAL")?
                }
                "LOAD" => {
                    for (dst, part) in host.load.iter_mut().zip(value.split_whitespace()) {
                        *dst = (decimal(part).context("invalid LOAD")? * 100.0).round_ties_even()
                            / 100.0;
                    }
                }
                "DISK" => {
                    let parts = value.split_whitespace().collect::<Vec<_>>();
                    if let [total, _, free, used, ..] = parts.as_slice() {
                        host.disk_total_gb = tenth(total.parse::<u64>()? as f64 / KB_PER_GB);
                        host.disk_free_gb = tenth(free.parse::<u64>()? as f64 / KB_PER_GB);
                        host.disk_used_pct = used.trim_end_matches('%').parse()?;
                    }
                }
                _ => {}
            }
        } else if let Some((_, tail)) = line.split_once("page size of ") {
            if let Some(size) = tail.split_whitespace().next().and_then(decimal) {
                self.page_size = size;
            }
        } else if let Some((key, tail)) = line.split_once(':') {
            let Some(number) = tail.split_whitespace().next().and_then(decimal) else {
                return Ok(());
            };
            match key {
                "MemTotal" => self.total_kb = number,
                "MemAvailable" => self.available_kb = number,
                _ => {
                    self.pages.insert(key.trim().to_ascii_lowercase(), number);
                }
            }
        }
        Ok(())
    }

    fn apply(&self, h: &mut HostStatus) {
        h.cpu_pct = Some(tenth((self.cpu / h.cores.max(1) as f64).clamp(0.0, 100.0)));
        let (total, available, used) = if self.total_kb > 0.0 {
            let total = self.total_kb / KB_PER_GB;
            let available = self.available_kb / KB_PER_GB;
            (total, available, (total - available).max(0.0))
        } else if self.total_bytes > 0.0 {
            let total = self.total_bytes / BYTES_PER_GB;
            let pages = |key: &str| self.pages.get(key).copied().unwrap_or_default();
            let anon = self
                .pages
                .get("anonymous pages")
                .copied()
                .unwrap_or_else(|| pages("pages active"));
            let count = anon - pages("pages purgeable")
                + pages("pages wired down")
                + pages("pages occupied by compressor");
            let used = count.max(0.0) * self.page_size / BYTES_PER_GB;
            (total, (total - used).max(0.0), used)
        } else {
            return;
        };
        h.ram_total_gb = tenth(total);
        h.ram_used_gb = tenth(used);
        h.ram_avail_gb = tenth(available);
    }
}

fn parse_job(row: &mut Reading, line: &str, now: i64) -> Result<()> {
    if let Some(raw) = line.strip_prefix("EXCL_LOCK=") {
        let lock = serde_json::from_str::<Value>(raw).unwrap_or_else(|_| json!({"raw":raw}));
        row.host.exclusive_lock = (!lock.is_null()).then_some(lock);
    } else if let Some(count) = line.strip_prefix("STARTING_COUNT=") {
        row.host.starting_jobs = count
            .trim()
            .parse()
            .context("invalid reserved slot count")?;
    } else if let Some(raw) = line.strip_prefix("JOB=") {
        let job = serde_json::from_str(raw).context("invalid active job")?;
        add_active(row, job, now)?;
    }
    Ok(())
}

pub(super) fn job_rows(
    host: HostStatus,
    active: Vec<Value>,
    history: Vec<Value>,
    now: i64,
) -> Result<Reading> {
    let mut row = Reading::new(host);
    for value in active {
        let Value::Object(job) = value else {
            anyhow::bail!("invalid active job")
        };
        add_active(&mut row, job, now)?;
    }
    for job in history {
        add_history(&mut row, job);
    }
    row.host.reachable = true;
    Ok(row)
}

fn add_active(row: &mut Reading, mut job: serde_json::Map<String, Value>, now: i64) -> Result<()> {
    let start = job.get("started_at").and_then(Value::as_i64).unwrap_or(now);
    job.insert("elapsed_s".into(), now.saturating_sub(start).max(0).into());
    let job = Value::Object(job);
    // Preserve the raw row for clients that know additional fields.
    // A job with an incompatible shape must never turn a busy host into a free one.
    let typed = crate::FleetJob::deserialize(&job).context("invalid active job")?;
    row.host.jobs.push(typed);
    row.jobs.push(job);
    Ok(())
}

fn parse_history(row: &mut Reading, line: &str) {
    if let Ok(job) = serde_json::from_str(line) {
        add_history(row, job);
    }
}

fn add_history(row: &mut Reading, job: Value) {
    if let Value::Object(mut job) = job {
        job.entry("host")
            .or_insert_with(|| row.host.name.clone().into());
        let job = Value::Object(job);
        if let Ok(typed) = crate::HistoryJob::deserialize(&job) {
            row.host.history.push(typed);
            row.history.push(job);
        }
    }
}

fn age_hours(fragment: &str) -> Option<f64> {
    static AGE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(\d+)\s*(second|minute|hour|day|week|month|year)").unwrap());
    let text = fragment.to_ascii_lowercase();
    for (name, value) in [
        ("less than a second", 1.0 / 3600.0),
        ("about a minute", 1.0 / 60.0),
        ("about an hour", 1.0),
    ] {
        if text.contains(name) {
            return Some(value);
        }
    }
    let parts = AGE.captures(&text)?;
    let value = parts[1].parse::<f64>().ok()?;
    Some(
        value
            * match &parts[2] {
                "second" => 1.0 / 3600.0,
                "minute" => 1.0 / 60.0,
                "hour" => 1.0,
                "day" => 24.0,
                "week" => 168.0,
                "month" => 720.0,
                "year" => 8760.0,
                _ => return None,
            },
    )
}

fn parse_container(host: &mut HostStatus, worker: &Machine, line: &str) {
    let mut parts = line.split('|');
    let (Some(name), Some(status), Some(running_for)) = (parts.next(), parts.next(), parts.next())
    else {
        return;
    };
    let age = age_hours(status)
        .or_else(|| age_hours(running_for))
        .unwrap_or_default();
    let protected = worker
        .config
        .protected_containers
        .iter()
        .any(|item| item == name);
    let container = DockerContainer {
        name: name.into(),
        status: status.into(),
        running_for: running_for.into(),
        image: parts.next().unwrap_or_default().into(),
        id: parts.next().unwrap_or_default().into(),
        protected,
        stale: !protected && age >= 24.0,
        age_hours: tenth(age),
    };
    if container.stale {
        host.stale_containers.push(container.clone());
    }
    host.containers.push(container);
}

static NOISE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)",
        r"(^/System/Library/|^/usr/libexec/|^/Library/Apple/|",
        r"WallpaperAerials|WindowServer|VTDecoderXPC|SkyLight|mds_stores|mdworker|",
        r"corespotlightd|mediaanalysisd|mobileassetd|launchd|kernel_task|logd|dasd|",
        r"opendirectoryd|notifyd|coreaudiod|DriverKit|distnoted|cfprefsd|UserEventAgent|",
        r"syspolicyd|trustd|softwareupdated|PerfPowerServices|locationd|configd|Spotlight|",
        r"Finder\.app|Safari\.app|Docker Desktop|limactl|",
        r"mutagen-agent|com\.docker\.backend|",
        r"VirtualMachine\.xpc|sshd|postgres:|redis-server|",
        // Match only the command: `ghc` or a path with `herdr` is the work of the user.
        r"^(\S*/)?(hc|weed|rex(-server)?|herdr[\w-]*)( |$)|",
        r"(Herdr( Core)?|Rex( Server)?)\.app/|",
        r"Google Chrome --no-startup-window|ps -eo|sh -c|containerd|dockerd)",
    ))
    .unwrap()
});
static WORKLOAD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)",
        r"\b(ruby|rspec|rubocop|rails|bundle|vitest|jest|tsc|vite|node|bun|yarn|npm|pnpm|",
        r"playwright|chromium|pytest|python3?|uv|cargo|rustc|nextest|dotnet|msbuild|",
        r"xcodebuild|swift|make|cmake|ffmpeg|docker build|docker compose build|stress-ng)\b",
    ))
    .unwrap()
});

fn parse_process(line: &str) -> Option<ActiveProc> {
    let mut line = line.trim();
    let mut field = || {
        let end = line.find(char::is_whitespace).unwrap_or(line.len());
        let value = &line[..end];
        line = line[end..].trim_start();
        value
    };
    let pid = field().parse().ok()?;
    let pcpu = decimal(field())?;
    let pmem = decimal(field())?;
    let etime = field();
    let comm = field();
    let args = if line.is_empty() { comm } else { line };
    if comm.is_empty() || pcpu < 2.0 && pmem < 1.5 || NOISE.is_match(args) || NOISE.is_match(comm) {
        return None;
    }
    if pcpu < 15.0 && !(WORKLOAD.is_match(comm) || WORKLOAD.is_match(args)) {
        return None;
    }
    let arg = args.split_whitespace().next().unwrap_or(comm);
    let cmd = if arg.contains('/') { arg } else { comm };
    Some(ActiveProc {
        pid,
        pcpu: tenth(pcpu),
        pmem: tenth(pmem),
        etime: etime.into(),
        comm: cmd.rsplit('/').next()?.into(),
        args: args.chars().take(160).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_names_hide_only_their_own_processes() {
        let shown = |args: &str| {
            let comm = args.split(' ').next().unwrap();
            parse_process(&format!("42 90.0 1.0 00:10 {comm} {args}")).is_some()
        };
        for args in [
            "ghc -O2 Main.hs",
            "node /work/herdr/node_modules/vitest run",
            "cargo test --manifest-path /work/rex",
        ] {
            assert!(shown(args), "{args}");
        }
        for args in [
            "hc serve",
            "/home/me/.local/bin/herdr-core connect",
            "/home/me/.local/bin/rex server run",
            "/Library/Application Support/Rex Server.app/Contents/MacOS/rex server",
            "/Applications/Rex.app/Contents/MacOS/Rex",
        ] {
            assert!(!shown(args), "{args}");
        }
    }
}
