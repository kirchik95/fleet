//! Worker protocol. stdout is log data. Only stderr can contain control frames.
use crate::{client::*, jobs};
use anyhow::{Result, bail, ensure};
use fleet_core::HostConfig;
use regex::Regex;
use serde_json::{Value, json};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    time::{sleep, timeout},
};

pub async fn logs(c: &Client<'_>, h: &HostConfig, id: &str, out: Writer<'_>) -> Result<u8> {
    let n = number(c.a, "lines", 80).max(1);
    let regex = jobs::filter(c.a)?;
    if c.a.get_flag("follow") {
        let mut watcher = Watcher {
            stream: true,
            start_tail: n,
            filter: regex,
            ..Default::default()
        };
        watcher.observe(c, h, id, out).await?;
    } else {
        let script = format!(r#"tail -n {n} "$HOME/.local/state/fleet/logs/{id}.log""#);
        let output = c.remote(h, &script, 20).await?;
        ensure!(output.status.success(), "{}", text(&output.stderr));
        emit(out, &output.stdout, regex.as_ref())?;
    }
    Ok(0)
}

fn emit(out: Writer<'_>, data: &[u8], filter: Option<&Regex>) -> Result<()> {
    match filter {
        None => out.write_all(data)?,
        Some(re) => {
            for line in data.split_inclusive(|&b| b == b'\n') {
                if re.is_match(String::from_utf8_lossy(line).trim_end_matches('\n')) {
                    out.write_all(line)?;
                }
            }
        }
    }
    out.flush()?;
    Ok(())
}

pub async fn wait(
    c: &Client<'_>,
    h: &HostConfig,
    id: &str,
    out: Writer<'_>,
    foreground: bool,
) -> Result<Value> {
    let mut watcher = Watcher {
        stream: foreground && !c.json && !c.a.contains_id("tail"),
        tail: number(c.a, "tail", 20),
        limit: if foreground {
            0
        } else {
            number(c.a, "timeout", 600)
        },
        verbose: !foreground && c.a.get_flag("verbose"),
        ..Default::default()
    };
    watcher.observe(c, h, id, out).await
}

#[derive(Default)]
struct Watcher {
    stream: bool,
    offset: u64,
    start_tail: u64,
    tail: u64,
    limit: u64,
    filter: Option<Regex>,
    verbose: bool,
}
impl Watcher {
    async fn observe(
        &mut self,
        c: &Client<'_>,
        h: &HostConfig,
        id: &str,
        out: Writer<'_>,
    ) -> Result<Value> {
        let start = Instant::now();
        let mut retries = 0;
        loop {
            let remaining = if self.limit == 0 {
                u64::MAX
            } else {
                self.limit.saturating_sub(start.elapsed().as_secs())
            };
            let chunk = remaining.clamp(1, 45);
            let final_chunk = remaining <= chunk;
            let script = format!(
                "JOB_ID={id}\nW_STREAM={}\nW_OFF={}\nW_START_TAIL={}\nW_TAIL_DONE={}\nW_TAIL_RUN={}\nW_MAX={chunk}\n{}",
                u8::from(self.stream),
                self.offset,
                self.start_tail,
                self.tail,
                if final_chunk { self.tail } else { 0 },
                include_str!("worker/watch.sh")
            );
            let mut child = c
                .ssh(h, &script)?
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?;
            let stdout = child.stdout.take().unwrap();
            let receive = async {
                let mut tail = Vec::new();
                if self.stream {
                    let mut reader = BufReader::new(stdout);
                    let mut buf = Vec::new();
                    loop {
                        buf.clear();
                        let count = if self.filter.is_some() {
                            reader.read_until(b'\n', &mut buf).await?
                        } else {
                            buf.resize(16384, 0);
                            reader.read(&mut buf).await?
                        };
                        if count == 0 {
                            break;
                        }
                        emit(out, &buf[..count], self.filter.as_ref())?;
                        self.offset += count as u64;
                    }
                } else {
                    let mut reader = stdout;
                    reader.read_to_end(&mut tail).await?;
                }
                Ok::<_, anyhow::Error>(
                    String::from_utf8_lossy(&tail)
                        .trim_end_matches('\n')
                        .to_owned(),
                )
            };
            let control = async { Ok::<_, anyhow::Error>(child.wait_with_output().await?) };
            let reply = timeout(Duration::from_secs(chunk + 12), async {
                tokio::try_join!(receive, control)
            })
            .await;
            let (tail, stderr) = match reply {
                Ok(r) => {
                    let (tail, output) = r?;
                    (tail, text(&output.stderr))
                }
                Err(_) => ("".into(), "SSH watchdog timed out".into()),
            };
            let mut running = None;
            for frame in stderr
                .lines()
                .filter_map(|line| line.strip_prefix("__FLEET__ "))
            {
                if let Some(raw) = frame.strip_prefix("DONE ") {
                    return jobs::summary(
                        &h.name,
                        id,
                        serde_json::from_str(raw)?,
                        &tail,
                        self.verbose,
                    );
                } else if let Some(raw) = frame.strip_prefix("OFF ") {
                    self.offset = raw.parse()?;
                    self.start_tail = 0;
                } else if let Some(fields) = frame.strip_prefix("RUNNING ") {
                    running = Some(fields);
                } else if matches!(frame, "LOST" | "UNKNOWN" | "STUCK") {
                    bail!("Job {id} on {}: {frame}", h.name)
                }
            }
            if let Some(fields) = running {
                retries = 0;
                if final_chunk || (self.limit > 0 && start.elapsed().as_secs() >= self.limit) {
                    let get = |key: &str| {
                        fields
                            .split_whitespace()
                            .find_map(|s| s.strip_prefix(key)?.parse::<i64>().ok())
                    };
                    let elapsed = get("now=")
                        .zip(get("started_at="))
                        .map(|(now, t)| now.saturating_sub(t).max(0));
                    return Ok(
                        json!({"ok":true,"host":h.name,"job_id":id,"status":"timeout","tail":tail,"elapsed_s":elapsed}),
                    );
                }
            } else {
                retries += 1;
                if self.offset > 0 {
                    self.start_tail = 0;
                }
                ensure!(
                    retries <= 4 && (self.limit == 0 || start.elapsed().as_secs() < self.limit),
                    "Lost connection to {}: {stderr}",
                    h.name
                );
                sleep(Duration::from_secs(retries)).await;
            }
        }
    }
}
