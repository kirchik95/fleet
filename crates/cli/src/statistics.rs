use crate::client::{Client, Writer, value};
use anyhow::{Context, Result, ensure};
use fleet_core::monitor::daemon::statistics::{Analytics, JobTiming};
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
    let ep = c.endpoint().context("Missing statistics directory")?;
    if let Some(id) = c.a.get_one::<String>("job") {
        ensure!(
            names.len() == 1 && hosts.len() == 1,
            "Supply exactly one worker for --job"
        );
        crate::client::validate_id(id)?;
        let job = ep
            .job_timing(&hosts[0], id, days)?
            .context("No observations for that worker and job in this period")?;
        return show_job(c, out, job);
    }
    let stats = if names.is_empty() {
        ep.statistics(&hosts, days)?
    } else {
        ep.worker_statistics(&hosts, days)?
    };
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
    if !stats.workers.is_empty() || stats.analytics.attempts > 0 || stats.analytics.pull.count > 0 {
        describe(&mut summary, &stats.analytics)?;
    } else {
        summary.push_str("\nNo observations. Open Fleet Next Live or enable monitoring.")
    }
    let mut json = serde_json::to_value(stats)?;
    json["ok"] = true.into();
    c.emit(out, &json, summary)?;
    Ok(0)
}

fn describe(text: &mut String, a: &Analytics) -> Result<()> {
    write!(
        text,
        "\n\n{} completed · {} nonzero · {} setup failures · {} timeouts\nCompute {} · occupied {} · peak {} parallel",
        a.completed,
        a.failed,
        a.setup_failures,
        a.timeouts,
        fleet_core::format_duration(a.compute_seconds),
        fleet_core::format_duration(a.busy_seconds),
        a.peak_parallel
    )?;
    write!(
        text,
        "\n{} of {} launches accepted · {} waited · {} bytes retrieved",
        a.accepted, a.attempts, a.waited, a.downloaded_bytes
    )?;
    if a.capacity_minutes > 0 {
        write!(
            text,
            "\nIdle and full on different workers in {} of {} observed minutes",
            a.idle_and_full_minutes, a.capacity_minutes
        )?;
    }
    for (name, n) in a.outcomes.iter().chain(&a.pressures) {
        write!(text, "\n  {name} × {n}")?;
    }
    if !a.agents.is_empty() {
        text.push_str("\n\nAGENT   JOBS   NONZERO   COMPUTE   ACCEPTED/ATTEMPTS");
        for agent in &a.agents {
            write!(
                text,
                "\n{}   {}   {}   {}   {}/{}",
                agent.name,
                agent.jobs,
                agent.failed,
                fleet_core::format_duration(agent.seconds),
                agent.accepted,
                agent.attempts
            )?;
        }
    }
    text.push_str("\n\nPHASE   SAMPLES   AVG (ms)   P95 (ms)");
    for (name, p) in [
        ("select", &a.select),
        ("wait", &a.wait),
        ("sync", &a.sync),
        ("submit", &a.submit),
        ("remote (incl. setup)", &a.remote),
        ("  setup", &a.setup),
        ("pull", &a.pull),
    ] {
        if let (Some(avg), Some(p95)) = (p.avg_ms, p.p95_ms) {
            write!(text, "\n{name}   {}   {avg:.0}   {p95}", p.count)?;
        }
    }
    Ok(())
}

fn show_job(c: &Client<'_>, out: Writer<'_>, job: JobTiming) -> Result<u8> {
    let v = |n: Option<u64>| n.map_or_else(|| "-".into(), |x| x.to_string());
    let mut text = format!(
        "{} · {} · {}\nSelect {} ms · wait {} ms · sync {} ms · submit {} ms\nRemote {} s (incl. setup {} s) · pull {} ms · {} bytes",
        job.host,
        job.job_id,
        job.caller.as_deref().unwrap_or("unknown"),
        v(job.select_ms),
        v(job.wait_ms),
        v(job.sync_ms),
        v(job.submit_ms),
        v(job.duration_s),
        v(job.setup_s),
        v(job.pull_ms),
        v(job.bytes)
    );
    if let Some(rc) = job.exit_code {
        write!(text, "\nExit {rc}")?;
    }
    let mut json = serde_json::to_value(&job)?;
    json["ok"] = true.into();
    if let Some(&local) = c.a.get_one::<u64>("local-seconds") {
        ensure!(
            job.exit_code == Some(0),
            "Compare only a successful completed job"
        );
        let remote = job.duration_s.context("Missing remote runtime")?;
        let delta = i128::from(local) - i128::from(remote);
        json["local_seconds"] = local.into();
        json["execution_delta_s"] = serde_json::to_value(delta)?;
        write!(
            text,
            "\nLocal {local} s · local minus remote {delta:+} s (execution only, excludes waiting and transfers)"
        )?;
    }
    c.emit(out, &json, text)?;
    Ok(0)
}

pub(crate) fn observe_result(
    c: &Client<'_>,
    h: &fleet_core::HostConfig,
    data: &serde_json::Value,
    pull: Option<(std::time::Duration, u64)>,
) {
    use serde::Deserialize;
    if let Some(ep) = c.endpoint()
        && let Ok(job) = fleet_core::HistoryJob::deserialize(data)
        && !job.id.is_empty()
        && let Err(err) = ep.record_result(h, &job, pull)
    {
        eprintln!("Fleet statistics: {err}");
    }
}
