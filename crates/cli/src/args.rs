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
    let base = Command::new("fleet-next-rs")
        .version(env!("CARGO_PKG_VERSION"))
        .about("Fleet Next. Offline simulation by default. Remote changes require --allow-write.")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .arg(path(
            "config",
            "Use this explicit catalog instead of the demo. Polling also requires --ssh.",
        ))
        .arg(path(
            "ssh",
            "Transport executable for the selected catalog, e.g. /usr/bin/ssh",
        ))
        .arg(path(
            "rex-bin",
            "Optional Rex executable for the selected catalog",
        ))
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
                ),
        )
        .subcommand(
            crate::commands::selection(
                Command::new("pick")
                    .about("Choose a worker without starting a job")
                    .arg(crate::commands::resource_lock()),
            )
            .mut_arg("need", |a| a.help("Required capability (repeatable)"))
            .mut_arg("exclusive", |a| {
                a.help("Require a worker with no active or starting jobs")
            }),
        )
        .arg(path("state-dir", "Separate job index directory"))
        .arg(path("rsync-bin", "Explicit rsync executable"))
        .arg(path("mutagen-bin", "Optional local Mutagen executable"))
        .arg(
            Arg::new("session")
                .long("session")
                .help("Scope --last and --mine to one caller session")
                .global(true),
        )
        .arg(
            flag(
                "allow-write",
                "Allow operations that change a remote worker",
            )
            .global(true),
        );
    crate::commands::extend(base)
}

pub fn monitor(args: &ArgMatches) -> Result<Monitor, &'static str> {
    // Validate after clap merges globals from both sides of the subcommand.
    // A subcommand-local requires() cannot see every option supplied to its parent.
    if args.get_flag("allow-write") && !args.contains_id("ssh") {
        return Err("--allow-write requires --config and --ssh");
    }
    if args.contains_id("config")
        && std::env::current_exe()
            .is_ok_and(|exe| exe.ends_with("Contents/Resources/cli/fleet-next"))
    {
        return Err("The app's private simulator cannot connect to external catalogs");
    }
    let Some(catalog) = args.get_one::<PathBuf>("config") else {
        if [
            "ssh",
            "rex-bin",
            "state-dir",
            "rsync-bin",
            "mutagen-bin",
            "session",
        ]
        .iter()
        .any(|key| args.contains_id(key))
        {
            return Err("Remote settings require an explicit --config");
        }
        return Ok(Monitor::next_demo());
    };
    let ssh = match args.get_one::<PathBuf>("ssh") {
        Some(bin) => bin.clone(),
        None if matches!(args.subcommand_name(), Some("hosts" | "init")) => PathBuf::new(),
        None => return Err("Use --ssh with --config for remote workers"),
    };
    Ok(Monitor::read_only(
        catalog.clone(),
        ssh,
        args.get_one::<PathBuf>("rex-bin").cloned(),
    ))
}

pub fn strings(args: &ArgMatches, key: &str) -> Vec<String> {
    args.get_many::<String>(key)
        .into_iter()
        .flatten()
        .cloned()
        .collect()
}

pub fn query(args: &ArgMatches) -> Query {
    let json = args.get_flag("json");
    let mut names = strings(args, "hosts");
    names.extend(strings(args, "host"));
    Query {
        history: if json {
            (*args.get_one::<i64>("history").unwrap()).max(0) as usize
        } else {
            0
        },
        include_rex: !args.get_flag("no-rex") && (!json || args.get_flag("rex")),
        timeout: Duration::from_secs(u64::from(*args.get_one::<u32>("timeout").unwrap())),
        names,
        ..Default::default()
    }
}

pub fn groups(args: &ArgMatches) -> Result<Vec<String>, &'static str> {
    let groups = ["group", "fallback-group"]
        .into_iter()
        .filter_map(|key| args.get_one::<String>(key).cloned())
        .collect::<Vec<_>>();
    if !fleet_core::monitor::valid_groups(&groups) {
        return Err("Use distinct group names matching [a-z0-9][a-z0-9._-]{0,63}");
    }
    Ok(groups)
}

pub fn requirements(args: &ArgMatches) -> Result<Requirements, &'static str> {
    let min_ram_gb = *args.get_one::<f64>("min-ram-gb").unwrap();
    if !min_ram_gb.is_finite() {
        return Err("--min-ram-gb requires a finite number");
    }
    // The untracked exec command has no reservation options.
    let locks = if args.try_contains_id("lock").unwrap_or(false) {
        strings(args, "lock")
    } else {
        Vec::new()
    };
    if !fleet_core::monitor::valid_locks(&locks) {
        return Err("Use up to 16 unique --lock names matching [a-z0-9][a-z0-9._-]{0,63}");
    }
    Ok(Requirements {
        project_dir: None,
        locks,
        groups: groups(args)?,
        needs: strings(args, "need"),
        fast_single: args.get_flag("fast-single"),
        exclusive: args.get_flag("exclusive"),
        min_ram_gb,
    })
}

/// Keep useful corrections for misspelled long options without touching command payloads.
pub fn parse(mode: crate::Mode) -> ArgMatches {
    use clap::error::{ContextKind, ContextValue, ErrorKind};
    let mut cli = match mode {
        crate::Mode::Preview => command(),
        crate::Mode::Fleet => crate::compat::configure(command()).unwrap_or_else(|e| {
            eprintln!("fleet: {e}");
            std::process::exit(2)
        }),
    };
    match cli.try_get_matches_from_mut(std::env::args_os()) {
        Ok(a) => {
            if mode == crate::Mode::Fleet
                && let Some(("run" | "predict", run)) = a.subcommand()
                && let Some(name) = run.get_one::<String>("template")
            {
                return crate::templates::apply(&mut cli, run, name).unwrap_or_else(|message| {
                    let code = crate::error(&mut std::io::stdout(), a.get_flag("json"), message, 2)
                        .unwrap_or(141);
                    std::process::exit(code.into())
                });
            }
            a
        }
        Err(e) => {
            // clap may quote the offending value, including an unseparated command.
            if mode == crate::Mode::Fleet
                && e.use_stderr()
                && let Some(json) = predict_output()
            {
                let code = crate::error(
                    &mut std::io::stdout(),
                    json,
                    "Invalid prediction arguments. Use fleet predict [OPTIONS] -- COMMAND. See fleet predict --help",
                    2,
                )
                .unwrap_or(141);
                std::process::exit(code.into())
            }
            if e.kind() == ErrorKind::UnknownArgument
                && let Some(ContextValue::String(raw)) = e.get(ContextKind::InvalidArg)
                && let Some(arg) = raw.strip_prefix("--")
                && let Some(sub) = std::env::args_os()
                    .skip(1)
                    .find_map(|s| cli.find_subcommand(&s))
                && let Some(suggested) = sub
                    .get_arguments()
                    .filter_map(|a| a.get_long())
                    .find(|s| near(arg, s))
            {
                eprintln!("unknown argument {raw}, did you mean --{suggested}?");
                eprintln!(
                    "usage: {} {} [OPTIONS] (see --help)",
                    cli.get_name(),
                    sub.get_name()
                );
                std::process::exit(2)
            }
            e.exit()
        }
    }
}

// On parse failure there are no matches. Skip global option values and ignore
// everything after the separator, including a literal "predict" or "--json".
fn predict_output() -> Option<bool> {
    let mut args = std::env::args_os().skip(1).take_while(|arg| arg != "--");
    let mut json = false;
    while let Some(arg) = args.next() {
        match arg.to_str()? {
            "predict" => return Some(json || args.any(|arg| arg == "--json")),
            "--json" => json = true,
            "--config" | "--ssh" | "--session" | "--state-dir" | "--rsync-bin" | "--rex-bin"
            | "--mutagen-bin" => {
                args.next()?;
            }
            "--allow-write" => {}
            other if other.starts_with("--") && other.contains('=') => {}
            _ => return None,
        }
    }
    None
}

fn near(a: &str, b: &str) -> bool {
    if !a.is_ascii() || a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let (a, b) = if a.len() < b.len() { (b, a) } else { (a, b) };
    let same = a.bytes().zip(b.bytes()).take_while(|(l, r)| l == r).count();
    a.get(same + 1..).is_some_and(|tail| b.ends_with(tail))
}
