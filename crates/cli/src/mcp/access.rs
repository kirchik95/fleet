//! Scope every read to configured workers and launches from this local source directory.
use crate::{
    client::{Client, validate_id},
    jobs, watch,
};
use anyhow::{Context, Result, bail, ensure};
use fleet_core::{HostConfig, HostStatus, monitor::Query, ssh_failure::SshFailure};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs::File;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::Path;
use std::process::Stdio;
use tokio::io::AsyncReadExt;

pub(super) fn valid_host(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 128 && !name.chars().any(char::is_control)
}

pub(super) async fn read(
    c: &Client<'_>,
    project: &Path,
    tool: &str,
    host: Option<&str>,
    job: Option<&str>,
) -> Result<Value> {
    ensure!(
        project.is_dir() && project.canonicalize()? == project,
        "Project changed"
    );
    let catalog = c.monitor.hosts()?;
    let hosts = catalog
        .iter()
        .filter(|w| {
            let name = &w.config.name;
            // Monitor accepts aliases. Never let a different worker's alias select a denied machine.
            host.is_none_or(|wanted| wanted == name.as_str())
                && valid_host(name)
                && w.matches(name)
                && w.config.allows_project(project)
                && catalog.iter().filter(|other| other.matches(name)).count() == 1
        })
        .map(|w| &w.config)
        .collect::<Vec<_>>();
    if tool == "fleet_status" {
        return status(c, project, &hosts).await;
    }
    let h = hosts.first().context("Worker unavailable")?;
    let ids = indexed(c, h, project)?;
    if tool == "fleet_jobs" {
        return list(c, project, h, &ids).await;
    }
    let id = job
        .filter(|id| ids.contains(*id))
        .context("Job unavailable")?;
    match tool {
        "fleet_tests" => {
            let result = watch::completed(c, h, id).await?;
            // Only the one-second observation expires. The job keeps running.
            let status = if result["status"] == "timeout" {
                "running"
            } else {
                "finished"
            };
            let mut answer = json!({"host":h.name,"job_id":id,"status":status,
                "exit_code":result["exit_code"],"timed_out":result["timed_out"] == true,
                "stopped":result["stopped"] == true});
            if let Some(tests) = result.get("tests")
                && tests["framework"].as_str().is_some_and(|s| s.len() <= 64)
            {
                // Failure names can include arbitrary user data.
                for field in [
                    "framework",
                    "passed",
                    "failed",
                    "skipped",
                    "filtered_out",
                    "no_tests",
                    "measured",
                ] {
                    if let Some(value) = tests.get(field) {
                        answer["tests"][field] = value.clone();
                    }
                }
            }
            Ok(answer)
        }
        "fleet_logs" if c.a.get_flag("logs") => tail(c, h, id).await,
        _ => bail!("Unsupported tool"),
    }
}

async fn status(c: &Client<'_>, project: &Path, hosts: &[&HostConfig]) -> Result<Value> {
    const LIMIT: usize = 32;
    if hosts.is_empty() {
        // An empty Query::names would poll the entire catalog.
        return Ok(json!({"hosts":[],"truncated":false}));
    }
    let rows = c
        .monitor
        .snapshot(Query {
            names: hosts.iter().take(LIMIT).map(|h| h.name.clone()).collect(),
            project_dir: Some(project.to_owned()),
            skip_docker: true,
            ..Default::default()
        })
        .await?;
    let mut data = Vec::new();
    for (row, host) in rows.iter().zip(hosts) {
        let h = &row.host;
        ensure!(h.name == host.name && h.ssh == host.ssh, "Worker changed");
        let mut row = json!({"host":h.name,"reachable":h.reachable,"state":h.state,
            "max_jobs":h.max_jobs,"occupied_slots":h.occupied_slots(),"cpu_pct":h.cpu_pct});
        add_last_try(&mut row, h);
        data.push(row);
    }
    Ok(json!({"hosts":data,"truncated":hosts.len()>LIMIT}))
}

/// The daemon can report an attempt of a minute ago. The words of SSH stay out: they can contain
/// an address and a user name.
fn add_last_try(row: &mut Value, h: &HostStatus) {
    if let Some(seconds) = h.last_try_s {
        let failure = h.error.as_deref().and_then(SshFailure::find);
        row["error"] = failure.map_or("no answer", SshFailure::reason).into();
        row["last_try_s"] = seconds.into();
    }
}

async fn list(
    c: &Client<'_>,
    project: &Path,
    h: &HostConfig,
    ids: &HashSet<String>,
) -> Result<Value> {
    let row = c
        .monitor
        .jobs(Query {
            names: vec![h.name.clone()],
            project_dir: Some(project.to_owned()),
            history: 50,
            skip_docker: true,
            ..Default::default()
        })
        .await?
        .pop()
        .context("No reading")?;
    let worker = row.host;
    ensure!(
        h.name == worker.name && h.ssh == worker.ssh,
        "Worker changed"
    );
    let active = worker
        .jobs
        .iter()
        .filter(|j| ids.contains(&j.id))
        .map(|j| json!({"job_id":j.id,"status":"running","elapsed_s":j.elapsed_s}));
    let history = worker.history.iter().filter(|j| ids.contains(&j.id))
        .map(|j| json!({"job_id":j.id,"status":"finished","duration_s":j.duration_s,"exit_code":j.exit_code}));
    let jobs = active.chain(history).take(100).collect::<Vec<_>>();
    let mut row = json!({"host":h.name,"reachable":worker.reachable,"jobs":jobs});
    add_last_try(&mut row, &worker);
    Ok(row)
}

/// Bound the local scan. A legacy record, an incomplete append or a different catalog
/// cannot grant access. The caller cannot select a different path in a tool request.
fn indexed(c: &Client<'_>, h: &HostConfig, project: &Path) -> Result<HashSet<String>> {
    const LIMIT: u64 = 4 * 1024 * 1024;
    let mut file = match File::open(jobs::index(c)?) {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(HashSet::new()),
        Err(e) => return Err(e.into()),
    };
    let metadata = file.metadata()?;
    ensure!(metadata.is_file(), "Invalid index");
    let start = metadata.len().saturating_sub(LIMIT);
    file.seek(SeekFrom::Start(start))?;
    let mut data = Vec::new();
    file.take(LIMIT).read_to_end(&mut data)?;
    let config = json!(c.monitor.path().canonicalize()?);
    let dir = project.to_str().context("Invalid path")?;
    let mut ids = HashSet::new();
    for line in data
        .split_inclusive(|&b| b == b'\n')
        .skip(usize::from(start > 0))
    {
        if line.ends_with(b"\n")
            && let Ok(row) = serde_json::from_slice::<Value>(line)
            && row["config"] == config
            && row["host"] == h.name
            && row["ssh"] == h.ssh
            && row["sync_dir"] == dir
            && row["joined"] != true
            && let Some(id) = row["id"].as_str().filter(|s| validate_id(s).is_ok())
        {
            ids.insert(id.to_owned());
        }
    }
    Ok(ids)
}

/// A line can have any size. Limit bytes on both sides of SSH, even for one long line.
async fn tail(c: &Client<'_>, h: &HostConfig, id: &str) -> Result<Value> {
    const LIMIT: usize = 8192;
    validate_id(id)?;
    let script = format!(
        r#"state="$HOME/.local/state/fleet"
dir="$state/logs"
file="$dir/{id}.log"
[ ! -L "$state" ] && [ ! -L "$dir" ] && [ ! -L "$file" ] && [ -f "$file" ] && tail -c {} "$file""#,
        LIMIT + 1
    );
    let mut child = c
        .ssh(h, &script)?
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut bytes = Vec::new();
    child
        .stdout
        .take()
        .context("Missing stdout")?
        .take((LIMIT + 2) as u64)
        .read_to_end(&mut bytes)
        .await?;
    ensure!(
        bytes.len() <= LIMIT + 1 && child.wait().await?.success(),
        "Log unavailable"
    );
    let truncated = bytes.len() > LIMIT;
    let log = String::from_utf8_lossy(&bytes[bytes.len().saturating_sub(LIMIT)..]);
    Ok(json!({"host":h.name,"job_id":id,"truncated":truncated,"log":log}))
}
