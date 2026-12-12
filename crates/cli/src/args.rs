use clap::{Arg, ArgAction, ArgMatches, Command, value_parser};
use fleet_core::monitor::{Monitor, Query, Requirements};
use std::path::PathBuf;
use std::time::Duration;

fn flag(name: &'static str, help: &'static str) -> Arg {
    Arg::new(name)
        .long(name)
        .action(ArgAction::SetTrue)
        .help(help)
}

fn path(name: &'static str, help: &'static str) -> Arg {
    Arg::new(name)
        .long(name)
        .global(true)
        .value_parser(value_parser!(PathBuf))
        .help(help)
}

pub fn command() -> Command {
    Command::new("fleet-next-rs")
        .version(env!("CARGO_PKG_VERSION"))
        .about("Read-only Fleet Next. Defaults to offline demo workers. Ignores FLEET_* variables.")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .arg(path(
            "config",
            "Use this explicit catalog instead of the demo. Polling also requires --ssh.",
        ))
        .arg(
            path(
                "ssh",
                "Transport executable for the selected catalog, e.g. /usr/bin/ssh",
            )
            .requires("config"),
        )
        .arg(
            path(
                "rex-bin",
                "Optional Rex executable for the selected catalog",
            )
            .requires("config"),
        )
        .arg(flag("json", "Print JSON").global(true))
        .subcommand(
            Command::new("hosts")
                .about("List configured hosts without contacting them")
                .arg(flag("md", "Print a Markdown table")),
        )
        .subcommand(
            Command::new("status")
                .about("Poll workers concurrently")
                .arg(Arg::new("hosts").num_args(0..).value_name("HOST"))
                .arg(
                    Arg::new("host")
                        .long("host")
                        .action(ArgAction::Append)
                        .help("Host, SSH alias or Rex alias (repeatable)"),
                )
                .arg(flag("compact", "With --json, print a one-line summary"))
                .arg(flag(
                    "stream",
                    "With --json, print each completed worker and a final done event",
                ))
                .arg(flag("swiftbar", "Print a SwiftBar menu"))
                .arg(flag("rex", "Include Rex blocks with JSON"))
                .arg(flag("no-rex", "Skip Rex blocks"))
                .arg(
                    Arg::new("history")
                        .long("history")
                        .value_parser(value_parser!(i64))
                        .default_value("0")
                        .help("Recent results per worker for JSON output"),
                )
                .arg(
                    Arg::new("timeout")
                        .long("timeout")
                        .value_parser(value_parser!(u32))
                        .default_value("6")
                        .help("Probe timeout in seconds"),
                )
                .arg(
                    Arg::new("defer-offline")
                        .long("defer-offline")
                        .num_args(2)
                        .action(ArgAction::Append)
                        .value_names(["NAME", "SSH"])
                        .help("With --stream, skip an offline worker matching both values"),
                ),
        )
        .subcommand(
            Command::new("pick")
                .about("Choose a worker without starting a job")
                .arg(
                    Arg::new("need")
                        .long("need")
                        .action(ArgAction::Append)
                        .help("Required capability (repeatable)"),
                )
                .arg(
                    Arg::new("min-ram-gb")
                        .long("min-ram-gb")
                        .value_parser(value_parser!(f64))
                        .default_value("0"),
                )
                .arg(flag("fast-single", "Prefer high single-core performance"))
                .arg(flag(
                    "exclusive",
                    "Require a worker with no active or starting jobs",
                )),
        )
}

pub fn monitor(args: &ArgMatches) -> Result<Monitor, &'static str> {
    let Some(catalog) = args.get_one::<PathBuf>("config") else {
        return Ok(Monitor::next_demo());
    };
    let ssh = match args.get_one::<PathBuf>("ssh") {
        Some(bin) => bin.clone(),
        None if args.subcommand_name() == Some("hosts") => PathBuf::new(),
        None => return Err("Use --ssh with --config for read-only worker probes"),
    };
    Ok(Monitor::read_only(
        catalog.clone(),
        ssh,
        args.get_one::<PathBuf>("rex-bin").cloned(),
    ))
}

fn strings(args: &ArgMatches, key: &str) -> Vec<String> {
    args.get_many::<String>(key)
        .into_iter()
        .flatten()
        .cloned()
        .collect()
}

pub fn query(args: &ArgMatches) -> Result<Query, &'static str> {
    let json = args.get_flag("json");
    let stream = args.get_flag("stream");
    if stream && (!json || args.get_flag("compact") || args.get_flag("swiftbar")) {
        return Err("--stream requires --json without --compact or --swiftbar");
    }
    let pairs = strings(args, "defer-offline");
    if !stream && !pairs.is_empty() {
        return Err("--defer-offline requires --stream");
    }
    let mut names = strings(args, "hosts");
    names.extend(strings(args, "host"));
    Ok(Query {
        history: if json {
            (*args.get_one::<i64>("history").unwrap()).max(0) as usize
        } else {
            0
        },
        include_rex: !args.get_flag("no-rex") && (!json || args.get_flag("rex")),
        timeout: Duration::from_secs(u64::from(*args.get_one::<u32>("timeout").unwrap())),
        names,
        deferred: pairs
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| (p[0].clone(), p[1].clone()))
            .collect(),
    })
}

pub fn requirements(args: &ArgMatches) -> Result<Requirements, &'static str> {
    let min_ram_gb = *args.get_one::<f64>("min-ram-gb").unwrap();
    if !min_ram_gb.is_finite() {
        return Err("--min-ram-gb requires a finite number");
    }
    Ok(Requirements {
        needs: strings(args, "need"),
        fast_single: args.get_flag("fast-single"),
        exclusive: args.get_flag("exclusive"),
        min_ram_gb,
    })
}
