//! Share the launch planner and its fresh dry-run selection, then stop there.
//! Never send a prediction through the job, sync, queue or statistics writers.
use super::{Plan, SelectionReport, choose};
use crate::client::{Client, Writer, value};
use anyhow::{Result, anyhow, ensure};
use clap::{Command, parser::ValueSource};
use fleet_core::{cli::Forecast, monitor::daemon::statistics::ForecastConfidence};
use serde_json::{Value, json};
use std::collections::HashSet;

const UNSUPPORTED: &[&str] = &[
    "join",
    "queue",
    "priority",
    "wait-lock",
    "force",
    "prefer-measured",
    "pull",
    "tail",
];

pub(crate) fn command(run: &Command) -> Command {
    let mut predict = run
        .clone()
        .name("predict")
        .about("Estimate total time for eligible workers without starting a job")
        .after_help("Uses the standard automatic choice. A faster estimate is advisory. No files are copied or resources reserved.")
        .mut_arg("host", |a| a.help("Only automatic selection is supported"))
        .mut_arg("cmd", |a| a.trailing_var_arg(false).last(true))
        .mut_arg("dry-run", |a| a.default_value("true").hide(true))
        .mut_arg("sync", |a| a.help("Project directory for selection and timing estimates"))
        .mut_arg("ref", |a| a.help("Git revision to use for the estimate"))
        .mut_arg("isolated", |a| a.help("Estimate a run with a separate project copy"))
        .mut_arg("keep", |a| a.help("Match runs that kept their project copy"))
        .mut_arg("cache", |a| a.help("Match runs with shared caches enabled"))
        .mut_arg("capture-changes", |a| a.help("Check support for capturing source changes"))
        .mut_arg("exclusive", |a| a.help("Require a worker with no active or starting jobs"))
        .mut_arg("lock", |a| a.help("Require an available resource on the worker (repeatable)"));
    for &name in UNSUPPORTED
        .iter()
        .chain(&["bg", "no-rex", "quiet", "caller", "label"])
    {
        predict = predict.mut_arg(name, |a| a.hide(true));
    }
    predict
}

pub(crate) async fn run(c: &mut Client<'_>, out: Writer<'_>) -> Result<u8> {
    // Validate the merged arguments, including the host supplied by a template.
    c.code = 2;
    ensure!(
        value(c.a, "host") == "auto",
        "Prediction requires --host auto"
    );
    for &name in UNSUPPORTED {
        ensure!(
            c.a.value_source(name) != Some(ValueSource::CommandLine),
            "fleet predict does not support --{name}"
        );
    }
    // Errors and profile spelling hints can quote commands, paths and environment values.
    let plan = Plan::build(c, false).await.map_err(|_| {
        anyhow!(
            "Cannot plan the prediction. Check the command, project settings and selection options"
        )
    })?;
    if let Some(copy) = &plan.copy {
        crate::transfer::destination(&copy.remote)
            .map_err(|_| anyhow!("Invalid project directory for sync"))?;
        if !copy.reference.is_empty() {
            crate::project::resolve(&copy.local, &copy.reference)
                .await
                .map_err(|_| anyhow!("Cannot resolve the requested Git revision"))?;
        }
    }
    c.stage = "select";
    c.code = 1;
    // The text and JSON renderers consume exactly the same selection report.
    let preview = Client {
        json: true,
        extra: Value::Null,
        ..*c
    };
    let mut report = SelectionReport::default();
    let choice = choose(
        &preview,
        &plan.req,
        &HashSet::new(),
        Some(&plan),
        false,
        None,
        &mut report,
    )
    .await;
    ensure!(
        report.details.candidates.iter().all(|row| {
            !row.host.contains(['/', '\\', '@', '\u{2028}', '\u{2029}'])
                && !row.host.chars().any(char::is_control)
        }),
        "Invalid worker name in the catalog"
    );
    // Only the structured, public subset is safe, including when no worker qualifies.
    if c.json {
        c.extra["pick_details"] = json!(report.details);
    }
    let (host, _, _) = choice.map_err(|_| {
        if report.details.candidates.is_empty() {
            anyhow!("Cannot read worker status. Check the catalog and connections")
        } else {
            anyhow!("No eligible worker for this prediction")
        }
    })?;
    if plan.mac_paths_on_linux(c.a, &host) {
        c.code = 2;
        c.stage = "validate";
        anyhow::bail!("macOS path on Linux. Use --allow-mac-paths to override");
    }
    if c.a.get_flag("capture-changes") {
        plan.check_capture(c, &host).await.map_err(|_| {
            anyhow!("--capture-changes requires a compatible fleet-agent on the selected worker")
        })?;
    }
    if c.json {
        let data = json!({
            "ok": true, "host": host.name,
            "pick_details": c.extra["pick_details"], "forecast": report.forecast
        });
        writeln!(out, "{data}")?;
    } else {
        render(out, &host.name, report.forecast.as_ref())?;
    }
    Ok(0)
}

fn time(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else {
        format!("{:.1} s", ms as f64 / 1000.)
    }
}

fn render(out: Writer<'_>, host: &str, forecast: Option<&Forecast>) -> Result<()> {
    writeln!(out, "Auto would choose {host}. No job started.")?;
    let Some(forecast) = forecast.filter(|f| {
        f.workers
            .iter()
            .any(|w| w.estimate.is_some() || w.statistics_unavailable || w.cache_state.is_some())
    }) else {
        writeln!(out, "No comparable run times available.")?;
        return Ok(());
    };
    for worker in &forecast.workers {
        let cache = worker.cache_hint(fleet_core::Language::En);
        let Some(t) = &worker.estimate else {
            let reason = if worker.statistics_unavailable {
                "local statistics unavailable"
            } else if worker.cache_state.is_some_and(|s| !s.known()) {
                "forecast unavailable"
            } else {
                "insufficient history"
            };
            write!(out, "  {}  {reason}", worker.host)?;
            if let Some(hint) = cache {
                write!(out, " · {hint}")?;
            }
            writeln!(out)?;
            continue;
        };
        let confidence = match t.confidence() {
            ForecastConfidence::Low => "low",
            ForecastConfidence::Medium => "medium",
            ForecastConfidence::High => "high",
        };
        writeln!(
            out,
            "  {}  {} total ({} to {}, {} runs) · {confidence} confidence",
            worker.host,
            time(t.total_ms),
            time(t.low_ms),
            time(t.high_ms),
            t.samples
        )?;
        write!(
            out,
            "    select {}, wait {}",
            time(t.select_ms),
            time(t.wait_ms)
        )?;
        if let Some(sync) = t.sync_ms {
            write!(out, ", copy {}", time(sync))?;
        }
        write!(
            out,
            ", submit {}, worker {}",
            time(t.submit_ms),
            time(t.worker_ms)
        )?;
        if let Some(setup) = t.setup_ms {
            write!(out, " (includes {} setup)", time(setup))?;
        }
        if let Some(hint) = cache {
            write!(out, " · {hint}")?;
        }
        writeln!(out)?;
    }
    if forecast.workers.iter().any(|w| w.estimate.is_some()) {
        writeln!(
            out,
            "Medium confidence requires at least 5 runs and high confidence requires at least 8. A wider range lowers confidence. Worker time is measured in whole seconds."
        )?;
    }
    if let (Some(other), Some(saving)) = (&forecast.recommended, forecast.savings_ms) {
        writeln!(
            out,
            "{other} could save {} compared with {host}.",
            time(saving)
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cache_observation_is_useful_even_before_the_first_estimate() {
        let report: Forecast = serde_json::from_value(json!({"workers":[
            {"host":"one", "cache_state":{"cargo":"present","images":"missing"}},
            {"host":"two", "cache_state":{"cargo":"unknown","images":"not_applicable"}},
            {"host":"three"}
        ]}))
        .unwrap();
        let mut output = Vec::new();
        render(&mut output, "one", Some(&report)).unwrap();
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains(
            "one  insufficient history · Cargo cache available · Some image markers missing"
        ));
        assert!(text.contains("two  forecast unavailable · Cargo cache status unknown"));
        assert!(text.contains("three  insufficient history\n"));
        assert!(!text.contains("confidence"));
        assert_eq!(
            report.workers[0]
                .cache_hint(fleet_core::Language::Ru)
                .as_deref(),
            Some("Кеш Cargo доступен · Не хватает меток образов")
        );
        assert!(
            report.workers[2]
                .cache_hint(fleet_core::Language::Ru)
                .is_none()
        );
    }

    #[test]
    fn a_partial_read_keeps_estimates_and_explains_each_missing_worker() {
        let report = serde_json::from_value(json!({
            "workers":[
                {"host":"one","estimate":null,"statistics_unavailable":true},
                {"host":"two","estimate":null},
                {"host":"three","estimate":{
                    "samples":4,"total_ms":1042,"select_ms":0,"wait_ms":0,
                    "sync_ms":null,"submit_ms":42,"worker_ms":1000,
                    "setup_ms":null,"low_ms":1040,"high_ms":1047
                }}
            ]
        }))
        .unwrap();
        let mut output = Vec::new();
        render(&mut output, "one", Some(&report)).unwrap();
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains("one  local statistics unavailable"));
        assert!(text.contains("two  insufficient history"));
        assert!(text.contains("three  1.0 s total"));
        assert_eq!(text.matches("· low confidence").count(), 1);
        assert!(text.contains("whole seconds"));
        assert!(!text.contains('%'));
    }

    #[test]
    fn text_and_json_describe_the_same_sample_without_trusting_an_input_label() {
        let mut report: Forecast = serde_json::from_value(json!({
            "workers":[{"host":"one","estimate":{
                "samples":3,"total_ms":60000,"select_ms":0,"wait_ms":0,"sync_ms":null,
                "submit_ms":0,"worker_ms":60000,"setup_ms":null,
                "low_ms":59000,"high_ms":61000,"confidence":"untrusted"
            }}]
        }))
        .unwrap();
        for (samples, label) in [(3, "low"), (5, "medium"), (8, "high")] {
            report.workers[0].estimate.as_mut().unwrap().samples = samples;
            let mut output = Vec::new();
            render(&mut output, "one", Some(&report)).unwrap();
            let text = String::from_utf8(output).unwrap();
            assert!(text.contains(&format!("· {label} confidence")));
            assert_eq!(json!(report)["workers"][0]["estimate"]["confidence"], label);
        }
    }
}
