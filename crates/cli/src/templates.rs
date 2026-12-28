//! Read only the desktop's private template library. The caller supplies the command.
use clap::{ArgMatches, Command, parser::ValueSource};
use fleet_core::settings::templates::{self, TaskTemplate};
use serde_json::json;
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};

fn load(catalog: &Path) -> Result<Vec<TaskTemplate>, &'static str> {
    // A deserialization error can contain a value from the private file.
    templates::load(catalog)
        .map_err(|_| "Cannot read local task templates. Check the file and its permissions")
}

pub fn list(out: &mut impl Write, catalog: &Path, as_json: bool) -> anyhow::Result<u8> {
    let rows = match load(catalog) {
        Ok(rows) => rows,
        Err(msg) => return crate::error(out, as_json, msg, 2),
    };
    let names = rows.into_iter().map(|row| row.name).collect::<Vec<_>>();
    if as_json {
        writeln!(out, "{}", json!({"ok":true,"templates":names}))?;
    } else {
        for name in names {
            writeln!(out, "{name}")?;
        }
    }
    Ok(0)
}

fn sync_arg(path: &str, dry_run: bool) -> Result<String, &'static str> {
    let source = crate::project::source(path)
        .map_err(|_| "Cannot open the template's project directory. Specify --sync DIR")?;
    if !dry_run {
        let current = std::env::current_dir()
            .and_then(|path| path.canonicalize())
            .map_err(|_| "Cannot verify the current directory. Specify --sync DIR")?;
        // A nested Git worktree belongs to another checkout even if the saved
        // source happens to be one of its parent directories.
        if !current.starts_with(&source)
            || current
                .ancestors()
                .take_while(|dir| *dir != source)
                .any(|dir| dir.join(".git").try_exists().unwrap_or(true))
        {
            return Err(
                "The template uses another project directory. Check --dry-run, then specify --sync DIR",
            );
        }
    }
    Ok(format!("--sync={}", source.display()))
}

fn defaults(run: &ArgMatches, task: TaskTemplate) -> Result<Vec<String>, &'static str> {
    let supplied = |key| run.value_source(key) == Some(ValueSource::CommandLine);
    let mut args = Vec::new();
    let saved_sync = task.sync_local_dir.as_deref().filter(|_| !supplied("sync"));
    let saved_cwd = Some(task.cwd.trim()).filter(|v| !v.is_empty() && !supplied("cwd"));
    // The desktop treats cwd as a sync destination. CLI and profile cwd select
    // a working directory within the copy. Never reinterpret a saved pair.
    if saved_sync.is_some() && (saved_cwd.is_some() || !crate::client::value(run, "cwd").is_empty())
        || supplied("sync") && saved_cwd.is_some()
    {
        return Err(
            "Specify both --sync DIR and --cwd DIR explicitly, or clear the worker directory with --cwd ''",
        );
    }
    if let Some(path) = saved_sync {
        args.push(sync_arg(path.trim(), run.get_flag("dry-run"))?);
    }
    // Keep each value in the same argument as its option, even if it starts with "--".
    for (key, value) in [
        ("label", Some(task.name.as_str())),
        ("host", Some(task.host.trim())),
        ("group", task.group.as_deref()),
        ("cwd", saved_cwd),
    ] {
        if !supplied(key)
            && let Some(value) = value
        {
            args.push(format!("--{key}={value}"));
        }
    }
    // Both forms of reservation replace the entire saved reservation.
    if !supplied("lock") && !supplied("exclusive") {
        if task.exclusive {
            args.push("--exclusive".into());
        }
        args.extend(task.locks.into_iter().map(|name| format!("--lock={name}")));
    }
    // The form's bg field controls Rex only. Detaching still requires an explicit --bg.
    if !task.bg && !supplied("no-rex") {
        args.push("--no-rex".into());
    }
    Ok(args)
}

pub fn apply(cli: &mut Command, run: &ArgMatches, name: &str) -> Result<ArgMatches, &'static str> {
    // Legacy runs accept a trailing command without "--". Require a real separator
    // for a template, not one that occurs later in the command's own arguments.
    let mut argv = std::env::args_os().collect::<Vec<_>>();
    let mut command = run.get_many::<String>("cmd").expect("required command");
    let separator = argv.len() - command.len() - 1;
    if argv[separator] != "--" || command.all(|word| word.trim().is_empty()) {
        return Err("Supply a command after -- when using --template");
    }
    let catalog = run.get_one::<PathBuf>("config").expect("live catalog");
    let task = load(catalog)?
        .into_iter()
        .find(|row| row.name == name)
        .ok_or("Unknown task template. Use fleet templates to list names")?;
    // Reparse as ordinary run options so inherited arguments obey all conflicts.
    // Neither the saved command nor any new switches enter the command payload.
    argv.splice(
        separator..separator,
        defaults(run, task)?.into_iter().map(OsString::from),
    );
    let merged = cli
        .try_get_matches_from_mut(argv)
        .map_err(|_| "Task template conflicts with the supplied run options")?;
    let run = merged.subcommand().expect("run").1;
    if run.contains_id("fallback-group") && !run.contains_id("group") {
        return Err("--fallback-group requires --group or a primary group in the template");
    }
    crate::args::groups(run)?;
    Ok(merged)
}
