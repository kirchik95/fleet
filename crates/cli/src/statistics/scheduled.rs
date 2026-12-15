//! An explicit request saves one local summary. No command, destination or worker
//! address comes from the request. Stopping the monitor never starts it again.
use super::*;
use fleet_core::monitor::{Monitor, daemon::Endpoint, timestamp};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::NamedTempFile;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    days: u32,
    due: i64,
}

impl Request {
    fn output(&self, pending: &Path) -> PathBuf {
        pending.with_extension(format!("{}.txt", self.due))
    }
}

pub(super) fn schedule(c: &Client<'_>, out: Writer<'_>, ep: &Endpoint, days: u32) -> Result<u8> {
    ensure!(matches!(days, 1 | 7), "Compare 1 or 7 days");
    let pending = ep
        .comparison_request()
        .context("Use an existing local monitor directory")?;
    let request = Request {
        days,
        due: timestamp() + i64::from(days) * 86400,
    };
    let output = request.output(&pending);
    let mut tmp = NamedTempFile::new_in(pending.parent().unwrap())?;
    serde_json::to_writer(&mut tmp, &request)?;
    tmp.persist_noclobber(&pending)
        .context("Cannot schedule comparison. Check for an existing request")?;
    let reply = serde_json::json!({"ok":true,"days":days,"due":request.due,"pending":pending,"output":output});
    c.emit(
        out,
        &reply,
        format!(
            "The running monitor will save {} after {days} days. Remove {} to cancel.",
            output.display(),
            pending.display()
        ),
    )?;
    Ok(0)
}

pub(crate) async fn monitor_reports(monitor: &Monitor, endpoint: &Endpoint) {
    let mut timer = tokio::time::interval(Duration::from_secs(60));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        timer.tick().await;
        let Ok(pending) = endpoint.comparison_request() else {
            continue;
        };
        if !pending.exists() {
            continue;
        }
        let (monitor, ep) = (monitor.clone(), endpoint.clone());
        if let Ok(Err(err)) =
            tokio::task::spawn_blocking(move || save_due(&monitor, &ep, timestamp())).await
        {
            eprintln!("Fleet comparison: {err}");
        }
    }
}

fn save_due(monitor: &Monitor, ep: &Endpoint, now: i64) -> Result<()> {
    let pending = ep.comparison_request()?;
    let meta = pending.symlink_metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= 256,
        "Invalid pending comparison"
    );
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&pending)?;
    let request: Request = serde_json::from_reader(file)?;
    ensure!(request.due > 0, "Invalid report date");
    if request.due > now {
        return Ok(());
    }
    let output = request.output(&pending);
    let hosts = monitor
        .hosts()?
        .into_iter()
        .map(|m| m.config)
        .collect::<Vec<_>>();
    // Keep the original boundary if the computer was asleep at the due time.
    let (a, b) = ep.compare_at(&hosts, request.days, request.due, true)?;
    let mut tmp = NamedTempFile::new_in(pending.parent().unwrap())?;
    let end = chrono::DateTime::from_timestamp(request.due, 0).context("Invalid report date")?;
    writeln!(tmp, "Fleet · period ending {}", end.to_rfc3339())?;
    compare::write_summary(&mut tmp, &a, &b)?;
    if std::fs::symlink_metadata(&pending)
        .is_ok_and(|m| m.is_file() && m.ino() == meta.ino() && m.dev() == meta.dev())
    {
        tmp.persist_noclobber(output)?;
        std::fs::remove_file(pending)?;
    }
    Ok(())
}
