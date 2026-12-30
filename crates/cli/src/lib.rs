//! Fleet Next uses the same monitor and resource selection as the desktop app.
mod agent;
mod args;
mod audit;
mod autostart;
mod buildinfo;
mod client;
mod commands;
mod compat;
mod daemon;
mod dashboard;
mod demo;
mod diagnostics;
mod exclusions;
mod forward;
mod hosts;
mod jobs;
mod launch;
mod mcp;
mod policy;
mod project;
mod queue;
mod render;
mod skill;
mod stage;
mod statistics;
mod storage;
mod templates;
mod toolchain;
mod transfer;
mod update;
mod watch;

use anyhow::Result;
use clap::ArgMatches;
use fleet_core::monitor::{
    Contest, Monitor, Query, Reading, Requirements, daemon::Endpoint, selection_reason, timestamp,
};
use serde_json::{Value, json};
use std::io::{self, Write};
use std::process::ExitCode;

fn error(output: &mut dyn Write, as_json: bool, message: &str, code: u8) -> Result<u8> {
    if as_json {
        writeln!(output, "{}", json!({"ok":false,"error":message}))?;
    } else {
        eprintln!("fleet: {message}");
    }
    Ok(code)
}

fn broken_pipe(error: &anyhow::Error) -> bool {
    error.chain().any(|e| {
        e.downcast_ref::<io::Error>()
            .is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe)
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Preview,
    Fleet,
}

#[tokio::main(flavor = "current_thread")]
pub async fn start(mode: Mode) -> ExitCode {
    let args = args::parse(mode);
    let as_json = args.get_flag("json");
    let mut output = io::stdout().lock();
    let result = run(mode, &args, &mut output).await;
    let code = match result {
        Ok(code) => code,
        Err(e) if broken_pipe(&e) => 141,
        Err(e) => error(&mut output, as_json, &format!("{e:#}"), 1).unwrap_or(141),
    };
    ExitCode::from(code)
}

async fn run(mode: Mode, args: &ArgMatches, output: &mut impl Write) -> Result<u8> {
    let as_json = args.get_flag("json");
    // The build report needs no catalog and no worker.
    if args.subcommand_name() == Some("version") {
        let mut info = buildinfo::report();
        if as_json {
            info["ok"] = true.into();
            writeln!(output, "{info}")?;
        } else {
            writeln!(output, "fleet {}", info["version"].as_str().unwrap_or("?"))?;
            let commit = info["commit"].as_str().unwrap_or("unknown");
            writeln!(output, "commit    {commit}")?;
            writeln!(
                output,
                "platform  {}",
                info["platform"].as_str().unwrap_or("?")
            )?;
        }
        return Ok(0);
    }
    let monitor = match args::monitor(args) {
        Ok(m) => m,
        Err(msg) => return error(output, as_json, msg, 2),
    };
    let (name, cmd) = args.subcommand().expect("required command");
    let monitor = if mode == Mode::Fleet
        && matches!(name, "status" | "top" | "daemon" | "jobs" | "mcp")
        && !(name == "status" && cmd.get_flag("direct"))
    {
        monitor.with_daemon(args.get_one::<std::path::PathBuf>("state-dir").unwrap())
    } else {
        monitor
    };
    match name {
        "daemon" => daemon::dispatch(output, &monitor, cmd).await,
        "top" => dashboard::show(output, &monitor, cmd).await,
        "init" => dashboard::init(output, &monitor, cmd, mode),
        "templates" => templates::list(output, monitor.path(), as_json),
        "hosts" if cmd.subcommand().is_some() => {
            let (_, add) = cmd.subcommand().expect("checked above");
            client::dispatch("add", add, &monitor, mode, output).await
        }
        "hosts" => {
            let machines = monitor.hosts()?;
            if as_json {
                let hosts = machines.into_iter().map(|m| m.original).collect::<Vec<_>>();
                let data = json!({"ok":true,"config":monitor.path(),"hosts":hosts});
                writeln!(output, "{data:#}")?;
            } else {
                render::catalog(output, monitor.path(), &machines, cmd.get_flag("md"))?;
            }
            Ok(0)
        }
        "status" => status(output, &monitor, cmd, args::query(cmd)).await,
        "pick" => match args::requirements(cmd) {
            Ok(req) => {
                let state = args.get_one::<std::path::PathBuf>("state-dir");
                let daemon = state
                    .filter(|_| mode == Mode::Fleet)
                    .and_then(|dir| monitor.clone().with_daemon(dir).daemon().cloned());
                pick(output, &monitor, as_json, &req, daemon).await
            }
            Err(msg) => error(output, as_json, msg, 2),
        },
        _ => client::dispatch(name, cmd, &monitor, mode, output).await,
    }
}

async fn status(
    output: &mut impl Write,
    monitor: &Monitor,
    args: &ArgMatches,
    query: Query,
) -> Result<u8> {
    let rows = monitor.snapshot(query).await?;
    if args.get_flag("json") {
        let compact = args.get_flag("compact");
        let encode = if compact {
            compact_row
        } else {
            Reading::to_json
        };
        let hosts = rows.iter().map(encode).collect::<Vec<_>>();
        let data = json!({"ok":true,"timestamp":timestamp(),"hosts":hosts});
        if compact {
            writeln!(output, "{data}")?;
        } else {
            writeln!(output, "{data:#}")?;
        }
    } else if args.get_flag("swiftbar") {
        render::swiftbar(output, &rows)?;
    } else {
        render::table(output, &rows)?;
    }
    Ok(0)
}

fn compact_row(row: &Reading) -> Value {
    let h = &row.host;
    let slots = if h.reachable {
        format!("{}/{}", h.occupied_slots(), h.max_jobs)
    } else {
        "-".into()
    };
    let jobs = row
        .raw_jobs()
        .iter()
        .map(|job| {
            let mut summary = json!({
                "id":job["id"],"label":job["label"],"caller":job["caller"],
                "project":job["project"],"session":job["session"],
                "exclusive":job["exclusive"].as_bool().unwrap_or(false),"elapsed_s":job["elapsed_s"]
            });
            if let Some(locks) = job.get("locks") {
                summary["locks"] = locks.clone();
            }
            summary
        })
        .collect::<Vec<_>>();
    json!({"name":h.name,"reachable":h.reachable,"state":h.state,"slots":slots,
        "admission_blocked":h.admission_blocked,"max_jobs":h.max_jobs,"load1":h.load1(),"cores":h.cores,"cpu_pct":h.cpu_pct,
        "ram_avail_gb":h.ram_avail_gb,"ram_total_gb":h.ram_total_gb,"disk_free_gb":h.disk_free_gb,
        "disk_used_pct":h.disk_used_pct,"capabilities":h.capabilities,"jobs":jobs,
        "stale_containers":h.stale_containers.len()})
}

async fn pick(
    output: &mut impl Write,
    monitor: &Monitor,
    as_json: bool,
    needs: &Requirements,
    daemon: Option<Endpoint>,
) -> Result<u8> {
    let query = Query {
        // A failed JSON pick includes the full status of every candidate.
        skip_docker: !as_json,
        groups: needs.groups.clone(),
        ..Default::default()
    };
    let contest = Contest {
        requirements: needs,
        daemon,
        shown: None,
    };
    let rows = monitor.snapshot_for_pick(query, None, &contest).await?;
    match needs.pick(rows.iter().map(|r| &r.host)) {
        Ok(winner) => {
            let reason = selection_reason(winner);
            if as_json {
                let data = json!({"ok":true,"host":winner.name,"ssh":winner.ssh,
                    "rex":winner.rex,"reason":reason,"state":winner.state});
                writeln!(output, "{data}")?;
            } else {
                writeln!(output, "{}  ({reason})", winner.name)?;
            }
            Ok(0)
        }
        Err(why) => {
            let why = hosts::example_hint(monitor, &rows).unwrap_or(why);
            let message = format!("No suitable host available ({why})");
            if as_json {
                let hosts = rows.iter().map(Reading::to_json).collect::<Vec<_>>();
                writeln!(
                    output,
                    "{}",
                    json!({"ok":false,"error":message,"hosts":hosts})
                )?;
            } else {
                eprintln!("fleet: {message}");
            }
            Ok(1)
        }
    }
}
