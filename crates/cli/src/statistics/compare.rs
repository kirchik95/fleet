//! Both reports use the same local snapshot and worker selection.
use super::*;
use fleet_core::monitor::daemon::statistics::Report;
use std::collections::BTreeSet;

pub(super) fn show(
    c: &Client<'_>,
    out: Writer<'_>,
    previous: Report,
    current: Report,
) -> Result<u8> {
    if c.json {
        let exits = [&previous, &current].map(|r| exits::Exits::from_workers(&r.workers));
        let mut data = serde_json::json!({"ok":true, "previous":previous, "current":current});
        for (period, exits) in ["previous", "current"].into_iter().zip(&exits) {
            exits.attach(&mut data[period]["analytics"])?;
        }
        writeln!(out, "{data}")?;
        return Ok(0);
    }
    write_summary(out, &previous, &current)?;
    Ok(0)
}

pub(super) fn write_summary(out: Writer<'_>, previous: &Report, current: &Report) -> Result<()> {
    let days = current.days;
    writeln!(
        out,
        "Consecutive {days}-day periods · local observations only"
    )?;
    writeln!(out, "{:<37} {:>12} {:>12}", "METRIC", "PREVIOUS", "CURRENT")?;
    let mut row = |metric: &str, a: String, b: String| -> Result<()> {
        writeln!(out, "{metric:<37} {a:>12} {b:>12}")?;
        Ok(())
    };
    let (a, b) = (&previous.analytics, &current.analytics);
    let wait = |ms: Option<f64>| ms.map_or_else(|| "-".into(), |v| format!("{:.2}s", v / 1000.));
    row(
        "Launch attempts",
        a.attempts.to_string(),
        b.attempts.to_string(),
    )?;
    row(
        "Observed --join attachments",
        a.joined_requests.to_string(),
        b.joined_requests.to_string(),
    )?;
    if a.offload.is_some() || b.offload.is_some() {
        let pair = [a.offload.as_ref(), b.offload.as_ref()];
        let [before, after] = pair.map(|v| v.map_or_else(|| "-".into(), |s| s.jobs.to_string()));
        row("Successful synced jobs", before, after)?;
        for (label, [before, after]) in [
            ("Mean wait · synced", pair.map(|v| v.map(|s| s.avg_wait_ms))),
            ("Mean sync · synced", pair.map(|v| v.map(|s| s.avg_sync_ms))),
            (
                "Mean execution · synced",
                pair.map(|v| v.map(|s| s.avg_remote_ms)),
            ),
        ] {
            row(label, wait(before), wait(after))?;
        }
    }
    row(
        "Launches that waited",
        a.waited.to_string(),
        b.waited.to_string(),
    )?;
    let share = |v: &Analytics| {
        if v.attempts == 0 {
            "-".to_string()
        } else {
            format!("{:.1}%", 100. * v.waited as f64 / v.attempts as f64)
        }
    };
    row("Share with a wait", share(a), share(b))?;
    let total_wait = |v: &Analytics| {
        wait((v.attempts > 0).then(|| v.pressure_wait_ms.values().map(|&m| m as f64).sum()))
    };
    row("Total wait", total_wait(a), total_wait(b))?;
    row(
        "Mean wait per attempt",
        wait(a.wait.avg_ms),
        wait(b.wait.avg_ms),
    )?;
    row(
        "Wait P95",
        wait(a.wait.p95_ms.map(|n| n as f64)),
        wait(b.wait.p95_ms.map(|n| n as f64)),
    )?;
    row(
        "Peak parallel jobs",
        a.peak_parallel.to_string(),
        b.peak_parallel.to_string(),
    )?;
    row(
        "Completed jobs",
        a.completed.to_string(),
        b.completed.to_string(),
    )?;
    let choice = |v: &Analytics, pick: fn((u64, u64)) -> u64| {
        if v.host_choices.is_empty() {
            "-".to_owned()
        } else {
            pick(choice_totals(v)).to_string()
        }
    };
    row(
        "Accepted · automatic choice",
        choice(a, |t| t.0),
        choice(b, |t| t.0),
    )?;
    row(
        "Accepted · named worker",
        choice(a, |t| t.1),
        choice(b, |t| t.1),
    )?;
    let display = |n: Option<u64>| n.map_or_else(|| "-".into(), |v| v.to_string());
    if a.forecast_accuracy.is_some() || b.forecast_accuracy.is_some() {
        let accuracy = [a.forecast_accuracy, b.forecast_accuracy];
        for (label, [before, after]) in [
            (
                "Forecast accuracy · samples",
                accuracy.map(|f| f.map(|v| v.samples)),
            ),
            (
                "Forecasts within range (±1 s)",
                accuracy.map(|f| f.map(|v| v.within_range)),
            ),
            (
                "Median absolute forecast error (ms)",
                accuracy.map(|f| f.map(|v| v.median_abs_error_ms)),
            ),
            (
                "Large forecast errors",
                accuracy.map(|f| f.map(|v| v.large_errors)),
            ),
        ] {
            row(label, display(before), display(after))?;
        }
    }
    if a.pick_comparison.is_some() || b.pick_comparison.is_some() {
        let pairs = [a.pick_comparison, b.pick_comparison];
        for (label, [before, after]) in [
            (
                "Observed Auto/recommended pairs",
                pairs.map(|p| p.map(|x| x.samples)),
            ),
            (
                "Auto faster by over 1 s",
                pairs.map(|p| p.map(|x| x.auto_faster)),
            ),
            (
                "Recommended faster by over 1 s",
                pairs.map(|p| p.map(|x| x.recommended_faster)),
            ),
        ] {
            row(label, display(before), display(after))?;
        }
        let [before, after] =
            pairs.map(|p| p.map_or_else(|| "-".into(), |v| format!("{:+}", v.median_delta_ms)));
        row("Median Auto minus recommended (ms)", before, after)?;
    }
    row("Nonzero exits", a.failed.to_string(), b.failed.to_string())?;
    let exits = [previous, current].map(|r| exits::Exits::from_workers(&r.workers));
    for ((name, before), (_, after)) in exits[0]
        .groups
        .rows()
        .into_iter()
        .zip(exits[1].groups.rows())
    {
        if before + after > 0 {
            row(
                &format!("Nonzero · {name}"),
                before.to_string(),
                after.to_string(),
            )?;
        }
    }
    row(
        "Observed minutes",
        a.capacity_minutes.to_string(),
        b.capacity_minutes.to_string(),
    )?;
    row(
        "Known reservation status",
        a.reservation_samples.to_string(),
        b.reservation_samples.to_string(),
    )?;
    for kind in ["exclusive", "resource"] {
        let runtime = |v: &Analytics| {
            if v.reservation_samples == 0 {
                return "-".to_owned();
            }
            let seconds = v
                .reservations
                .iter()
                .filter(|g| g.kind == kind)
                .map(|g| g.seconds)
                .sum();
            fleet_core::format_duration(seconds)
        };
        row(
            &format!("Job time · {}", reservation_label(kind)),
            runtime(a),
            runtime(b),
        )?;
    }
    for reason in a
        .pressures
        .keys()
        .chain(b.pressures.keys())
        .collect::<BTreeSet<_>>()
    {
        let label = pressure_label(reason);
        let total = |v: &Analytics| wait(v.pressure_wait_ms.get(reason).map(|&n| n as f64));
        row(&format!("Wait · {label}"), total(a), total(b))?;
    }
    for name in previous
        .workers
        .iter()
        .chain(&current.workers)
        .map(|w| &w.name)
        .collect::<BTreeSet<_>>()
    {
        let cpu = |r: &Report| {
            r.workers
                .iter()
                .find(|w| &w.name == name)
                .and_then(|w| w.cpu)
                .map_or_else(|| "-".into(), |n| format!("{n:.1}%"))
        };
        row(&format!("CPU · {name}"), cpu(previous), cpu(current))?;
    }
    writeln!(
        out,
        "Wait grouped by last obstacle. A dash means no sample."
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fleet_core::monitor::daemon::statistics::ForecastAccuracy;

    #[test]
    fn forecast_accuracy_distinguishes_missing_periods_from_zero_errors() {
        let summary = |a: &Report, b: &Report| {
            let mut out = Vec::new();
            write_summary(&mut out, a, b).unwrap();
            String::from_utf8(out)
                .unwrap()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        };
        let empty = Report::default();
        let mut observed = Report::default();
        observed.analytics.forecast_accuracy = Some(ForecastAccuracy {
            samples: 8,
            within_range: 6,
            median_abs_error_ms: 1_240,
            large_errors: 0,
        });
        assert!(!summary(&empty, &empty).to_lowercase().contains("forecast"));
        let current = summary(&empty, &observed);
        assert!(current.contains("Forecast accuracy · samples - 8"));
        assert!(current.contains("Forecasts within range (±1 s) - 6"));
        assert!(current.contains("Median absolute forecast error (ms) - 1240"));
        assert!(current.contains("Large forecast errors - 0"));
        assert!(summary(&observed, &empty).contains("Large forecast errors 0 -"));
    }
}
