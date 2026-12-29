//! Argument groups shared by the job and file commands.
use clap::{Arg, ArgAction, Command, value_parser};

fn flags(mut cmd: Command, names: &[&'static str]) -> Command {
    for name in names {
        cmd = cmd.arg(opt(name).action(ArgAction::SetTrue));
    }
    cmd
}
fn opt(key: &'static str) -> Arg {
    let help = match key {
        "host" => "Worker name or alias",
        "bg" => "Detach after the worker accepts the job",
        "need" => "Required capability for automatic selection (repeatable)",
        "cwd" => "Working directory on the worker",
        "sync" => "Copy a directory before running (defaults to the current directory)",
        "git" => "Use tracked and non-ignored files from the Git working tree",
        "ref" => "Copy a committed Git snapshot",
        "no-rex" => "Launch over SSH even with --rex-bin",
        "isolated" => "Use a unique worker directory",
        "capture-changes" => {
            "Save source edits and a diff in $FLEET_OUT/changes (requires --sync --isolated)"
        }
        "keep" => "Keep a successful one-off copy",
        "include-env" => "Also copy .env and .env.* files",
        "no-default-excludes" => "Include build directories. Secret and Git filters still apply",
        "delete" => "Remove destination files missing from the source",
        "dry-run" => "Preview the action without writing to the worker",
        "pull" => "Download verified artifacts after a foreground run",
        "tail" => "Return the last N lines instead of streaming output",
        "timeout" => "Timeout in seconds",
        "cpus" => {
            "CPU cores for build and test tools. Sets FLEET_CPUS and the tools' own variables"
        }
        "wait-lock" => "Wait for admission in seconds (600 if omitted)",
        "queue" => {
            "Wait locally for a worker slot, even with --bg. Set a positive --wait-lock (default 600 seconds). Cannot combine with --join or --force"
        }
        "priority" => {
            "Local queue priority (default normal). Equal priorities start in arrival order"
        }
        "cache" => "Enable shared package caches and reuse compiled Cargo dependencies",
        "no-profile" => "Ignore .fleet.json",
        "no-setup" => "Skip the setup command from .fleet.json",
        "join" => {
            "Attach to a running job with the same code and command if another --join launch started it"
        }
        "exclusive" => "Reserve the entire worker",
        "fast-single" => "Prefer high single-core performance",
        "prefer-measured" => {
            "With --host auto, prefer a free worker with consistently shorter recent runs of this task"
        }
        "mine" => "Only show this session's jobs",
        "history" => "Include N recent results per worker",
        "last" => "Resolve the most recent job from the local index",
        "lines" => "Number of log lines (default 80)",
        "follow" => "Stream new log lines until the job finishes",
        "grep" => "Only output matching lines (regular expression)",
        "to" => "Base directory for downloads (default fleet-out)",
        "max-mb" => "Maximum total download in MiB (default 500, 0 disables)",
        "overwrite" => "Replace an existing directory after verifying the download",
        "apply" => "Remove the listed files. The default is a preview",
        "older-than" => "Minimum age in days (default 7)",
        "keep-history" => "Number of history entries to retain (default 500)",
        _ => return Arg::new(key).long(key),
    };
    Arg::new(key).long(key).help(help)
}
fn many(key: &'static str) -> Arg {
    opt(key).action(ArgAction::Append)
}
pub(crate) fn resource_lock() -> Arg {
    many("lock")
        .value_name("NAME")
        .conflicts_with("exclusive")
        .help("Reserve a named resource on this worker (repeatable, all or none)")
}
fn number(key: &'static str) -> Arg {
    opt(key).value_parser(value_parser!(u64))
}
fn optional(key: &'static str, default: &'static str) -> Arg {
    opt(key).num_args(0..=1).default_missing_value(default)
}
fn hosts(cmd: Command) -> Command {
    cmd.arg(Arg::new("hosts").num_args(0..))
}
fn job(name: &'static str, help: &'static str) -> Command {
    flags(Command::new(name).about(help), &["last"]).arg(
        Arg::new("ref")
            .value_name("[HOST] JOB_ID")
            .num_args(0..=if name == "pull" { 3 } else { 2 }),
    )
}
fn groups(cmd: Command) -> Command {
    cmd.arg(
        opt("group")
            .value_name("NAME")
            .help("Limit this task to workers with the group:NAME catalog label"),
    )
    .arg(
        opt("fallback-group")
            .value_name("NAME")
            .requires("group")
            .help("Also allow this group when no worker in the first group qualifies"),
    )
}

/// Requirements for a worker, shared by `pick` and the launch commands.
pub(crate) fn selection(cmd: Command) -> Command {
    let min_ram = opt("min-ram-gb")
        .value_parser(value_parser!(f64))
        .default_value("0");
    flags(
        groups(cmd).arg(many("need")).arg(min_ram),
        &["fast-single", "exclusive"],
    )
}
fn launch(name: &'static str, help: &'static str) -> Command {
    selection(
        Command::new(name)
            .about(help)
            .arg(opt("host").default_value("auto"))
            .arg(opt("cwd")),
    )
    .arg(number("timeout"))
    .arg(
        Arg::new("cmd")
            .num_args(1..)
            .trailing_var_arg(true)
            .required(true),
    )
}

pub fn extend(base: Command) -> Command {
    base.subcommand(flags(
        Command::new("init").about("Create a starter catalog"),
        &["force"],
    ))
    .subcommand(
        flags(
            hosts(
                Command::new("top")
                    .alias("watch")
                    .about("Refresh status until interrupted"),
            ),
            &["no-rex"],
        )
        .arg(
            opt("interval")
                .short('i')
                .value_parser(value_parser!(f64))
                .default_value("3"),
        )
        .arg(number("timeout")),
    )
    .subcommand(
        flags(
            hosts(
                Command::new("toolchain")
                    .about("Compare or apply an explicit mise configuration")
                    .arg(
                        Arg::new("action")
                            .required(true)
                            .value_parser(["status", "apply"]),
                    ),
            ),
            &["force"],
        )
        .arg(
            opt("file")
                .required(true)
                .help("Path to a Fleet-managed mise file"),
        )
        .arg(number("timeout")),
    )
    .subcommand(
        flags(
            hosts(Command::new("jobs").about("List active and recent jobs")),
            &["mine", "id-only"],
        )
        .arg(many("host"))
        .arg(number("history").alias("limit")),
    )
    .subcommand(
        job("logs", "Read a job log")
            .arg(number("lines").short('n').alias("tail"))
            .arg(opt("follow").short('f').action(ArgAction::SetTrue))
            .arg(opt("grep"))
            .arg(opt("until").value_name("REGEX").conflicts_with_all(["grep", "follow"]).help(
                "Print the first matching line and exit 0. Exit 1 if the job ends first, 124 on --timeout",
            ))
            .arg(number("timeout").requires("until").help("Seconds to wait for --until. Use 0 for no limit")),
    )
    .subcommand(
        flags(
            job("wait", "Wait for a result. Timeout leaves the job running"),
            &["verbose"],
        )
        .arg(number("timeout").help("Seconds. Use 0 for no limit"))
        .arg(number("tail"))
        .arg(opt("interval").hide(true).value_parser(value_parser!(f64))),
    )
    .subcommand(job("kill", "Stop one job by ID"))
    .subcommand(
        Command::new("queue")
            .about("List local launches waiting for this catalog, in priority order")
            .subcommand(
                Command::new("cancel")
                    .about("Cancel a local queue entry before worker preparation starts")
                    .arg(Arg::new("id").required(true).value_name("ID")),
            ),
    )
    .subcommand(
        flags(
            job("pull", "Verify and download a job's artifacts"),
            &["overwrite"],
        )
        .arg(opt("to").aliases(["out", "dest"]))
        .arg(number("max-mb")),
    )
    .subcommand(
        flags(
            groups(Command::new("sync").about("Copy a directory to HOST[:DIR]")),
            &[
                "isolated",
                "git",
                "delete",
                "force",
                "include-env",
                "no-default-excludes",
                "init-cache",
                "dry-run",
            ],
        )
        .arg(Arg::new("local").required(true))
        .arg(Arg::new("target").required(true))
        .arg(opt("ref"))
        .arg(many("exclude")),
    )
    .subcommand(
        flags(
            launch("run", "Start a tracked job. Put the command after --"),
            &[
                "isolated",
                "capture-changes",
                "keep",
                "allow-mac-paths",
                "prefer-measured",
                "cache",
                "bg",
                "no-rex",
                "no-profile",
                "no-setup",
                "join",
                "force",
                "dry-run",
                "quiet",
            ],
        )
        .arg(
            opt("forecast-choice")
                .action(ArgAction::SetTrue)
                .hide(true)
                .conflicts_with_all(["join", "force"]),
        )
        .arg(resource_lock().conflicts_with("force"))
        .arg(opt("label").alias("tag"))
        .arg(optional("sync", "."))
        .arg(opt("ref"))
        .arg(optional("pull", "fleet-out"))
        .arg(number("tail"))
        .arg(optional("wait-lock", "600").value_parser(value_parser!(u64)))
        .arg(opt("queue").action(ArgAction::SetTrue).conflicts_with_all(["join", "force"]))
        .arg(opt("priority").requires("queue").value_parser(["low", "normal", "high"]))
        .arg(number("cpus").value_name("N"))
        .arg(opt("project"))
        .arg(opt("branch"))
        .arg(opt("caller")),
    )
    .subcommand(
        flags(
            launch("exec", "Run an untracked foreground command"),
            &["stdin"],
        )
        .mut_arg("exclusive", |a| {
            a.help("With --host auto, choose a worker without jobs. Reserves nothing")
        }),
    )
    .subcommand(
        flags(
            hosts(Command::new("clean").about("Audit containers, storage and sync issues")),
            &["mutagen-only"],
        )
        .arg(number("timeout")),
    )
    .subcommand(
        hosts(Command::new("doctor").about("Check tool versions, catalog labels and local rsync"))
            .arg(number("timeout")),
    )
    .subcommand(
        flags(
            hosts(Command::new("gc").about("Report old files. Use --apply to delete")),
            &["apply"],
        )
        .arg(number("older-than"))
        .arg(number("keep-history")),
    )
    .subcommand(
        flags(
            Command::new("container").about("Act on revalidated full container IDs"),
            &["confirm"],
        )
        .arg(
            Arg::new("action")
                .required(true)
                .value_parser(["stop", "remove"]),
        )
        .arg(Arg::new("host").required(true))
        .arg(Arg::new("ids").num_args(1..).required(true)),
    )
}
