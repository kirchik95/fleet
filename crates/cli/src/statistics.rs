use crate::client::{Client, Writer, value};
use anyhow::{Context, Result};
use std::fmt::Write;

pub fn show(c: &Client<'_>, out: Writer<'_>) -> Result<u8> {
    let names =
        c.a.get_many::<String>("hosts")
            .into_iter()
            .flatten()
            .cloned()
            .collect::<Vec<_>>();
    let hosts = c.hosts(&names)?;
    let days = value(c.a, "days").parse()?;
    let stats = c
        .endpoint()
        .context("Missing statistics directory")?
        .statistics(&hosts, days)?;
    let period = if days == 1 {
        "24 hours".into()
    } else {
        format!("{days} days")
    };
    let mut summary = format!(
        "Last {period} · observed Fleet jobs\nWORKER   JOBS   FAILED   AVG   CPU   RAM   DISK   IDLE   STREAM (bytes)"
    );
    let pct = |x: Option<f64>| x.map(|p| format!("{p:.1}%")).unwrap_or_else(|| "-".into());
    for w in &stats.workers {
        write!(
            summary,
            "\n{}   {}   {}   {}   {}   {}   {}   {}   {}",
            w.name,
            w.jobs,
            w.failed,
            w.avg_seconds.map_or_else(
                || "-".into(),
                |s| fleet_core::format_duration(s.round() as u64)
            ),
            pct(w.cpu),
            pct(w.ram),
            pct(w.disk),
            pct(w.idle_pct),
            w.stream_bytes
        )?;
        for (code, count) in &w.failures {
            write!(summary, "\n  exit {code} × {count}")?;
        }
    }
    if !stats.projects.is_empty() {
        summary.push_str("\n\nPROJECT   JOBS   FAILED   AVG");
        for project in &stats.projects {
            write!(
                summary,
                "\n{}   {}   {}   {}",
                project.name,
                project.jobs,
                project.failed,
                fleet_core::format_duration(project.avg_seconds.round() as u64)
            )?;
        }
    }
    if stats.workers.is_empty() {
        summary.push_str("\nNo observations. Open Fleet Next Live or enable monitoring.")
    }
    let mut json = serde_json::to_value(stats)?;
    json["ok"] = true.into();
    c.emit(out, &json, summary)?;
    Ok(0)
}
