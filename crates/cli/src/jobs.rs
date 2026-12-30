use crate::{args, client::*, demo, transfer, watch};
use anyhow::{Context, Result, bail, ensure};
use clap::ArgMatches;
use fleet_core::{
    HistoryJob, HostConfig, Language,
    cli::JobIssue,
    monitor::{
        Query,
        daemon::{
            self, Endpoint,
            protocol::{ReadQuery, ReadReply},
        },
        timestamp,
    },
};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::Duration;
use tokio::task::JoinSet;
use tokio::time::sleep;

pub async fn list(c: &Client<'_>, out: Writer<'_>) -> Result<u8> {
    let mut names = args::strings(c.a, "hosts");
    names.extend(args::strings(c.a, "host"));
    let query = Query {
        names,
        history: number(c.a, "history", 0) as usize,
        timeout: Duration::from_secs(5),
        ..Default::default()
    };
    let selected = |j: &&Value| {
        !c.a.get_flag("mine")
            || if c.session().is_empty() {
                j["caller"] == c.caller()
            } else {
                j["session"] == c.session()
            }
    };
    let rows = c.monitor.jobs(query).await?;
    let mut data = Vec::new();
    let mut any = false;
    let mut silent = false;
    for row in &rows {
        let h = &row.host;
        let jobs: Vec<_> = row.raw_jobs().iter().filter(selected).collect();
        let history: Vec<_> = row.raw_history().iter().filter(selected).collect();
        if c.json {
            let mut row =
                json!({"host":h.name,"reachable":h.reachable,"jobs":jobs,"history":history});
            if let Some(seconds) = h.last_try_s {
                row["error"] = json!(h.error);
                row["last_try_s"] = seconds.into();
            }
            data.push(row);
            continue;
        }
        if !h.reachable {
            // Scripts read the IDs from stdout. A worker without an answer may still run jobs.
            silent = true;
            let why = crate::render::failure(h, "no answer");
            eprintln!(
                "fleet: {} did not answer, its jobs are unknown: {why}",
                h.name
            );
        }
        if c.a.get_flag("id-only") {
            for j in jobs {
                if rows.len() > 1 {
                    write!(out, "{} ", h.name)?;
                }
                writeln!(out, "{}", j["id"].as_str().unwrap_or_default())?;
            }
        } else {
            for j in jobs.iter().chain(&history) {
                any = true;
                let locks = j
                    .get("locks")
                    .and_then(|v| Vec::<String>::deserialize(v).ok())
                    .unwrap_or_default();
                let state = j["exit_code"]
                    .as_i64()
                    .map(|rc| format!("exit={rc}{}", stopped(j)))
                    .unwrap_or("running".into());
                writeln!(
                    out,
                    "{}  {}  {state}  {}{}",
                    h.name,
                    j["id"].as_str().unwrap_or("?"),
                    j["label"].as_str().unwrap_or(""),
                    crate::render::locks(&locks)
                )?;
            }
        }
    }
    if c.json {
        writeln!(out, "{}", json!({"ok":true,"hosts":data}))?;
    } else if !any && !silent && !c.a.get_flag("id-only") {
        writeln!(out, "No active jobs.")?;
    }
    Ok(0)
}

pub(crate) fn index(c: &Client<'_>) -> Result<PathBuf> {
    let root = if let Some(dir) = c.path("state-dir") {
        dir.to_owned()
    } else {
        let home = std::env::var_os("HOME").context("Missing HOME")?;
        PathBuf::from(home).join(".config/fleet-next/index")
    };
    let path = root.join(match c.mode {
        crate::Mode::Fleet => "client-jobs.jsonl",
        crate::Mode::Preview => "jobs.jsonl",
    });
    ensure!(
        !root.is_symlink() && !path.is_symlink(),
        "Refusing a linked job index"
    );
    Ok(path)
}

pub fn record(
    c: &Client<'_>,
    host: &HostConfig,
    meta: &Value,
    sync_dir: Option<&Path>,
) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let path = index(c)?;
    std::fs::create_dir_all(path.parent().unwrap())?;
    let mut file = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(path)?;
    file.lock()?;
    // Keep each append in a single write. Older clients also append here.
    let mut row = json!({"id":meta["id"],"host":host.name,"ssh":host.ssh,
        "caller":c.caller(),"project":meta["project"],"label":meta["label"],"bg":meta["bg"],
        "session":c.session(),"ts":timestamp(),"config":c.monitor.path().canonicalize()?});
    // The local path belongs only in this private index. Neither the worker nor the
    // editable --project label can grant MCP access. Attachments grant no new access.
    if let Some(dir) = sync_dir.and_then(Path::to_str)
        && fleet_core::settings::mcp(c.monitor.path())
    {
        row["sync_dir"] = dir.into();
    }
    // `join` names a job that an identical launch may attach to. `joined` marks such an attachment.
    for key in ["join", "joined"] {
        if let Some(v) = meta.get(key) {
            row[key] = v.clone();
        }
    }
    file.write_all(format!("{row}\n").as_bytes())?;
    Ok(())
}

/// Where lock files for shared launches live, next to the job index.
pub(crate) fn join_dir(c: &Client<'_>) -> Result<PathBuf> {
    Ok(index(c)?.with_file_name("join"))
}

/// The newest job from this computer that an identical launch may attach to.
pub(crate) fn joinable(
    c: &Client<'_>,
    key: &str,
    max_age_s: i64,
) -> Result<Option<(HostConfig, String)>> {
    let oldest = timestamp() - max_age_s;
    let Some(entry) = entries(c)?
        .into_iter()
        .rev()
        .find(|j| j["join"] == key && j["ts"].as_i64().is_some_and(|ts| ts >= oldest))
    else {
        return Ok(None);
    };
    let (Some(host), Some(id)) = (entry["host"].as_str(), entry["id"].as_str()) else {
        return Ok(None);
    };
    // A renamed or replaced worker no longer holds this job.
    Ok(c.host(host)
        .ok()
        .filter(|h| entry["ssh"] == h.ssh && validate_id(id).is_ok())
        .map(|h| (h, id.to_owned())))
}

pub(crate) fn entries(c: &Client<'_>) -> Result<Vec<Value>> {
    if c.monitor.is_demo() {
        let mut state = demo::state(c)?;
        return Ok(std::mem::take(state["jobs"].as_array_mut().unwrap()));
    }
    let file = match File::open(index(c)?) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e.into()),
    };
    let config = json!(c.monitor.path().canonicalize()?);
    let mut rows = Vec::new();
    for line in BufReader::new(file).lines() {
        if let Ok(entry) = serde_json::from_str::<Value>(&line?)
            && entry["id"].is_string()
            && entry["host"].is_string()
            && (entry["config"] == config || legacy_entry(c, &entry))
        {
            rows.push(entry);
        }
    }
    Ok(rows)
}

// The legacy index does not store the catalog path or the SSH alias. Never apply this
// exception to a native record whose worker has since been replaced.
fn legacy_entry(c: &Client<'_>, entry: &Value) -> bool {
    c.mode == crate::Mode::Fleet && entry.get("config").is_none() && entry.get("ssh").is_none()
}

/// What one worker says about a job. No answer does not mean that the job is not there.
enum Answer {
    Found {
        host: Box<HostConfig>,
        finished: bool,
    },
    Absent,
    Silent(String),
}

/// Keeps `unmarked` until the worker has answered or the daemon has called it unreachable.
async fn ask(
    script: tokio::process::Command,
    endpoint: Option<Endpoint>,
    h: HostConfig,
    id: String,
    unmarked: tokio::sync::watch::Receiver<()>,
) -> Answer {
    if let Some(endpoint) = endpoint {
        match endpoint.lookup(&h, ReadQuery::Exists { id }).await {
            daemon::Answer::Fresh(ReadReply::Exists { found: true }) => {
                return Answer::Found {
                    host: h.into(),
                    finished: false,
                };
            }
            daemon::Answer::Fresh(ReadReply::Exists { found: false }) => return Answer::Absent,
            // The worker can be back by now, so SSH asks it again.
            daemon::Answer::Unreachable { .. } => drop(unmarked),
            _ => {}
        }
    }
    // ssh itself ends with 255.
    match capture(script, None, 6).await.map(|o| o.status.code()) {
        Ok(Some(code @ (0 | 3))) => Answer::Found {
            host: h.into(),
            finished: code == 3,
        },
        Ok(Some(1)) => Answer::Absent,
        _ => Answer::Silent(h.name),
    }
}

/// Ends when a read may take this job without the workers that have not answered yet.
///
/// The record of a finished job is the same on every copy of a worker. A copy that was made during
/// the job never gets the result, and a stop belongs to one copy only. Then this never ends.
///
/// Two workers can also have different jobs with one ID. So only a worker that the daemon has
/// called unreachable gets the short time. `unmarked` closes when there is no other one left.
async fn objections(
    endpoint: Option<Endpoint>,
    h: HostConfig,
    id: String,
    mut finished: bool,
    unmarked: &tokio::sync::watch::Sender<()>,
) {
    if let Some(endpoint) = endpoint.filter(|_| !finished)
        && let Some(ReadReply::Manifest { job }) =
            endpoint.read(&h, ReadQuery::Manifest { id }).await
    {
        finished = job["exit_code"] != 137 && job["stopped"] != true;
    }
    if finished {
        unmarked.closed().await;
        sleep(Duration::from_millis(300)).await;
    } else {
        std::future::pending().await
    }
}

/// Finds the worker with this job. Copies of a worker share IDs, so a second match is an error.
/// `all`: act only after an answer from every worker.
async fn locate(c: &Client<'_>, id: &str, all: bool) -> Result<HostConfig> {
    ensure!(!c.monitor.is_demo(), "Unknown simulation job");
    let script = format!(
        r#"S="$HOME/.local/state/fleet"
[ ! -f "$S/results/{id}.json" ] || grep -Eq '"exit_code":137[,}}]|"stopped":true' "$S/results/{id}.json" || exit 3
[ -f "$S/jobs/{id}.json" ] || [ -f "$S/results/{id}.json" ] || [ -f "$S/logs/{id}.log" ] || [ -f "$S/jobs/{id}.starting" ]"#
    );
    let mut pending = JoinSet::new();
    let (unmarked, held) = tokio::sync::watch::channel(());
    for h in c.hosts(&[])? {
        let script = c.ssh(&h, &script)?;
        pending.spawn(ask(script, c.endpoint(), h, id.to_owned(), held.clone()));
    }
    drop(held);
    let mut found = None;
    let mut silent = Vec::new();
    let mut enough: Pin<Box<dyn Future<Output = ()> + Send>> = Box::pin(std::future::pending());
    while !pending.is_empty() {
        let answer = tokio::select! {
            biased;
            Some(answer) = pending.join_next() => answer?,
            () = &mut enough => break,
        };
        match answer {
            Answer::Found { host, finished } => {
                ensure!(
                    found.is_none(),
                    "Multiple workers know this ID. Specify a host."
                );
                if !all {
                    let h = HostConfig::clone(&host);
                    let id = id.to_owned();
                    enough = Box::pin(objections(c.endpoint(), h, id, finished, &unmarked));
                }
                found = Some(*host);
            }
            Answer::Absent => {}
            Answer::Silent(name) => silent.push(name),
        }
    }
    silent.sort();
    let silent = silent.join(", ");
    let Some(h) = found else {
        ensure!(!silent.is_empty(), "Job {id} not found on any host");
        bail!("Job {id} not found. No answer from {silent}, the job can be there");
    };
    ensure!(
        !all || silent.is_empty(),
        "Job {id} is on {name}. No answer from {silent}, the same ID can be there too. \
         Nothing was stopped. To stop the job on {name}, run: fleet kill {name} {id}",
        name = h.name
    );
    Ok(h)
}

async fn resolve(c: &Client<'_>, action: &str) -> Result<(HostConfig, String, Option<String>)> {
    let mut refs = args::strings(c.a, "ref").into_iter().peekable();
    let last = c.a.get_flag("last");
    let (host, id) = if last {
        ensure!(
            action != "kill" || !c.session().is_empty(),
            "kill --last requires --session"
        );
        let entry = entries(c)?
            .into_iter()
            .rev()
            .find(|j| c.session().is_empty() || j["session"] == c.session())
            .context("No recent job for this session")?;
        let host = c.host(entry["host"].as_str().context("Missing host")?)?;
        ensure!(
            c.monitor.is_demo() || legacy_entry(c, &entry) || entry["ssh"] == host.ssh,
            "Worker alias changed. Specify an explicit ID."
        );
        (
            host,
            entry["id"].as_str().context("Missing job ID")?.to_owned(),
        )
    } else {
        let first = refs.next().context("Job ID is required (or pass --last)")?;
        if refs.peek().is_some() && c.monitor.hosts()?.iter().any(|h| h.matches(&first)) {
            (c.host(&first)?, refs.next().unwrap())
        } else {
            ensure!(
                refs.len() <= usize::from(action == "pull"),
                "Unknown host: {first}"
            );
            validate_id(&first)?;
            let found = entries(c)?
                .into_iter()
                .rev()
                .find(|j| j["id"] == first)
                .and_then(|e| {
                    c.host(e["host"].as_str()?)
                        .ok()
                        .filter(|h| c.monitor.is_demo() || legacy_entry(c, &e) || e["ssh"] == h.ssh)
                });
            (
                match found {
                    Some(h) => h,
                    None => locate(c, &first, action == "kill").await?,
                },
                first,
            )
        }
    };
    validate_id(&id)?;
    let dest = if action == "pull" { refs.next() } else { None };
    ensure!(refs.next().is_none(), "Too many arguments");
    Ok((host, id, dest))
}

pub fn filter(a: &ArgMatches) -> Result<Option<Regex>> {
    a.get_one::<String>("grep")
        .map(|s| Regex::new(s))
        .transpose()
        .context("Invalid --grep")
}
pub async fn stop(c: &Client<'_>, h: &HostConfig, id: &str) -> Result<String> {
    validate_id(id)?;
    if c.monitor.is_demo() {
        demo::stop(c, &h.name, id)?;
        return Ok("simulated".into());
    }
    let script = include_str!("worker/kill.sh").replace("@@q_jid@@", &quote(id));
    checked(c.remote(h, &script, 30).await?).context("Cannot stop job")
}
pub async fn action(c: &mut Client<'_>, action: &str, out: Writer<'_>) -> Result<u8> {
    let (h, id, dest) = resolve(c, action).await?;
    c.stage = match action {
        "kill" => "kill",
        "pull" => "pull",
        "wait" => "wait",
        _ => "logs",
    };
    match action {
        "kill" => {
            if c.a.get_flag("last") && !c.monitor.is_demo() {
                let script = format!(r#"cat "$HOME/.local/state/fleet/jobs/{id}.json""#);
                let body = checked(c.remote(&h, &script, 6).await?)
                    .context("Cannot confirm session. Specify the host and job ID.")?;
                let job: Value = serde_json::from_str(&body)?;
                ensure!(
                    job["id"] == id && job["session"] == c.session(),
                    "Worker job does not belong to this session"
                );
            }
            let detail = stop(c, &h, &id).await?;
            let mut data = json!({"ok":true,"host":h.name,"job_id":id,"detail":detail});
            if c.monitor.is_demo() {
                data["simulated"] = true.into();
            }
            c.emit(out, &data, format!("Killed {id} on {} ({detail})", h.name))?;
        }
        "pull" => {
            ensure!(!c.monitor.is_demo(), "Simulated jobs have no artifacts");
            let to = c.a.get_one::<String>("to");
            ensure!(
                to.is_none() || dest.is_none(),
                "Specify only one destination"
            );
            let dest = to.or(dest.as_ref()).map_or("fleet-out", String::as_str);
            let result = transfer::pull(
                c,
                &h,
                &id,
                dest,
                number(c.a, "max-mb", 500),
                c.a.get_flag("overwrite"),
            )
            .await?;
            c.emit(out, &result, result["dest"].as_str().unwrap_or(""))?;
        }
        _ if c.monitor.is_demo() => {
            return demo::observe(c, &h.name, &id, action == "logs", out).await;
        }
        "logs" => return watch::logs(c, &h, &id, out).await,
        "wait" => {
            // A failed observation must retain the resolved pair, including for --last.
            c.extra["host"] = json!(h.name);
            c.extra["job_id"] = json!(id);
            let mut result = watch::wait(c, &h, &id, out, false).await?;
            let rc = result["exit_code"].as_u64().unwrap_or(124) as u8;
            let info = if result["status"] == "timeout" {
                diagnose(&mut result, JobIssue::WaitTimeout);
                format!("Timeout waiting for {id} on {}", h.name)
            } else {
                format!("Finished {id} on {}: exit={rc}{}", h.name, stopped(&result))
            };
            c.emit(out, &result, info)?;
            if !c.json {
                explain(&result);
            }
            if !c.json
                && let Some(s) = result["tail"].as_str().filter(|t| !t.is_empty())
            {
                writeln!(out, "--- tail ---\n{s}")?;
            }
            return Ok(rc);
        }
        _ => bail!("Unknown command"),
    }
    Ok(0)
}

pub fn diagnose(data: &mut Value, issue: JobIssue) {
    if let (Some(host), Some(id)) = (data["host"].as_str(), data["job_id"].as_str()) {
        data["diagnostic"] = json!({
            "kind": issue,
            "message": issue.message(Language::En),
            "next_step": issue.next_step(host, id),
        });
    }
}

pub fn explain(data: &Value) {
    let diagnostic = &data["diagnostic"];
    if let (Some(message), Some(step)) = (
        diagnostic["message"].as_str(),
        diagnostic["next_step"].as_str(),
    ) {
        eprintln!("fleet: {message}\n  {step}");
    }
}

/// `fleet kill` or Ctrl-C ended the job. Workers with an older agent do not report it.
pub fn stopped(job: &Value) -> &'static str {
    if job["stopped"] == true {
        " (stopped by fleet kill)"
    } else {
        ""
    }
}

pub fn summary(h: &str, id: &str, mut job: Value, tail: &str, verbose: bool) -> Result<Value> {
    let rc = job["exit_code"]
        .as_u64()
        .filter(|rc| *rc <= 255)
        .context("Invalid worker exit code")?;
    ensure!(job["id"] == id, "Unexpected job in worker result");
    let count = job["artifacts"].as_array().map_or(0, Vec::len);
    if !verbose {
        job.as_object_mut().unwrap().remove("artifacts");
    }
    let out_dir = job["out_dir"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| format!("~/.local/state/fleet/out/{id}"));
    let mut data = json!({"ok":rc==0,"host":h,"job_id":id,"status":"finished","exit_code":rc,
        "duration_s":job["duration_s"].as_i64().unwrap_or_default(),"artifacts_count":count,"out_dir":out_dir,"tail":tail});
    if rc != 0 {
        data["stage"] = job["failed_stage"].as_str().unwrap_or("run").into();
    }
    let issue = HistoryJob::deserialize(&job)
        .map(|job| job.issue())
        .unwrap_or_else(|_| (rc != 0).then_some(JobIssue::Unknown));
    if let Some(issue) = issue {
        diagnose(&mut data, issue);
    }
    // Keep the legacy timed_out field even when a missing duration leaves
    // only a subsequent artifact failure (or no cause) to diagnose.
    if issue == Some(JobIssue::JobTimeout)
        || (matches!(issue, Some(JobIssue::Unknown | JobIssue::Artifacts))
            && rc == 124
            && job["timed_out"].is_null()
            && job["timeout_s"].as_u64().is_some_and(|s| s > 0)
            && job["duration_s"].is_null())
    {
        data["timed_out"] = true.into();
    }
    for key in ["commit", "dirty", "stopped"] {
        if let Some(v) = job.get(key) {
            data[key] = v.clone();
        }
    }
    data["job"] = job;
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_legacy_timeout_survives_an_artifact_hash_failure() {
        let mut job = json!({"id":"a","exit_code":124,"timeout_s":30,"artifact_error":true});
        let report = |job: &Value| {
            let result = summary("w1", "a", job.clone(), "", false).unwrap();
            assert_eq!(result["exit_code"], 124);
            assert_eq!(result["job"]["artifact_error"], true);
            result
        };
        let missing_duration = report(&job);
        assert_eq!(missing_duration["timed_out"], true);
        assert_eq!(missing_duration["diagnostic"]["kind"], "artifacts");

        job["duration_s"] = 29.into();
        assert!(report(&job).get("timed_out").is_none());
        job["duration_s"] = 31.into();
        let legacy = report(&job);
        assert_eq!(legacy["timed_out"], true);
        assert_eq!(legacy["diagnostic"]["kind"], "job_timeout");

        job["timed_out"] = false.into();
        job["failed_stage"] = "run".into();
        let command = report(&job);
        assert!(command.get("timed_out").is_none());
        assert_eq!(command["diagnostic"]["kind"], "command");
    }

    #[test]
    fn a_timeout_marker_disambiguates_a_slow_cleanup_after_exit_124() {
        let mut job = json!({"id":"a","exit_code":124,"timeout_s":1,"duration_s":3,
            "failed_stage":"run","timed_out":false});
        let result = summary("w1", "a", job.clone(), "", false).unwrap();
        assert_eq!(result["diagnostic"]["kind"], "command");
        assert!(result.get("timed_out").is_none());
        job["timed_out"] = true.into();
        let result = summary("w1", "a", job, "", false).unwrap();
        assert_eq!(result["diagnostic"]["kind"], "job_timeout");
        assert_eq!(result["timed_out"], true);
    }

    #[test]
    fn the_limit_is_the_cause_only_when_the_job_ran_for_the_whole_limit() {
        let report = |seconds: Value, limit: u64, rc: u8| {
            let mut job = json!({"id":"a","exit_code":rc,"timeout_s":limit});
            if !seconds.is_null() {
                job["duration_s"] = seconds;
            }
            summary("w1", "a", job, "", false).unwrap()
        };
        assert_eq!(report(json!(30), 30, 124)["timed_out"], true);
        assert_eq!(report(json!(41), 30, 124)["timed_out"], true);
        // A record without a duration keeps the former rule.
        assert_eq!(report(Value::Null, 30, 124)["timed_out"], true);
        assert_eq!(
            report(Value::Null, 30, 124)["diagnostic"]["kind"],
            "unknown"
        );
        for (seconds, limit, rc) in [(29, 30, 124), (0, 30, 124), (30, 0, 124), (30, 30, 1)] {
            let data = report(json!(seconds), limit, rc);
            assert!(data.get("timed_out").is_none(), "{data}");
            assert_eq!(data["exit_code"], rc);
        }
    }
}
