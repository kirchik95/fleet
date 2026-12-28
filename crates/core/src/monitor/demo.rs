//! Same offline data and clock as the original simulator. No process or network access.
use super::timestamp;
use crate::HostConfig;
use anyhow::{Result, bail, ensure};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fmt::Write;
use std::path::Path;
use std::time::Duration;

#[derive(Default, Deserialize)]
pub(super) struct Simulation {
    jobs: Vec<Value>,
    containers: HashMap<String, String>,
}

impl Simulation {
    pub fn load(path: &Path) -> Result<Self> {
        ensure!(!path.is_symlink(), "Linked Fleet Next data is not allowed");
        match std::fs::read(path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub async fn probe(&self, c: &HostConfig, history: usize) -> Result<String> {
        let delay = match c.ssh.as_str() {
            "demo-offline" => bail!("Simulated unreachable worker"),
            "demo-slow" => 650,
            _ => 25,
        };
        tokio::time::sleep(Duration::from_millis(delay)).await;
        let now = timestamp();
        let (cores, mem, avail) = if c.os == "macos" {
            (10, 16777216, 10500000)
        } else {
            (16, 50331648, 39100000)
        };
        let mut data = format!(
            "===META===
NOW={now}
CORES={cores}
LOAD=0.44 0.41 0.45
CPU_SUM=68.0
MemTotal: {mem} kB
MemAvailable: {avail} kB
DISK=524288000 209715200 314572800 40%
===JOBS===
STARTING_COUNT=0
"
        );
        let mut finished = vec![];
        for job in self.jobs.iter().filter(|job| job["host"] == c.name) {
            let started = job["started_at"].as_i64().unwrap_or(0);
            let stop = job["stopped_at"].as_i64();
            let end = stop.unwrap_or_else(|| started.saturating_add(24));
            if end > now {
                writeln!(data, "JOB={job}")?;
            } else if history > 0 {
                let mut row = job.clone();
                row["finished_at"] = end.into();
                row["duration_s"] = end.saturating_sub(started).into();
                row["exit_code"] = if stop.is_some() { 130 } else { 0 }.into();
                if stop.is_some() {
                    row["stopped"] = true.into();
                }
                finished.push(row);
            }
        }
        data.push_str("===HIST===\n");
        for row in &finished[finished.len().saturating_sub(history)..] {
            writeln!(data, "{row}")?;
        }
        data.push_str("===DOCKER===\n");
        if !c.docker.is_empty() {
            for (name, age) in [
                ("demo-db", "7 days"),
                ("demo-service", "20 minutes"),
                ("demo-old", "3 days"),
            ] {
                let mut id = String::with_capacity(64);
                for byte in Sha256::digest(format!("{}/{name}", c.ssh)) {
                    write!(id, "{byte:02x}")?;
                }
                if !self.containers.contains_key(&id) {
                    writeln!(data, "{name}|Up {age}|{age} ago|alpine:3|{id}")?;
                }
            }
        }
        data.push_str("===PROCS===\n");
        Ok(data)
    }
}
