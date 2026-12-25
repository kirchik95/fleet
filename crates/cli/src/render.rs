use fleet_core::{
    HostState, compact_cmd, format_duration,
    monitor::{Machine, Reading},
};
use std::io::{self, IsTerminal, Write};
use std::path::Path;

fn color(text: &str, code: &str) -> String {
    if io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none() {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.into()
    }
}

fn joined(items: &[String]) -> String {
    if items.is_empty() {
        "-".into()
    } else {
        items.join(", ")
    }
}

pub fn catalog(
    out: &mut impl Write,
    path: &Path,
    rows: &[Machine],
    markdown: bool,
) -> io::Result<()> {
    if markdown {
        writeln!(
            out,
            "| Host | Aliases | Hardware | Slots | Docker | Capabilities | Role | Do not touch |"
        )?;
        writeln!(out, "|---|---|---|---|---|---|---|---|")?;
    } else {
        writeln!(
            out,
            "{}\n",
            color(&format!("FLEET HOSTS  ({})", path.display()), "1")
        )?;
    }
    for row in rows {
        let c = &row.config;
        let hardware = [&c.cpu_model, &c.os, &c.arch]
            .into_iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let mut protected = c.protected_containers.clone();
        protected.extend_from_slice(&c.protected_services);
        let caps = joined(&c.capabilities);
        let slots = c.max_jobs.max(1);
        if markdown {
            let field = |s: &str| {
                if s.is_empty() {
                    "-".to_string()
                } else {
                    s.to_owned()
                }
            };
            let items = protected
                .iter()
                .map(|name| format!("`{name}`"))
                .collect::<Vec<_>>();
            let mut aliases = c.aliases.clone();
            if !c.display_name.is_empty() {
                aliases.insert(0, c.display_name.clone());
            }
            writeln!(
                out,
                "| `{}` | {} | {} | {slots} | {} | {caps} | {} | {} |",
                c.name,
                joined(&aliases),
                field(&hardware),
                field(&c.docker),
                field(&c.role),
                joined(&items)
            )?;
        } else {
            let primary = if c.primary { " (primary)" } else { "" };
            writeln!(
                out,
                "{}{primary}  ssh={}  slots={slots}  {hardware}",
                c.name, c.ssh
            )?;
            if !c.display_name.is_empty() {
                writeln!(out, "    shown as:     {}", c.display_name)?;
            }
            if !c.role.is_empty() {
                writeln!(out, "    role:         {}", c.role)?;
            }
            writeln!(out, "    capabilities: {caps}")?;
            if !c.docker.is_empty() {
                writeln!(out, "    docker:       {}", c.docker)?;
            }
            if !c.aliases.is_empty() {
                writeln!(out, "    aliases:      {}", joined(&c.aliases))?;
            }
            writeln!(out, "    do not touch: {}", joined(&protected))?;
        }
    }
    Ok(())
}

fn duration(seconds: u64) -> String {
    format_duration(seconds).replace(' ', "")
}

pub(crate) fn locks(names: &[String]) -> String {
    if names.is_empty() {
        String::new()
    } else {
        format!(" [locks: {}]", names.join(", "))
    }
}

fn label(row: &Reading) -> String {
    let h = &row.host;
    if h.jobs.is_empty() {
        return h.active_procs.first().map_or_else(
            || "idle".into(),
            |p| format!("untracked: {} {:.0}% ({})", p.comm, p.pcpu, p.etime),
        );
    }
    h.jobs
        .iter()
        .zip(row.raw_jobs())
        .map(|(job, raw)| {
            let tag = if job.exclusive { "EXCL " } else { "" };
            let caller = raw["caller"].as_str().unwrap_or("?");
            let name = raw["label"].as_str().unwrap_or(&job.id);
            format!(
                "[{tag}{caller}] {}/{name}{} ({})",
                job.project,
                locks(&job.locks),
                duration(job.elapsed_s)
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

pub fn table(out: &mut impl Write, rows: &[Reading]) -> io::Result<()> {
    let clock = chrono::Local::now().format("%H:%M:%S").to_string();
    writeln!(out, "{}\n", color(&format!("FLEET STATUS  ({clock})"), "1"))?;
    let header = format!(
        "{:<8} {:<10} {:<6} {:<11} {:<13} {:<11} {:<10} WORKLOAD",
        "HOST", "STATE", "SLOTS", "LOAD", "RAM", "DISK FREE", "DOCKER"
    );
    writeln!(out, "{header}\n{}", "-".repeat(header.len()))?;
    for row in rows {
        let h = &row.host;
        let code = match h.state {
            HostState::Idle => "32",
            HostState::Light => "36",
            HostState::Busy => "33",
            HostState::Exclusive => "31;1",
            HostState::Offline => "90",
        };
        let state = color(&format!("{:<10}", h.state.as_str()), code);
        if !h.reachable {
            writeln!(
                out,
                "{:<8} {state} {:<6} {:<11} {:<13} {:<11} {:<10} {}",
                h.name,
                "-",
                "-",
                "-",
                "-",
                "-",
                h.error.as_deref().unwrap_or("unreachable")
            )?;
            continue;
        }
        let load = format!("{:.2}/{}c", h.load1(), h.cores);
        let ram = format!("{:.1}/{:.0}G", h.ram_used_gb, h.ram_total_gb);
        let disk = format!("{:.0}G ({}%)", h.disk_free_gb, h.disk_used_pct);
        let mut docker = format!("{} up", h.containers.len());
        let stale = &h.stale_containers;
        if !stale.is_empty() {
            docker.push_str(&format!(" ({}!)", stale.len()));
        }
        writeln!(
            out,
            "{:<8} {state} {:<6} {load:<11} {ram:<13} {disk:<11} {docker:<10} {}",
            h.name,
            h.slots_label(),
            label(row)
        )?;
        for job in &h.jobs {
            let pid = job.pid.map_or("None".into(), |id| id.to_string());
            write!(out, "         job  {}  pid={pid}", job.id)?;
            if !job.branch.is_empty() {
                write!(out, "  branch={}", job.branch)?;
            }
            if !job.cwd.is_empty() {
                write!(out, "  cwd={}", job.cwd)?;
            }
            writeln!(out, "\n              cmd: {:.100}", compact_cmd(&job.cmd))?;
        }
        for p in h.active_procs.iter().take(3) {
            writeln!(
                out,
                "         proc pid={} cpu={:?}% mem={:?}% {}: {:.90}",
                p.pid, p.pcpu, p.pmem, p.comm, p.args
            )?;
        }
        let temp = h
            .temp_containers()
            .into_iter()
            .take(6)
            .map(|c| format!("{} ({})", c.name, c.status))
            .collect::<Vec<_>>();
        if !temp.is_empty() {
            writeln!(out, "         temp docker: {}", temp.join(", "))?;
        }
        if !h.rex_blocks.is_empty() {
            let blocks = h
                .rex_blocks
                .iter()
                .take(5)
                .map(|b| format!("{}:{}", b.session, b.label))
                .collect::<Vec<_>>();
            writeln!(out, "         rex  {}", blocks.join(", "))?;
        }
        if !stale.is_empty() {
            let names = stale
                .iter()
                .take(5)
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>();
            writeln!(out, "         stale docker (>24h): {}", names.join(", "))?;
        }
    }
    Ok(())
}

pub fn swiftbar(out: &mut impl Write, rows: &[Reading]) -> io::Result<()> {
    let title = rows
        .iter()
        .map(|row| {
            let h = &row.host;
            let short = if h.short_name.is_empty() {
                h.name.chars().take(4).collect::<String>().to_uppercase()
            } else {
                h.short_name.clone()
            };
            let cpu = h.sum_proc_cpu() as u32;
            let value = if !h.reachable {
                "off".into()
            } else if h.state == HostState::Exclusive {
                "EXCL".into()
            } else if !h.jobs.is_empty() {
                format!("{}j", h.jobs.len())
            } else if cpu >= 15 {
                format!("{cpu}%")
            } else {
                "ok".into()
            };
            format!("{short}:{value}")
        })
        .collect::<Vec<_>>()
        .join(" ");
    writeln!(out, "{title}\n---")?;
    for row in rows {
        let h = &row.host;
        let icon = match h.state {
            HostState::Idle => "🟢",
            HostState::Light => "🔵",
            HostState::Busy => "🟠",
            HostState::Exclusive => "🔴",
            HostState::Offline => "⚫",
        };
        if !h.reachable {
            writeln!(out, "{icon} {} — offline", h.name)?;
            continue;
        }
        writeln!(
            out,
            "{icon} {} ({}) — load {:.2}/{}c · RAM {:.1}/{:.0}G · disk {:.0}G free",
            h.name,
            h.state.as_str(),
            h.load1(),
            h.cores,
            h.ram_used_gb,
            h.ram_total_gb,
            h.disk_free_gb
        )?;
        for (j, raw) in h.jobs.iter().zip(row.raw_jobs()) {
            let tag = if j.exclusive { " [EXCL]" } else { "" };
            let field = |key: &str| raw[key].as_str().unwrap_or("None");
            writeln!(
                out,
                "-- [{}] {}/{}{tag}{} ({})",
                field("caller"),
                field("project"),
                field("label"),
                locks(&j.locks),
                duration(j.elapsed_s)
            )?;
        }
        for p in h.active_procs.iter().take(4) {
            writeln!(out, "-- proc: {} {:.0}% CPU ({})", p.comm, p.pcpu, p.etime)?;
        }
        if !h.containers.is_empty() {
            writeln!(
                out,
                "-- Docker ({} up, {} stale)",
                h.containers.len(),
                h.stale_containers.len()
            )?;
            for c in h.containers.iter().take(12) {
                let mark = if c.stale { " ⚠️ stale" } else { "" };
                writeln!(out, "---- {}: {}{mark}", c.name, c.status)?;
            }
        }
    }
    writeln!(out, "---\nRefresh | refresh=true")
}
