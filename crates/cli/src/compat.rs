//! Defaults of the installed fleet command. Only the dedicated fleet executable
//! enters this module. The simulator never resolves the operator's environment.
use anyhow::{Context, Result, ensure};
use clap::{Arg, Command};
use fleet_core::workers::{WorkerPaths, executable, setting, user_path};
use std::env;
use std::path::PathBuf;

pub fn configure(mut cli: Command) -> Result<Command> {
    let home = PathBuf::from(env::var_os("HOME").context("Missing HOME")?);
    ensure!(home.is_absolute(), "Fleet requires an absolute HOME");
    let path = env::var_os("PATH").unwrap_or_default();
    let WorkerPaths { catalog, state } = WorkerPaths::from_home(&home);
    let tools = user_path(&home, "FLEET_TOOLCHAIN", ".config/fleet/mise.toml");
    let ssh = setting("FLEET_SSH").unwrap_or_else(|| "ssh".to_owned());
    let rsync = setting("FLEET_RSYNC").unwrap_or_else(|| default_rsync(&path));
    let caller = caller();
    let rex = fleet_core::settings::rex(&catalog);
    cli = cli
        .name("fleet")
        .subcommand(crate::forward::command())
        .subcommand(crate::launch::distributed::command(caller.clone()))
        .subcommand(crate::daemon::command())
        .subcommand(crate::mcp::command())
        .subcommand(crate::policy::command())
        .subcommand(crate::storage::command())
        .subcommand(crate::autostart::command())
        .subcommand(crate::skill::command())
        .subcommand(crate::agent::command())
        .subcommand(crate::diagnostics::command())
        .subcommand(crate::update::command())
        .subcommand(
            Command::new("templates")
                .about("List local task template names without contacting workers"),
        )
        .subcommand(
            Command::new("version")
                .about("Show the version, commit and platform of this build without contacting workers"),
        )
        .subcommand(
            Command::new("stats")
                .about("Show local worker statistics without contacting workers")
                .arg(Arg::new("compare").long("compare").action(clap::ArgAction::SetTrue)
                    .conflicts_with("job").help("Compare two consecutive 1- or 7-day periods"))
                .arg(Arg::new("schedule").long("schedule").action(clap::ArgAction::SetTrue)
                    .requires("compare").conflicts_with("hosts")
                    .help("Ask the local monitor to save one comparison after the next period"))
                .arg(Arg::new("job").long("job").value_name("ID")
                    .help("Show recorded phases of one job. Supply its worker name"))
                .arg(Arg::new("local-seconds").long("local-seconds").value_name("SECONDS")
                    .requires("job").value_parser(clap::value_parser!(u64).range(1..))
                    .help("Compare a successful job with a measured local runtime, including setup"))
                .arg(Arg::new("hosts").num_args(0..).value_name("HOST"))
                .arg(
                    Arg::new("days")
                        .long("days")
                        .value_parser(["1", "7", "30"])
                        .default_value("7"),
                ),
        )
        .mut_subcommand("hosts", |s| {
            s.about("List configured hosts without contacting them, or add one")
                .subcommand(crate::hosts::command())
                .args_conflicts_with_subcommands(true)
        })
        .mut_subcommand("status", |s| {
            s.arg(
                Arg::new("direct")
                    .long("direct")
                    .action(clap::ArgAction::SetTrue)
                    .help("Bypass the daemon and probe SSH directly"),
            )
        })
        .about("Fleet for real SSH workers. Uses the installed Fleet catalog and session.")
        .mut_arg("allow-write", |a| a.hide(true))
        .mut_arg("config", |a| {
            a.help("Worker catalog (FLEET_CONFIG or ~/.config/fleet/hosts.json)")
                .default_value(catalog.into_os_string())
                .hide_default_value(true)
        })
        .mut_arg("state-dir", |a| {
            a.default_value(state.into_os_string())
                .hide_default_value(true)
        })
        .mut_arg("ssh", |a| a.default_value(ssh).hide_default_value(true))
        .mut_arg("rsync-bin", |a| {
            a.default_value(rsync).hide_default_value(true)
        })
        .mut_subcommand("toolchain", |s| {
            s.mut_arg("file", |a| {
                a.required(false)
                    .help("Pinned mise file (FLEET_TOOLCHAIN or ~/.config/fleet/mise.toml)")
                    .default_value(tools.into_os_string())
                    .hide_default_value(true)
            })
        })
        .mut_subcommand("run", |s| {
            s.arg(
                Arg::new("template")
                    .long("template")
                    .value_name("NAME")
                    .help("Use local task defaults. Supply your own command after --. Explicit options win"),
            )
            // Only a live run can supply the primary group through a template.
            // Check the actual group again after merging the saved options.
            .group(clap::ArgGroup::new("group-source").args(["group", "template"]).multiple(true))
            .mut_arg("fallback-group", |a| {
                a.requires(clap::builder::Resettable::Reset).requires("group-source")
            })
            .mut_arg("label", |a| {
                let a = a
                    .visible_alias("task")
                    .help("Short display title, without command arguments or private data");
                if let Some(task) = setting("FLEET_TASK") {
                    a.default_value(task).hide_default_value(true)
                } else {
                    a
                }
            })
            .mut_arg("caller", |a| {
                a.visible_alias("agent")
                    .default_value(caller.clone())
                    .hide_default_value(true)
            })
        })
        .mut_subcommand("jobs", |s| {
            s.arg(
                Arg::new("caller")
                    .long("caller")
                    .default_value(caller)
                    .hide_default_value(true)
                    .help("Caller for --mine when no session is available"),
            )
        });
    for (key, tool, wanted) in [("rex-bin", "rex", rex), ("mutagen-bin", "mutagen", true)] {
        if let Some(bin) = executable(&path, tool).filter(|_| wanted) {
            cli = cli.mut_arg(key, |a| {
                a.default_value(bin.into_os_string())
                    .hide_default_value(true)
            });
        }
    }
    if let Some(id) = session() {
        cli = cli.mut_arg("session", |a| a.default_value(id).hide_default_value(true));
    }
    let predict = crate::launch::predict::command(cli.find_subcommand("run").unwrap());
    Ok(cli.subcommand(predict))
}

fn caller() -> String {
    if let Some(value) = setting("FLEET_CALLER").or_else(|| setting("FLEET_AGENT")) {
        return value;
    }
    // Oh My Pi also exports CLAUDECODE=1 for compatibility.
    if setting("OMPCODE").as_deref() == Some("1") {
        return "omp".into();
    }
    // Name only variables that an agent sets for its commands. A user can export the others,
    // such as CODEX_HOME, in the shell profile.
    for (name, keys) in [
        (
            "claude",
            &[
                "CLAUDECODE",
                "CLAUDE_CODE_ENTRYPOINT",
                "CLAUDE_CODE_SESSION_ID",
            ][..],
        ),
        ("codex", &["CODEX_THREAD_ID", "CODEX_CI", "CODEX_SANDBOX"]),
        (
            "agy",
            &[
                "AGY_SESSION",
                "ANTIGRAVITY_CONVERSATION_ID",
                "ANTIGRAVITY_TRAJECTORY_ID",
            ],
        ),
        ("pi", &["PI_SESSION", "PI_CODING_AGENT"]),
        ("cursor", &["CURSOR_AGENT", "CURSOR_TRACE_ID"]),
        ("opencode", &["OPENCODE", "OPENCODE_SESSION_ID"]),
        ("gemini", &["GEMINI_CLI"]),
    ] {
        if keys.iter().any(|k| setting(k).is_some()) {
            return name.into();
        }
    }
    "user".into()
}

fn default_rsync(path: &std::ffi::OsStr) -> String {
    if let Some(found) = executable(path, "rsync")
        && found != std::path::Path::new("/usr/bin/rsync")
    {
        return found.to_string_lossy().into_owned();
    }
    for candidate in ["/opt/homebrew/bin/rsync", "/usr/local/bin/rsync"] {
        let bin = PathBuf::from(candidate);
        if bin.metadata().is_ok_and(|m| {
            m.is_file() && std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o111 != 0
        }) {
            return candidate.into();
        }
    }
    "rsync".into()
}

fn session() -> Option<String> {
    static INVALID: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new("[^A-Za-z0-9._:-]+").unwrap());
    [
        "FLEET_SESSION",
        "CLAUDE_CODE_SESSION_ID",
        "CODEX_THREAD_ID",
        "ANTIGRAVITY_CONVERSATION_ID",
        "ANTIGRAVITY_TRAJECTORY_ID",
        "AGY_SESSION",
        "OPENCODE_SESSION_ID",
        "PI_SESSION",
    ]
    .iter()
    .find_map(|&key| {
        let raw = setting(key)?;
        if key != "FLEET_SESSION" && raw.chars().count() < 6 {
            return None;
        }
        Some(INVALID.replace_all(&raw, "-").chars().take(64).collect())
    })
}
