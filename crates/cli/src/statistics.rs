use crate::client::{Client, Writer, value};
use anyhow::{Context, Result, ensure};
use fleet_core::monitor::daemon::statistics::{Analytics, JobTiming};
use std::fmt::Write;
mod compare;
mod exits;
mod scheduled;
pub(crate) use scheduled::monitor_reports;

pub async fn show(c: &Client<'_>, out: Writer<'_>) -> Result<u8> {
    let names =
        c.a.get_many::<String>("hosts")
            .into_iter()
            .flatten()
            .cloned()
            .collect::<Vec<_>>();
    let hosts = c.hosts(&names)?;
    let days = value(c.a, "days").parse()?;
    let ep = c.endpoint().context("Missing statistics directory")?;
    if c.a.get_flag("schedule") {
        ensure!(
            ep.status().await?.is_some(),
            "A running local monitor is required to save a future report"
        );
        return scheduled::schedule(c, out, &ep, days);
    }
    if c.a.get_flag("compare") {
        let (previous, current) = ep.compare_statistics(&hosts, days, names.is_empty())?;
        return compare::show(c, out, previous, current);
    }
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
        "Last {period} · observed Fleet jobs\nWORKER   JOBS   NONZERO   AVG   CPU   RAM   DISK   IDLE   STREAM (bytes)"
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
        summary.push_str("\n\nPROJECT   JOBS   NONZERO   AVG");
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
    let exits = exits::Exits::from_workers(&stats.workers);
    if !stats.workers.is_empty()
        || stats.analytics.attempts > 0
        || stats.analytics.pull.count > 0
        || stats.analytics.joined_requests > 0
    {
        describe(&mut summary, &stats.analytics, &exits)?;
    } else {
        summary.push_str("\nNo observations. Open Fleet Next Live or enable monitoring.")
    }
    let mut json = serde_json::to_value(stats)?;
    exits.attach(&mut json["analytics"])?;
    json["ok"] = true.into();
    c.emit(out, &json, summary)?;
    Ok(0)
}

fn choice_totals(a: &Analytics) -> (u64, u64) {
    a.host_choices
        .iter()
        .fold((0, 0), |(auto, named), h| (auto + h.auto, named + h.named))
}

fn pressure_label(reason: &str) -> &str {
    match reason {
        "slots" => "slots or reservation (legacy)",
        "slots_full" => "all slots in use",
        "exclusive" => "whole worker reservation",
        "resource" => "resource in use",
        key => key,
    }
}

fn reservation_label(scope: &str) -> &str {
    match scope {
        "exclusive" => "whole worker",
        "resource" => "named resources",
        key => key,
    }
}

fn describe(text: &mut String, a: &Analytics, exits: &exits::Exits) -> Result<()> {
    write!(
        text,
        "\n\n{} completed · {} nonzero · {} setup failures · {} timeouts",
        a.completed, a.failed, a.setup_failures, a.timeouts
    )?;
    exits.describe(text)?;
    write!(
        text,
        "\nCompute {} · occupied {} · peak {} parallel",
        fleet_core::format_duration(a.compute_seconds),
        fleet_core::format_duration(a.busy_seconds),
        a.peak_parallel
    )?;
    write!(
        text,
        "\n{} of {} launches accepted · {} waited · {} ms total wait · {} bytes retrieved",
        a.accepted,
        a.attempts,
        a.waited,
        a.pressure_wait_ms.values().sum::<u64>(),
        a.downloaded_bytes
    )?;
    write!(
        text,
        "\n{} observed --join attachments (separate from launches)",
        a.joined_requests
    )?;
    if let Some(s) = &a.offload {
        write!(
            text,
            "\n{} successful synced jobs · mean wait {:.0} ms · sync {:.0} ms · remote {:.0} ms",
            s.jobs, s.avg_wait_ms, s.avg_sync_ms, s.avg_remote_ms
        )?;
    }
    if let Some(f) = a.forecast_accuracy {
        write!(
            text,
            "\nForecast accuracy · {}/{} within range (±1 s) · median absolute error {} ms · {} large errors",
            f.within_range, f.samples, f.median_abs_error_ms, f.large_errors
        )?;
    }
    if let Some(p) = a.pick_comparison {
        write!(
            text,
            "\nObserved pairs {} · Auto faster {} · recommended faster {} · ties {} (within 1 s)\nMedian Auto minus recommended {:+} ms · excludes downloads · observed differences do not establish savings",
            p.samples,
            p.auto_faster,
            p.recommended_faster,
            p.samples - p.auto_faster - p.recommended_faster,
            p.median_delta_ms
        )?;
    }
    if a.completed > 0 {
        text.push_str("\nSavings require a comparable local measurement for one job (--job ID --local-seconds N).");
    }
    if a.capacity_minutes > 0 {
        write!(
            text,
            "\nOne worker idle, another at capacity or reserved in {} of {} observed minutes",
            a.idle_and_full_minutes, a.capacity_minutes
        )?;
    }
    for (name, n) in &a.outcomes {
        write!(text, "\n  {name} × {n}")?;
    }
    if !a.host_choices.is_empty() {
        let (auto, named) = choice_totals(a);
        write!(
            text,
            "\nWorker choice recorded for {} of {} accepted launches: {auto} automatic · {named} named",
            auto + named,
            a.accepted
        )?;
        for host in &a.host_choices {
            write!(
                text,
                "\n  {}   automatic × {} · named × {}",
                host.name, host.auto, host.named
            )?;
        }
    }
    if !a.pressures.is_empty() {
        text.push_str("\n\nLAST CONSTRAINT   ATTEMPTS   TOTAL WAIT (ms)");
        for (reason, count) in &a.pressures {
            let wait = a
                .pressure_wait_ms
                .get(reason)
                .map_or_else(|| "-".into(), u64::to_string);
            write!(text, "\n{}   {count}   {wait}", pressure_label(reason))?;
        }
        text.push_str("\nEach attempt's full wait counts toward its last constraint.");
    }
    if a.completed > 0 {
        write!(
            text,
            "\n\nReservation data for {} of {} completed jobs",
            a.reservation_samples, a.completed
        )?;
        if !a.reservations.is_empty() {
            text.push_str("\nAGENT   RESERVED   JOBS   TOTAL RUNTIME");
            for entry in &a.reservations {
                write!(
                    text,
                    "\n{}   {}   {}   {}",
                    entry.caller,
                    reservation_label(&entry.kind),
                    entry.jobs,
                    fleet_core::format_duration(entry.seconds)
                )?;
            }
        } else if a.reservation_samples > 0 {
            text.push_str("\nNo reservations recorded.");
        }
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
    if let Some(reason) = &job.pressure {
        write!(text, "\nLast constraint · {}", pressure_label(reason))?;
    }
    if job.duration_s.is_some() {
        write!(
            text,
            "\nReservation · {}",
            job.reservation
                .as_deref()
                .map_or("unknown", reservation_label)
        )?;
    }
    if let Some(rc) = job.exit_code {
        write!(text, "\nExit {rc}")?;
    }
    write!(
        text,
        "\nObserved --join attachments · {}",
        job.joined_requests
    )?;
    if let Some(ms) = job.observed_total_ms {
        let scope = if job.pull_ms.is_some() {
            "includes first verified pull"
        } else {
            "through execution, no pull recorded"
        };
        write!(text, "\nObserved phase sum {ms} ms ({scope})")?;
    }
    if let Some(result) = &job.forecast_result {
        write!(
            text,
            "\nForecast {} ms · actual phase sum {} ms · actual minus forecast {:+} ms ({:+.1}%)\nWorker time includes setup. Download excluded.",
            result.estimate.total_ms, result.actual_ms, result.delta_ms, result.delta_pct,
        )?;
        if let Some(overrun) = result.largest_overrun {
            use fleet_core::monitor::daemon::statistics::ForecastPhase;
            let phase = match overrun.phase {
                ForecastPhase::Select => "Worker selection",
                ForecastPhase::Wait => "Wait",
                ForecastPhase::Sync => "Sync",
                ForecastPhase::Submit => "Submission",
                ForecastPhase::Worker => "Time on worker",
            };
            write!(text, "\nLargest overrun · {phase} +{} ms", overrun.delta_ms)?;
        }
    }
    let mut json = serde_json::to_value(&job)?;
    json["ok"] = true.into();
    json["estimated_savings_ms"] = serde_json::Value::Null;
    if let Some(&local) = c.a.get_one::<u64>("local-seconds") {
        ensure!(job.successful(), "Compare only a successful completed job");
        let comparison = job.compare_local(local).context("Missing remote runtime")?;
        let delta = comparison.execution_delta_s;
        json["local_seconds"] = local.into();
        json["execution_delta_s"] = serde_json::to_value(delta)?;
        write!(
            text,
            "\nLocal {local} s · local minus remote {delta:+} s (execution only, excludes waiting and transfers)"
        )?;
        if let Some(saved) = comparison.estimated_savings_ms {
            json["estimated_savings_ms"] = saved.into();
            write!(
                text,
                "\nEstimated savings {saved:+} ms (local minus observed phase sum)"
            )?;
        } else {
            text.push_str("\nSavings unavailable. Need one complete, comparable synced run.");
        }
    } else {
        text.push_str(
            "\nSavings unavailable without a comparable local measurement (--local-seconds N).",
        );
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

#[cfg(test)]
mod tests {
    use super::{Analytics, describe, exits::Exits};
    use fleet_core::monitor::daemon::statistics::{ForecastAccuracy, HostChoice, Reservation};

    #[test]
    fn text_report_only_shows_forecast_accuracy_for_matched_jobs() {
        let mut report = Analytics::default();
        let mut text = String::new();
        describe(&mut text, &report, &Exits::default()).unwrap();
        assert!(!text.contains("Forecast accuracy"));
        report.forecast_accuracy = Some(ForecastAccuracy {
            samples: 8,
            median_abs_error_ms: 1_240,
            within_range: 6,
            large_errors: 2,
        });
        text.clear();
        describe(&mut text, &report, &Exits::default()).unwrap();
        assert!(text.contains("Forecast accuracy · 6/8 within range (±1 s) · median absolute error 1240 ms · 2 large errors"));
    }

    #[test]
    fn text_report_distinguishes_legacy_constraints_and_missing_reservations() {
        let report = Analytics {
            attempts: 4,
            waited: 3,
            completed: 3,
            pressures: [
                ("slots".into(), 1),
                ("slots_full".into(), 1),
                ("resource".into(), 1),
                ("exclusive".into(), 1),
            ]
            .into(),
            pressure_wait_ms: [
                ("slots".into(), 0),
                ("slots_full".into(), 1000),
                ("resource".into(), 2000),
                ("exclusive".into(), 3000),
            ]
            .into(),
            reservation_samples: 2,
            reservations: vec![Reservation {
                caller: "codex".into(),
                kind: "resource".into(),
                jobs: 1,
                seconds: 62,
            }],
            ..Default::default()
        };
        let mut text = String::new();
        describe(&mut text, &report, &Exits::default()).unwrap();
        assert!(text.contains("3 completed · 0 nonzero · 0 setup failures · 0 timeouts\nCompute"));
        assert!(text.contains("6000 ms total wait"));
        assert!(text.contains("slots or reservation (legacy)   1   0"));
        assert!(text.contains("all slots in use   1   1000"));
        assert!(text.contains("resource in use   1   2000"));
        assert!(text.contains("whole worker reservation   1   3000"));
        assert!(text.contains("Reservation data for 2 of 3 completed jobs"));
        assert!(text.contains("codex   named resources   1   1m 02s"));
    }

    #[test]
    fn text_report_shows_who_picked_each_worker_only_when_recorded() {
        let mut report = Analytics {
            accepted: 9,
            ..Default::default()
        };
        let mut text = String::new();
        describe(&mut text, &report, &Exits::default()).unwrap();
        assert!(!text.contains("Worker choice"));
        report.host_choices = vec![
            HostChoice {
                name: "linux".into(),
                auto: 2,
                named: 4,
            },
            HostChoice {
                name: "mac".into(),
                auto: 1,
                named: 0,
            },
        ];
        text.clear();
        describe(&mut text, &report, &Exits::default()).unwrap();
        assert!(text.contains(
            "Worker choice recorded for 7 of 9 accepted launches: 3 automatic · 4 named\n  \
             linux   automatic × 2 · named × 4\n  mac   automatic × 1 · named × 0"
        ));
    }
}
