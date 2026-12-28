use crate::{args, client::number, render};
use anyhow::{Context, Result, ensure};
use clap::ArgMatches;
use fleet_core::monitor::{Monitor, Query};
use serde_json::json;
use std::io::Write;
use std::path::Path;
use std::time::Duration;
use tokio::signal::unix::{SignalKind, signal};

pub fn init(
    out: &mut impl Write,
    monitor: &Monitor,
    a: &ArgMatches,
    mode: crate::Mode,
) -> Result<u8> {
    let path = monitor.path();
    let dir = path
        .parent()
        .filter(|s| !s.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    ensure!(
        !dir.is_symlink() && !path.is_symlink(),
        "Refusing a linked catalog"
    );
    if monitor.is_demo() {
        ensure!(path.is_absolute(), "Expected an absolute HOME");
    }
    if mode == crate::Mode::Preview
        && let Some(home) = std::env::var_os("HOME")
    {
        let live = Path::new(&home).join(".config/fleet/hosts.json");
        ensure!(
            path != live
                && !(path.exists()
                    && live.exists()
                    && path.canonicalize()? == live.canonicalize()?),
            "Refusing to overwrite the installed Fleet catalog"
        );
    }
    let contents = if monitor.is_demo() {
        include_str!("../../../cli/next-hosts.json")
    } else {
        include_str!("../../../hosts.example.json")
    };
    std::fs::create_dir_all(dir)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(contents.as_bytes())?;
    if a.get_flag("force") {
        temp.persist(path)?;
    } else {
        temp.persist_noclobber(path)
            .context("Cannot create catalog. Check the destination or use --force")?;
    }
    if a.get_flag("json") {
        writeln!(
            out,
            "{}",
            json!({"ok":true,"config":path,"hosts":monitor.hosts()?.len()})
        )?;
    } else {
        writeln!(out, "Created starter config at {}", path.display())?;
    }
    Ok(0)
}

pub async fn show(out: &mut impl Write, m: &Monitor, a: &ArgMatches) -> Result<u8> {
    let interval = Duration::try_from_secs_f64(*a.get_one::<f64>("interval").unwrap())?
        .max(Duration::from_secs(1));
    let query = Query {
        names: args::strings(a, "hosts"),
        include_rex: !a.get_flag("no-rex"),
        timeout: Duration::from_secs(number(a, "timeout", 6)),
        ..Default::default()
    };
    let mut term = signal(SignalKind::terminate())?;
    tokio::select! {
        result=async{
            loop{
                let rows=m.snapshot(query.clone()).await?;
                write!(out,"\x1b[2J\x1b[H")?;
                render::table(out,&rows)?;
                writeln!(out,"Refreshing every {}s — press Ctrl-C to exit",interval.as_secs_f64())?;
                out.flush()?;
                tokio::time::sleep(interval).await;
            }
        }=>result,
        _=tokio::signal::ctrl_c()=>Ok(0),
        _=term.recv()=>Ok(0)
    }
}
