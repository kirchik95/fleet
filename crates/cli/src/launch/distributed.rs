//! One explicit test target per worker. Select the entire set before uploading anything.
use super::{Assignment, Plan, Signals, cache_query, tracked};
use crate::{args, client::*, commands};
use anyhow::{Result, bail, ensure};
use clap::{Arg, ArgAction, ArgMatches, Command, value_parser};
use fleet_core::{monitor::Query, test_summary::TestSummary};
use serde_json::{Value, json};
use std::cell::Cell;
use std::collections::HashSet;
use std::ffi::OsString;
use std::future::poll_fn;
use std::task::Poll;
use tokio::sync::watch;

pub(crate) fn command(caller: String) -> Command {
    commands::selection(Command::new("test"))
        .about("Run each test target on a distinct worker in an isolated copy of this directory")
        .arg(
            Arg::new("target")
                .long("target")
                .required(true)
                .action(ArgAction::Append)
                .value_name("TARGET")
                .help("Append this single argument to COMMAND. Repeat for independent targets"),
        )
        .arg(
            Arg::new("timeout")
                .long("timeout")
                .value_parser(value_parser!(u64))
                .help("Time limit per job in seconds"),
        )
        .arg(
            Arg::new("dry-run")
                .long("dry-run")
                .action(ArgAction::SetTrue)
                .help("Preview all assignments and copies without starting jobs"),
        )
        .arg(
            Arg::new("bg")
                .long("bg")
                .action(ArgAction::SetTrue)
                .help("Return the launch report with job IDs without waiting for test results"),
        )
        .arg(
            Arg::new("pull")
                .long("pull")
                .num_args(0..=1)
                .default_missing_value("fleet-out")
                .value_name("DIR")
                .help("Download each job's verified artifacts under DIR (foreground only)"),
        )
        .arg(
            Arg::new("caller")
                .long("caller")
                .default_value(caller)
                .hide_default_value(true)
                .help("Caller recorded for all targets"),
        )
        .arg(
            Arg::new("cmd")
                .last(true)
                .num_args(1..)
                .required(true)
                .value_name("COMMAND")
                .help("Executable and arguments, e.g. --target a --target b -- cargo test --test"),
        )
}

// Use the ordinary run parser for quoting, profile defaults, setup and transport options.
fn invocation(c: &Client<'_>, target: &str) -> Result<ArgMatches> {
    let mut argv: Vec<OsString> = [
        "fleet",
        "--json",
        "run",
        "--sync=.",
        "--isolated",
        "--no-rex",
    ]
    .map(OsString::from)
    .into();
    for key in ["config", "ssh", "state-dir", "rsync-bin"] {
        if let Some(path) = c.path(key) {
            argv.push(format!("--{key}").into());
            argv.push(path.into());
        }
    }
    for key in ["session", "caller", "need", "group", "fallback-group"] {
        for v in args::strings(c.a, key) {
            argv.push(format!("--{key}={v}").into());
        }
    }
    for key in ["bg", "dry-run", "exclusive", "fast-single"] {
        if c.a.get_flag(key) {
            argv.push(format!("--{key}").into());
        }
    }
    if let Some(limit) = c.a.get_one::<u64>("timeout") {
        argv.push(format!("--timeout={limit}").into());
    }
    let ram = c.a.get_one::<f64>("min-ram-gb").unwrap();
    argv.push(format!("--min-ram-gb={ram}").into());
    argv.push(format!("--label=test {}", super::slug(target, 48)).into());
    argv.push("--".into());
    argv.extend(args::strings(c.a, "cmd").into_iter().map(OsString::from));
    argv.push(target.into());
    Ok(args::command().try_get_matches_from(argv)?)
}

fn client<'a>(c: &'a Client<'_>, invocation: &'a ArgMatches) -> Client<'a> {
    Client {
        a: invocation.subcommand().unwrap().1,
        mode: c.mode,
        monitor: c.monitor,
        json: true,
        stage: "validate",
        code: 1,
        extra: json!({}),
    }
}

async fn workers(c: &Client<'_>, plans: &[Plan]) -> Result<Vec<Assignment>> {
    let first = &plans[0];
    let catalog = c.monitor.hosts()?;
    let candidates: Vec<_> = catalog
        .iter()
        .filter(|m| first.req.catalog_rejection(&m.config).is_none())
        .filter(|m| catalog.iter().filter(|w| w.matches(&m.config.name)).count() == 1)
        .map(|m| &m.config)
        .collect();
    ensure!(
        candidates.len() >= plans.len(),
        "Need {} distinct eligible workers, found {} in the catalog. No jobs started",
        plans.len(),
        candidates.len()
    );
    // Targets share a source and profile. Observe cache availability in the
    // same snapshot as the admission checks, before any target starts syncing.
    let (probe, query) = cache_query(plans).await;
    let readings = c
        .monitor
        .snapshot_for_launch(
            Query {
                project_dir: first.req.project_dir.clone(),
                groups: first.req.groups.clone(),
                skip_docker: true,
                ..query
            },
            &candidates,
        )
        .await?;
    let mut used = HashSet::new();
    let mut workers = Vec::new();
    for plan in plans {
        let winner = plan
            .req
            .pick(
                readings
                    .iter()
                    .map(|r| &r.host)
                    .filter(|h| !used.contains(&h.ssh)),
            )
            .map_err(|why| {
                anyhow::anyhow!(
                    "Need {} distinct eligible workers, found {} ({why}). No jobs started",
                    plans.len(),
                    workers.len()
                )
            })?;
        let worker = c.host(&winner.name)?;
        ensure!(
            worker.ssh == winner.ssh && plan.req.catalog_rejection(&worker).is_none(),
            "Worker settings changed during test selection"
        );
        ensure!(
            worker.os != "linux"
                || !(plan.command.contains("/Users/") || plan.cwd.starts_with("/Users/")),
            "macOS path on Linux. No jobs started"
        );
        used.insert(worker.ssh.clone());
        workers.push(Assignment {
            host: worker,
            cache: probe.selected(readings.iter().find(|r| std::ptr::eq(&r.host, winner))),
        });
    }
    Ok(workers)
}

// Drop an interrupted copy or preflight immediately. Once the submission SSH
// process has started, keep the future alive to recover the job ID. Only
// foreground launches enter follow(), where SIGINT requests a stop.
pub(super) struct Target {
    stop: watch::Receiver<u8>,
    submitted: Cell<bool>,
}

impl Target {
    pub(super) fn new(stop: watch::Receiver<u8>) -> Self {
        Self {
            stop,
            submitted: Cell::new(false),
        }
    }

    pub(super) fn submitted(&self) -> bool {
        self.submitted.get()
    }

    pub(super) fn before_retry(&self) -> Option<u8> {
        self.submitted.set(false);
        let code = *self.stop.borrow();
        (code != 0).then_some(code)
    }

    pub(super) fn begin_submission(&self) {
        self.submitted.set(true);
    }

    pub(super) async fn interrupted(&self) -> u8 {
        let mut stop = self.stop.clone();
        if *stop.borrow() == 0 {
            // The sender outlives every target and only publishes the first signal.
            let _ = stop.changed().await;
        }
        *stop.borrow()
    }
}

async fn execute(
    c: &Client<'_>,
    args: ArgMatches,
    plan: Plan,
    assignment: &Assignment,
    target: String,
    stop: watch::Receiver<u8>,
) -> (u8, Value) {
    let mut job = client(c, &args);
    let mut buf = Vec::new();
    let control = Target::new(stop);
    let result = {
        let launch = tracked(&mut job, &mut buf, Some((plan, assignment)), Some(&control));
        tokio::pin!(launch);
        tokio::select! {
            biased;
            code = control.interrupted() => {
                if control.submitted() {
                    launch.await
                } else {
                    Ok(code)
                }
            },
            result = &mut launch => result,
        }
    };
    let (code, mut row) = match result {
        Ok(rc) if !buf.is_empty() => match serde_json::from_slice::<Value>(&buf) {
            Ok(data) => (rc, data),
            Err(e) => {
                job.extra["error"] = e.to_string().into();
                (1, job.extra.take())
            }
        },
        Ok(rc) => {
            let reason = if control.submitted() {
                "Interrupted while waiting for target"
            } else {
                "Interrupted before submission"
            };
            job.extra["stage"] = job.stage.into();
            job.extra["error"] = reason.into();
            (rc.max(1), job.extra.take())
        }
        Err(e) => (job.code, job.failure(&e)),
    };
    row["target"] = target.into();
    row["host"] = json!(assignment.host.name);
    row["ok"] = (code == 0).into();
    row["code"] = code.into();
    (code, row)
}

// A fast target must not download files into a source tree that is still being synced.
async fn pull(c: &Client<'_>, hosts: &[Assignment], rows: &mut [(u8, Value)], dest: &str) {
    for (h, (code, row)) in hosts.iter().zip(rows) {
        if row["status"] != "finished" {
            continue;
        }
        let Some(id) = row["job_id"].as_str() else {
            continue;
        };
        match crate::transfer::pull(c, &h.host, id, dest, 500, false).await {
            Ok(data) => row["pulled"] = data["dest"].clone(),
            Err(e) => {
                *code = (*code).max(1);
                row["ok"] = false.into();
                row["code"] = (*code).into();
                row["error"] = format!("Artifact download failed: {e:#}").into();
                row["stage"] = "pull".into();
            }
        }
    }
}

// Launch futures borrow the current monitor and use non-Send output writers.
// Poll them together on the CLI runtime and preserve input order even on failure.
async fn collect<F: Future<Output = (u8, Value)>>(
    tasks: impl Iterator<Item = F>,
) -> Vec<(u8, Value)> {
    let mut pending = tasks.map(Box::pin).collect::<Vec<_>>();
    let mut rows = vec![None; pending.len()];
    poll_fn(|cx| {
        let mut complete = true;
        for (future, slot) in pending.iter_mut().zip(&mut rows) {
            if slot.is_none() {
                match future.as_mut().poll(cx) {
                    Poll::Ready(value) => *slot = Some(value),
                    Poll::Pending => complete = false,
                }
            }
        }
        if complete {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
    rows.into_iter().flatten().collect()
}

fn totals(rows: &[(u8, Value)]) -> Option<TestSummary> {
    let mut total = TestSummary::default();
    for (_, row) in rows {
        let tests: TestSummary = serde_json::from_value(row.get("tests")?.clone()).ok()?;
        if total.framework.is_empty() {
            total.framework = tests.framework;
        } else if total.framework != tests.framework {
            total.framework = "mixed".into();
        }
        total.passed = total.passed.checked_add(tests.passed)?;
        total.failed = total.failed.checked_add(tests.failed)?;
        total.skipped = total.skipped.checked_add(tests.skipped)?;
        total.measured = total.measured.checked_add(tests.measured)?;
        total.filtered_out = total.filtered_out.checked_add(tests.filtered_out)?;
        total
            .failures
            .extend(tests.failures.into_iter().take(20 - total.failures.len()));
    }
    total.no_tests = total.passed == 0 && total.failed == 0 && total.measured == 0;
    Some(total)
}

pub(crate) async fn run(c: &mut Client<'_>, out: Writer<'_>) -> Result<u8> {
    c.code = 2;
    let background = c.a.get_flag("bg");
    if background {
        c.extra["bg"] = true.into();
        ensure!(!c.a.contains_id("pull"), "--pull requires foreground mode");
    }
    let targets = args::strings(c.a, "target");
    let mut seen = HashSet::new();
    for target in &targets {
        ensure!(
            !target.trim().is_empty() && !target.chars().any(char::is_control),
            "Empty or invalid --target"
        );
        ensure!(seen.insert(target), "Duplicate --target {target}");
    }
    let mut signals = Signals::new()?;
    let prepare = async {
        let mut invocations = Vec::new();
        let mut plans = Vec::new();
        for target in &targets {
            let args = invocation(c, target)?;
            let plan = Plan::new(&client(c, &args)).await?;
            ensure!(
                !plan.cwd.starts_with(['/', '~', '$']) && !plan.cwd.split('/').any(|p| p == ".."),
                "fleet test requires a working directory inside the isolated copy"
            );
            plans.push(plan);
            invocations.push(args);
        }
        c.code = 1;
        c.stage = "select";
        let hosts = workers(c, &plans).await?;
        Ok::<_, anyhow::Error>((invocations, plans, hosts))
    };
    let (invocations, plans, hosts) = tokio::select! {
        biased;
        code = signals.recv() => {
            c.code = code;
            bail!("Interrupted before submission");
        },
        prepared = prepare => prepared?,
    };
    let parent = &*c;
    let (cancel, stop) = watch::channel(0u8);
    let tasks = targets
        .into_iter()
        .zip(invocations)
        .zip(plans)
        .zip(&hosts)
        .map(|(((target, args), plan), h)| execute(parent, args, plan, h, target, stop.clone()));
    let mut interrupted = None;
    let mut rows = {
        let batch = collect(tasks);
        tokio::pin!(batch);
        tokio::select! {
            biased;
            code = signals.recv() => {
                interrupted = Some(code);
                let _ = cancel.send(code);
                batch.await
            },
            rows = &mut batch => rows,
        }
    };
    if interrupted.is_none()
        && let Some(dest) = c.a.get_one::<String>("pull")
    {
        tokio::select! {
            biased;
            code = signals.recv() => interrupted = Some(code),
            () = pull(c, &hosts, &mut rows, dest) => {},
        }
    }
    let code = interrupted
        .or_else(|| rows.iter().map(|(rc, _)| *rc).find(|rc| *rc != 0))
        .unwrap_or(0);
    let summary = if background { None } else { totals(&rows) };
    if c.json {
        let mut result =
            json!({"ok":code == 0, "targets":rows.iter().map(|(_, row)| row).collect::<Vec<_>>()});
        if background {
            result["bg"] = true.into();
        }
        if let Some(code) = interrupted {
            result["interrupted"] = true.into();
            result["code"] = code.into();
        }
        if c.a.get_flag("dry-run") {
            result["dry_run"] = true.into();
        }
        if let Some(summary) = summary {
            result["tests"] = json!(summary);
        }
        writeln!(out, "{result}")?;
    } else {
        let code_label = if background { "launch" } else { "exit" };
        for (rc, row) in &rows {
            let item = |key: &str| row[key].as_str().unwrap_or("-");
            if row["dry_run"] == true {
                writeln!(
                    out,
                    "{}  {}  dry run  {}",
                    item("target"),
                    item("host"),
                    item("cmd")
                )?;
                continue;
            }
            writeln!(
                out,
                "{}  {}  {}  {code_label}={rc}",
                item("target"),
                item("host"),
                item("job_id")
            )?;
            if let Some(error) = row["error"].as_str() {
                writeln!(out, "  {error}")?;
                crate::jobs::explain(row);
            } else if *rc != 0 {
                writeln!(out, "  {}", item("tail"))?;
            }
        }
        if let Some(s) = summary {
            writeln!(
                out,
                "{} passed, {} failed, {} skipped",
                s.passed, s.failed, s.skipped
            )?;
        }
    }
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_complete_non_overflowing_reports_contribute_to_the_combined_result() {
        let suite = |passed| {
            (
                0,
                json!({"tests": TestSummary {
                    framework: "cargo".into(),
                    passed,
                    no_tests: passed == 0,
                    ..TestSummary::default()
                }}),
            )
        };
        assert!(totals(&[suite(0), suite(0)]).unwrap().no_tests);
        let full = totals(&[suite(0), suite(3)]).unwrap();
        assert_eq!(full.passed, 3);
        assert!(!full.no_tests);
        assert!(totals(&[suite(3), (0, json!({"ok":true}))]).is_none());
        assert!(totals(&[suite(u64::MAX), suite(1)]).is_none());
    }
}
