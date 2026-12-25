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
mod jobs;
mod launch;
mod policy;
mod project;
mod render;
mod skill;
mod stage;
mod statistics;
mod storage;
mod toolchain;
mod transfer;
mod update;
mod watch;

use anyhow::Result;
use clap::ArgMatches;
use fleet_core::monitor::{Monitor, Query, Reading, Requirements, selection_reason, timestamp};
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
        Err(e) => {
            // The original CLI reports unknown names on stderr.
            let msg = format!("{e:#}");
            error(
                &mut output,
                as_json && !msg.starts_with("Unknown host:"),
                &msg,
                1,
            )
            .unwrap_or(141)
        }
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
        && matches!(name, "status" | "top" | "daemon" | "jobs")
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
        "status" => match args::query(cmd) {
            Ok(query) => status(output, &monitor, cmd, query).await,
            Err(msg) => error(output, as_json, msg, 2),
        },
        "pick" => match args::requirements(cmd) {
            Ok(req) => pick(output, &monitor, as_json, req).await,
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
    let mut poll = monitor.start(query).await?;
    if args.get_flag("stream") {
        let mut count = 0;
        while let Some((index, row)) = poll.next().await? {
            let event = json!({"type":"host","index":index,"host":row.to_json()});
            writeln!(output, "{event}")?;
            output.flush()?;
            count += 1;
        }
        let done = json!({"type":"done","ok":true,"timestamp":timestamp(),"count":count});
        writeln!(output, "{done}")?;
        return Ok(0);
    }
    let rows = poll.ordered().await?;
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
    needs: Requirements,
) -> Result<u8> {
    let rows = monitor
        .snapshot(Query {
            // A failed JSON pick includes the full status of every candidate.
            skip_docker: !as_json,
            ..Default::default()
        })
        .await?;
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
