//! Audits run concurrently. All destructive actions require explicit, validated targets.
mod doctor;
use crate::{args, client::*, demo};
use anyhow::{Context, Result, bail, ensure};
use fleet_core::{MutagenIssue, cli::parse_mutagen_issues, monitor::Query};
use serde_json::json;
use std::collections::BTreeSet;
use std::time::Duration;
use tokio::{process::Command, task::JoinSet};

pub(crate) async fn batch(
    c: &Client<'_>,
    names: &[String],
    script: &str,
    secs: u64,
) -> Result<Vec<(String, Result<String>)>> {
    let mut tasks = JoinSet::new();
    for (i, h) in c.hosts(names)?.into_iter().enumerate() {
        let cmd = c.ssh(&h, script)?;
        tasks.spawn(async move { (i, h.name, capture(cmd, None, secs).await.and_then(checked)) });
    }
    let mut rows = Vec::new();
    while let Some(r) = tasks.join_next().await {
        rows.push(r?);
    }
    rows.sort_by_key(|r| r.0);
    Ok(rows.into_iter().map(|(_, h, s)| (h, s)).collect())
}
pub async fn run(c: &Client<'_>, name: &str, out: Writer<'_>) -> Result<u8> {
    match name {
        "container" => container(c, out).await,
        "clean" => clean(c, out).await,
        "doctor" if !c.monitor.is_demo() => doctor::run(c, out).await,
        "gc" if !c.monitor.is_demo() => gc(c, out).await,
        _ => bail!("{name} needs an explicit --config and --ssh"),
    }
}

async fn container(c: &Client<'_>, out: Writer<'_>) -> Result<u8> {
    let target = value(c.a, "host");
    let ids: BTreeSet<_> = args::strings(c.a, "ids").into_iter().collect();
    let remove = value(c.a, "action") == "remove";
    ensure!(
        !remove || c.a.get_flag("confirm"),
        "Removal requires --confirm"
    );
    ensure!(
        ids.iter().all(|id| id.len() == 64
            && id
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())),
        "Expected full container IDs"
    );
    let _guard = if c.monitor.is_demo() {
        Some(demo::lock(c)?)
    } else {
        None
    };
    let mut hosts = c.hosts(&[])?.into_iter().filter(|h| h.ssh == target);
    let host = hosts.next().context("Missing container target")?;
    ensure!(hosts.next().is_none(), "Ambiguous container target");
    let rows = c
        .monitor
        .snapshot(Query {
            names: vec![host.name.clone()],
            ..Default::default()
        })
        .await?;
    let h = &rows.first().context("Missing container target")?.host;
    ensure!(
        h.reachable
            && h.ssh == host.ssh
            && ids.iter().all(|id| h
                .containers
                .iter()
                .any(|v| !v.protected && v.id == *id && v.stale == remove)),
        "Container selection changed. Refresh and select again"
    );
    let count = ids.len();
    if c.monitor.is_demo() {
        let mut state = demo::state(c)?;
        for id in ids {
            state["containers"][id] = if remove { "removed" } else { "stopped" }.into();
        }
        demo::save(c, &state)?;
    } else {
        let verb = if remove { "rm -f" } else { "stop" };
        let script = format!(
            "export PATH=/opt/homebrew/bin:/usr/local/bin:$PATH\ndocker {verb} {}",
            ids.into_iter().collect::<Vec<_>>().join(" ")
        );
        checked(c.remote(&host, &script, 30).await?)?;
    }
    c.emit(out, &json!({"ok":true,"count":count}), count)?;
    Ok(0)
}

fn mb(kb: u64) -> f64 {
    (kb as f64 / 102.4).round() / 10.0
}
fn work_path(s: &str) -> String {
    format!("~/fleet-work/{}", s.rsplit('/').next().unwrap_or(""))
}
/// Shorten an absolute path on a worker. Cleanup touches only these two directories.
fn worker_path(s: &str) -> String {
    ["/.local/state/fleet/", "/fleet-work/"]
        .iter()
        .find_map(|dir| s.find(dir))
        .map_or_else(|| s.into(), |i| format!("~{}", &s[i..]))
}
async fn gc(c: &Client<'_>, out: Writer<'_>) -> Result<u8> {
    let names = args::strings(c.a, "hosts");
    let apply = c.a.get_flag("apply");
    let days = number(c.a, "older-than", 7);
    ensure!(days <= 365000, "Invalid --older-than");
    let keep = number(c.a, "keep-history", 500).max(1);
    let script = format!(
        "GC_DAYS={days}\nGC_APPLY={}\nGC_KEEP_HIST={keep}\n{}",
        u8::from(apply),
        include_str!("worker/gc.sh")
    );
    let mut rows = vec![];
    // A worker measures and removes one copy after another. A shorter limit would stop it halfway.
    for (host, r) in batch(c, &names, &script, 900).await? {
        let mut row = json!({"host":host,"reachable":r.is_ok(),"error":null,"logs":0,"results":0,
            "out_dirs":0,"work_dirs":[],"images":0,"history_lines":0,"freed_mb":0.0,"failed":[]});
        let mut total = 0u64;
        match r {
            Err(e) => row["error"] = e.to_string().into(),
            Ok(text) => {
                for line in text.lines() {
                    let fields: Vec<_> = line.splitn(3, '\t').collect();
                    let [kind, kb, path] = fields.as_slice() else {
                        continue;
                    };
                    let Ok(n) = kb.parse::<u64>() else { continue };
                    let key = match *kind {
                        "HIST" => {
                            row["history_lines"] = n.into();
                            continue;
                        }
                        "FAILED" => {
                            row["failed"]
                                .as_array_mut()
                                .unwrap()
                                .push(worker_path(path).into());
                            continue;
                        }
                        "LOG" => "logs",
                        "RESULT" => "results",
                        "OUT" => "out_dirs",
                        "WORK" => "work_dirs",
                        "IMAGE" => "images",
                        "BASE" => {
                            total = total.saturating_add(n);
                            continue;
                        }
                        _ => continue,
                    };
                    total = total.saturating_add(n);
                    if key == "work_dirs" {
                        row[key]
                            .as_array_mut()
                            .unwrap()
                            .push(json!({"path":work_path(path),"size_mb":mb(n)}));
                    } else {
                        row[key] = (row[key].as_u64().unwrap_or(0) + 1).into();
                    }
                }
            }
        }
        row["freed_mb"] = mb(total).into();
        if !c.json {
            if let Some(err) = row["error"].as_str() {
                writeln!(out, "{host} unavailable: {err}")?
            } else {
                writeln!(
                    out,
                    "{host} {} {} MB, {} logs, {} results, {} output directories, {} work directories, {} images",
                    if apply { "removed" } else { "would remove" },
                    row["freed_mb"],
                    row["logs"],
                    row["results"],
                    row["out_dirs"],
                    row["work_dirs"].as_array().unwrap().len(),
                    row["images"]
                )?;
                for path in row["failed"].as_array().unwrap() {
                    let path = path.as_str().unwrap_or_default();
                    writeln!(out, "  not removed: {path}")?;
                }
            }
        }
        rows.push(row);
    }
    if c.json {
        writeln!(
            out,
            "{}",
            json!({"ok":true,"applied":apply,"older_than_days":days,"hosts":rows})
        )?;
    }
    Ok(0)
}

async fn mutagen(c: &Client<'_>) -> Result<Vec<MutagenIssue>> {
    let Some(bin) = c.path("mutagen-bin") else {
        return Ok(vec![]);
    };
    let mut command = Command::new(bin);
    command.args(["sync", "list"]);
    let text = checked(capture(command, None, 6).await?)?;
    Ok(parse_mutagen_issues(&text))
}
fn reclaimable_gb(s: &str) -> f64 {
    let value = s
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_uppercase();
    for (unit, factor) in [
        ("TB", 1000.),
        ("GB", 1.),
        ("MB", 0.001),
        ("KB", 0.000001),
        ("B", 1e-9),
    ] {
        if let Some(raw) = value.strip_suffix(unit) {
            return (raw.parse::<f64>().unwrap_or_default() * factor * 100.).round() / 100.;
        }
    }
    0.
}
/// The worker ends the scan itself after `secs`. The limit on this side ends only SSH.
fn storage_script(secs: u64) -> String {
    format!("SCAN_MAX={secs}\n{}", include_str!("worker/storage.sh"))
}

struct Storage {
    state: Option<serde_json::Value>,
    work: Vec<serde_json::Value>,
    docker: Vec<serde_json::Value>,
}

/// Reads the answer of `worker/storage.sh`. An answer without all its rows is an error.
fn storage(host: &str, text: &str) -> Result<Storage> {
    let mut usage = json!({"host":host,"total_mb":0,"logs_mb":0,"out_mb":0});
    let (mut copies, mut docker) = (vec![], vec![]);
    let (mut rows, mut expected) = (0, None);
    for line in text.lines() {
        // A login shell can print lines of its own.
        let Some((kind, rest)) = line.split_once('\t') else {
            continue;
        };
        match (kind, rest.split_once('\t')) {
            ("end", None) => expected = rest.parse().ok(),
            ("docker", Some((_, table))) => {
                rows += 1;
                let cells: Vec<_> = table.split_terminator('\t').collect();
                for row in cells.chunks(3) {
                    let &[kind, size, free] = row else {
                        bail!(INCOMPLETE);
                    };
                    docker.push(json!({"host":host,"type":kind,"size":size,"reclaimable":free,"reclaimable_gb":reclaimable_gb(free)}));
                }
            }
            ("total" | "logs" | "out" | "work", Some((size, path))) => {
                rows += 1;
                if size == "-" {
                    continue;
                }
                let size: u64 = size.parse().ok().context(INCOMPLETE)?;
                if kind == "work" {
                    copies.push((size, path));
                } else {
                    usage[format!("{kind}_mb")] = mb(size).into();
                }
            }
            _ => {}
        }
    }
    ensure!(expected == Some(rows), INCOMPLETE);
    copies.sort_unstable_by(|a, b| b.cmp(a));
    copies.truncate(10);
    Ok(Storage {
        state: (usage["total_mb"] != 0).then_some(usage),
        work: copies
            .iter()
            .map(|(size, path)| json!({"host":host,"path":work_path(path),"size_mb":mb(*size)}))
            .collect(),
        docker,
    })
}
const INCOMPLETE: &str = "The answer of the disk scan is incomplete";

async fn clean(c: &Client<'_>, out: Writer<'_>) -> Result<u8> {
    let names = args::strings(c.a, "hosts");
    let timeout = number(c.a, "timeout", 6);
    let issues = mutagen(c).await;
    if c.a.get_flag("mutagen-only") {
        ensure!(
            c.json && names.is_empty(),
            "--mutagen-only requires --json without host filters"
        );
        writeln!(out, "{}", json!({"ok":true,"mutagen_issues":issues?}))?;
        return Ok(0);
    }
    let rows = c
        .monitor
        .snapshot(Query {
            names,
            timeout: Duration::from_secs(timeout),
            ..Default::default()
        })
        .await?;
    let mut stale = vec![];
    let mut warnings = vec![];
    let mut live = vec![];
    // An absent finding means something only for a worker that was checked.
    let mut unchecked = vec![];
    let issues = issues.unwrap_or_else(|e| {
        unchecked.push(json!({"host":null,"scope":"mutagen","error":e.to_string()}));
        vec![]
    });
    for h in rows.iter().map(|r| &r.host) {
        if !h.reachable {
            let why = h.error.as_deref().unwrap_or("no answer");
            unchecked.push(json!({"host":h.name,"scope":"all","error":why}));
            continue;
        }
        live.push(h.name.clone());
        for v in &h.stale_containers {
            // Use the full ID so Fleet can recheck the selection before removal.
            let suggestion = if c.monitor.is_demo() || v.protected || v.id.len() != 64 {
                String::new()
            } else {
                format!(
                    "fleet container remove {} {} --confirm",
                    quote(&h.ssh),
                    quote(&v.id)
                )
            };
            stale.push(json!({
                "id": v.id, "host": h.name, "name": v.name, "status": v.status,
                "age_hours": v.age_hours, "suggested_cmd": suggestion,
            }));
        }
        if h.disk_free_gb < 25.0 {
            warnings.push(json!({"host":h.name,"disk_free_gb":h.disk_free_gb,"disk_used_pct":h.disk_used_pct}));
        }
    }
    let mut state = vec![];
    let mut work = vec![];
    let mut docker = vec![];
    if !live.is_empty() && !c.monitor.is_demo() {
        // Next to other jobs a scan takes several times longer. A part of it has no value.
        let secs = timeout.max(40);
        for (h, result) in batch(c, &live, &storage_script(secs), secs).await? {
            match result.and_then(|text| storage(&h, &text)) {
                Ok(found) => {
                    state.extend(found.state);
                    work.extend(found.work);
                    docker.extend(found.docker);
                }
                Err(e) => {
                    unchecked.push(json!({"host":h,"scope":"storage","error":e.to_string()}));
                }
            }
        }
    }
    let mut data = json!({"ok":true,"mutagen_issues":issues});
    data["state_usage"] = state.into();
    data["work_dirs"] = work.into();
    data["docker_usage"] = docker.into();
    data["stale_containers"] = stale.into();
    data["disk_warnings"] = warnings.into();
    data["unchecked"] = unchecked.into();
    if c.json {
        writeln!(out, "{data}")?;
    } else {
        for key in [
            "unchecked",
            "stale_containers",
            "disk_warnings",
            "mutagen_issues",
            "state_usage",
            "work_dirs",
            "docker_usage",
        ] {
            writeln!(out, "{key} {}", data[key].as_array().unwrap().len())?;
            for item in data[key].as_array().unwrap() {
                writeln!(out, "  {item}")?;
            }
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_disk_scan_without_all_its_rows_has_no_result() {
        let text = "Welcome\tto w1\n\ntotal\t2048\t/h/s\nlogs\t-\t/h/s/logs\nout\t0\t/h/s/out\n\
            work\t1024\t/h/fleet-work/a\tb\nwork\t2048\t/h/fleet-work/c\n\
            docker\t-\tImages\t10GB\t8GB (80%)\tContainers\t1GB\t0B\nend\t6\n";
        let found = storage("w1", text).unwrap();
        assert_eq!(
            json!(found.work),
            json!([
                {"host":"w1","path":"~/fleet-work/c","size_mb":2.0},
                {"host":"w1","path":"~/fleet-work/a\tb","size_mb":1.0},
            ])
        );
        assert_eq!(found.state.unwrap()["total_mb"], 2.0);
        assert_eq!(found.docker[0]["reclaimable_gb"], 8.0);
        assert_eq!(found.docker[1]["type"], "Containers");
        for line in text.lines().skip(2) {
            let part = text.replace(&format!("{line}\n"), "");
            assert!(storage("w1", &part).is_err(), "{line}");
        }
        assert!(storage("w1", &text.replace("work\t1024", "work\tx")).is_err());
        assert!(storage("w1", &text.replace("\t8GB (80%)", "")).is_err());
        assert!(storage("w1", "").is_err());
        // A worker without Docker.
        let text = "total\t-\t/s\nlogs\t-\t/l\nout\t-\t/o\ndocker\t-\t\nend\t4\n";
        assert!(storage("w1", text).unwrap().docker.is_empty());
    }
}
