//! Only the simulator's JSON files are opened here. Even --sync paths are opaque.
use crate::{args, client::*, launch};
use anyhow::{Context, Result, ensure};
use fleet_core::cli::{PickCandidate, PickDetails};
use fleet_core::monitor::{Query, timestamp};
use serde_json::{Value, json};
use std::fs::{File, OpenOptions};
use std::path::Path;
use std::time::{Duration, Instant};
use tempfile::NamedTempFile;

const DURATION: i64 = 24;
fn root<'a>(c: &'a Client<'_>) -> Result<&'a Path> {
    c.monitor.hosts()?;
    c.monitor
        .path()
        .parent()
        .context("Missing simulator directory")
}
pub fn state(c: &Client<'_>) -> Result<Value> {
    let path = root(c)?.join("simulation.json");
    ensure!(!path.is_symlink(), "Linked simulation data");
    let mut data: Value = match File::open(path) {
        Ok(f) => serde_json::from_reader(f)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(e) => return Err(e.into()),
    };
    ensure!(data.is_object(), "Invalid simulation state");
    if data.get("jobs").is_none() {
        data["jobs"] = json!([]);
    }
    if data.get("containers").is_none() {
        data["containers"] = json!({});
    }
    ensure!(
        data["jobs"].is_array() && data["containers"].is_object(),
        "Invalid simulation state"
    );
    Ok(data)
}
pub fn lock(c: &Client<'_>) -> Result<File> {
    let path = root(c)?.join("simulation.lock");
    ensure!(!path.is_symlink(), "Linked simulation lock");
    let file = OpenOptions::new().create(true).append(true).open(path)?;
    file.lock()?;
    Ok(file)
}
pub fn save(c: &Client<'_>, data: &Value) -> Result<()> {
    let dir = root(c)?;
    let temp = NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&temp, data)?;
    temp.persist(dir.join("simulation.json"))?;
    Ok(())
}
pub async fn start(c: &Client<'_>, out: Writer<'_>) -> Result<u8> {
    let a = c.a;
    ensure!(!a.get_flag("queue"), "--queue requires a live worker");
    ensure!(
        !a.get_flag("capture-changes"),
        "--capture-changes requires a live worker"
    );
    let cmd = args::strings(a, "cmd").join(" ");
    ensure!(!cmd.trim().is_empty(), "A simulated command is required");
    let req = args::requirements(a).map_err(anyhow::Error::msg)?;
    let name = value(a, "host");
    let _guard = lock(c)?;
    let rows = c
        .monitor
        .snapshot(Query {
            names: if name == "auto" {
                vec![]
            } else {
                vec![name.into()]
            },
            ..Default::default()
        })
        .await?;
    let h = if name == "auto" {
        req.pick(rows.iter().map(|r| &r.host))
            .map_err(anyhow::Error::msg)?
    } else {
        &rows.first().context("Unknown simulated host")?.host
    };
    ensure!(
        req.allows_group(&h.capabilities),
        "{}: outside selected groups",
        h.name
    );
    ensure!(
        h.reachable
            && !h.reserved()
            && req.conflicting_lock(h).is_none()
            && h.occupied_slots() < h.max_jobs as usize
            && (!req.exclusive || h.occupied_slots() == 0),
        "Simulated worker unavailable"
    );
    let id = format!("demo-{}", nonce(4)?);
    let label = launch::label(a, &cmd);
    let dry = a.get_flag("dry-run");
    if !dry {
        let mut data = state(c)?;
        let jobs = data["jobs"].as_array_mut().unwrap();
        jobs.push(
            json!({"host":h.name,"id":id,"cmd":cmd.chars().take(300).collect::<String>(),
            "label":label,"cwd":value(a,"cwd"),"caller":"fleet-next","exclusive":req.exclusive,
            "locks":req.locks,"bg":true,"started_at":timestamp()}),
        );
        jobs.drain(..jobs.len().saturating_sub(200));
        save(c, &data)?;
    }
    let mut result = json!({"ok":true,"simulated":true,"job_id":id,"host":h.name,"label":label,
        "launched_via":"simulation","dry_run":dry});
    if dry && name == "auto" {
        result["pick_details"] = json!(PickDetails {
            candidates: rows
                .iter()
                .map(|r| PickCandidate::evaluate(&req, &r.host))
                .collect(),
            measured: None,
        });
    }
    if !req.locks.is_empty() {
        result["locks"] = json!(req.locks);
    }
    writeln!(out, "{result}")?;
    Ok(0)
}
fn end(j: &Value) -> i64 {
    j["stopped_at"].as_i64().unwrap_or_else(|| {
        j["started_at"]
            .as_i64()
            .unwrap_or(0)
            .saturating_add(DURATION)
    })
}
fn job<'a>(state: &'a mut Value, h: &str, id: &str) -> Result<&'a mut Value> {
    state["jobs"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|j| j["id"] == id && j["host"] == h)
        .context("Job not found in Fleet Next")
}
pub fn stop(c: &Client<'_>, h: &str, id: &str) -> Result<()> {
    let _guard = lock(c)?;
    let mut data = state(c)?;
    let j = job(&mut data, h, id)?;
    let now = timestamp();
    ensure!(now < end(j), "Job already finished");
    j["stopped_at"] = now.into();
    save(c, &data)
}
pub async fn observe(c: &Client<'_>, h: &str, id: &str, logs: bool, out: Writer<'_>) -> Result<u8> {
    let filter = if logs {
        crate::jobs::filter(c.a)?
    } else {
        None
    };
    let n = if logs {
        number(c.a, "lines", 80)
    } else {
        number(c.a, "tail", 20)
    } as usize;
    let limit = if logs { 0 } else { number(c.a, "timeout", 600) };
    let start = Instant::now();
    let mut offset = None;
    loop {
        let mut data = state(c)?;
        let j = job(&mut data, h, id)?;
        let now = timestamp();
        let finish = end(j);
        let done = finish <= now;
        let stopped = j["stopped_at"].is_i64();
        let elapsed = now
            .min(finish)
            .saturating_sub(j["started_at"].as_i64().context("Missing start")?)
            .clamp(0, DURATION);
        let mut lines = vec![
            format!(
                "[simulation] {} — {h}",
                j["label"].as_str().unwrap_or("job")
            ),
            format!("$ {}", j["cmd"].as_str().unwrap_or_default()),
        ];
        lines.extend((1..=elapsed).map(|i| format!("[simulation] step {i:02}/{DURATION}")));
        if done {
            lines.push(
                if stopped {
                    "[simulation] stopped"
                } else {
                    "[simulation] done"
                }
                .into(),
            );
        }
        let from = offset
            .unwrap_or_else(|| lines.len().saturating_sub(n))
            .min(lines.len());
        if logs {
            for line in &lines[from..] {
                if filter.as_ref().is_none_or(|f| f.is_match(line)) {
                    writeln!(out, "{line}")?;
                }
            }
            out.flush()?;
            if !c.a.get_flag("follow") || done {
                return Ok(0);
            }
            offset = Some(lines.len());
        } else if done || (limit > 0 && start.elapsed().as_secs() >= limit) {
            let rc = if !done {
                124
            } else if stopped {
                130
            } else {
                0
            };
            let mut answer = json!({"ok":!done || rc==0,"host":h,"job_id":id,"simulated":true,
                "status":if done{"finished"}else{"timeout"},"elapsed_s":elapsed,"tail":lines[from..].join("\n")});
            if done {
                j["exit_code"] = rc.into();
                if stopped {
                    j["stopped"] = true.into();
                }
                j["duration_s"] = elapsed.into();
                j["finished_at"] = finish.into();
                answer = crate::jobs::summary(h, id, j.clone(), &lines[from..].join("\n"), false)?;
                answer["simulated"] = true.into();
            } else {
                crate::jobs::diagnose(&mut answer, fleet_core::cli::JobIssue::WaitTimeout);
            }
            // A simulator hint must not send a user to the live worker catalog.
            if let Some(step) = answer["diagnostic"]["next_step"].as_str() {
                answer["diagnostic"]["next_step"] =
                    step.replacen("fleet ", "fleet-next-rs ", 1).into();
            }
            c.emit(
                out,
                &answer,
                format!("{id} on {h} {} (exit={rc})", answer["status"]),
            )?;
            if !c.json {
                crate::jobs::explain(&answer);
            }
            return Ok(rc);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}
