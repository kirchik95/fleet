//! Worker protocol. stdout is log data. Only stderr can contain control frames.
use crate::{client::*, jobs};
use anyhow::{Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use fleet_core::{
    HostConfig,
    monitor::daemon::protocol::{MAX_WAIT_MS, ReadQuery, ReadReply, WatchRequest},
};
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
    } else if let Some(endpoint) = c.endpoint()
        && let Some(ReadReply::Tail { base64 }) = endpoint
            .read(
                h,
                ReadQuery::Tail {
                    id: id.into(),
                    lines: n,
                },
            )
            .await
        && let Ok(data) = STANDARD.decode(base64)
    {
        emit(out, &data, regex.as_ref())?;
    } else {
        let script = format!(r#"tail -n {n} "$HOME/.local/state/fleet/logs/{id}.log""#);
        let output = c.remote(h, &script, 20).await?;
        ensure!(output.status.success(), "{}", text(&output.stderr));
        emit(out, &output.stdout, regex.as_ref())?;
    }
    Ok(0)
}

const MAX_PENDING_LINE: usize = 64 * 1024;

fn emit(out: Writer<'_>, data: &[u8], filter: Option<&Regex>) -> Result<()> {
    let mut wrote = false;
    match filter {
        None => {
            if !data.is_empty() {
                out.write_all(data)?;
                wrote = true;
            }
        }
        Some(re) => {
            for line in data.split_inclusive(|&b| b == b'\n') {
                if re.is_match(String::from_utf8_lossy(line).trim_end_matches('\n')) {
                    out.write_all(line)?;
                    wrote = true;
                }
            }
        }
    }
    if wrote {
        out.flush()?;
    }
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
    let result = watcher.observe(c, h, id, out).await?;
    if result["status"] == "finished" {
        crate::statistics::observe_result(c, h, &result["job"], None);
    }
    Ok(result)
}

#[derive(Default)]
struct Watcher {
    stream: bool,
    offset: u64,
    start_tail: u64,
    tail: u64,
    limit: u64,
    filter: Option<Regex>,
    pending_line: Vec<u8>,
    verbose: bool,
}
impl Watcher {
    fn emit_chunk(&mut self, out: Writer<'_>, bytes: &[u8], eof: bool) -> Result<()> {
        if self.filter.is_none() {
            return emit(out, bytes, None);
        }
        if let Some(last_nl) = memchr::memrchr(b'\n', bytes) {
            let complete = &bytes[..=last_nl];
            let trailing = &bytes[last_nl + 1..];
            if !self.pending_line.is_empty() {
                let first_nl = memchr::memchr(b'\n', complete).unwrap_or(last_nl);
                self.pending_line.extend_from_slice(&complete[..=first_nl]);
                emit(out, &self.pending_line, self.filter.as_ref())?;
                self.pending_line.clear();
                if first_nl + 1 < complete.len() {
                    emit(out, &complete[first_nl + 1..], self.filter.as_ref())?;
                }
            } else {
                emit(out, complete, self.filter.as_ref())?;
            }
            if !trailing.is_empty() {
                if eof || trailing.len() >= MAX_PENDING_LINE {
                    emit(out, trailing, self.filter.as_ref())?;
                } else {
                    self.pending_line.extend_from_slice(trailing);
                }
            }
        } else {
            if !bytes.is_empty() {
                if self.pending_line.len().saturating_add(bytes.len()) >= MAX_PENDING_LINE {
                    self.pending_line.extend_from_slice(bytes);
                    emit(out, &self.pending_line, self.filter.as_ref())?;
                    self.pending_line.clear();
                } else {
                    self.pending_line.extend_from_slice(bytes);
                }
            }
            if eof && !self.pending_line.is_empty() {
                emit(out, &self.pending_line, self.filter.as_ref())?;
                self.pending_line.clear();
            }
        }
        Ok(())
    }

    fn rollback_pending(&mut self) {
        if !self.pending_line.is_empty() {
            self.offset = self.offset.saturating_sub(self.pending_line.len() as u64);
            self.pending_line.clear();
        }
    }

    /// Resume direct observation at the last delivered byte on disconnect. An RPC
    /// timeout is never a reason to run the job again.
    async fn observe_agent(
        &mut self,
        c: &Client<'_>,
        h: &HostConfig,
        id: &str,
        out: Writer<'_>,
        start: Instant,
    ) -> Result<Option<Value>> {
        let Some(endpoint) = c.endpoint() else {
            return Ok(None);
        };
        loop {
            let remaining = if self.limit == 0 {
                Duration::MAX
            } else {
                Duration::from_secs(self.limit).saturating_sub(start.elapsed())
            };
            let window = remaining.min(Duration::from_millis(MAX_WAIT_MS));
            let final_window = window == remaining;
            let query = ReadQuery::Watch(WatchRequest {
                id: id.into(),
                stream: self.stream,
                offset: self.offset,
                start_tail: self.start_tail,
                tail: self.tail,
                wait_ms: window.as_millis() as u64,
                final_window,
            });
            let Some(ReadReply::Progress {
                job,
                base64,
                offset,
                elapsed_s,
            }) = endpoint.read(h, query).await
            else {
                return Ok(None);
            };
            let Ok(bytes) = STANDARD.decode(base64) else {
                return Ok(None);
            };
            let mut tail = String::new();
            if self.stream {
                let Some(begin) = offset.checked_sub(bytes.len() as u64) else {
                    return Ok(None);
                };
                if self.start_tail == 0 && begin != self.offset {
                    return Ok(None);
                }
                self.emit_chunk(out, &bytes, job.is_some())?;
                self.offset = offset;
                self.start_tail = 0;
            } else {
                tail = String::from_utf8_lossy(&bytes)
                    .trim_end_matches('\n')
                    .to_owned();
            }
            if let Some(job) = job {
                return jobs::summary(&h.name, id, job, &tail, self.verbose).map(Some);
            }
            if final_window {
                return Ok(Some(
                    json!({"ok":true,"host":h.name,"job_id":id,"status":"timeout","tail":tail,"elapsed_s":elapsed_s}),
                ));
            }
        }
    }

    async fn observe(
        &mut self,
        c: &Client<'_>,
        h: &HostConfig,
        id: &str,
        out: Writer<'_>,
    ) -> Result<Value> {
        let start = Instant::now();
        if let Some(result) = self.observe_agent(c, h, id, out, start).await? {
            return Ok(result);
        }
        self.rollback_pending();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filtered_chunks_preserve_split_lines_utf8_eof_and_fallback_offset() {
        let mut w = Watcher {
            stream: true,
            filter: Some(Regex::new("Ошибка|ERROR").unwrap()),
            ..Default::default()
        };
        let mut out = Vec::new();
        // Split ASCII match and split multi-byte UTF-8 line across chunks.
        let utf8_line = "Ошиб".as_bytes();
        let utf8_rest = "ка: сбой\nok line\nERR".as_bytes();
        w.emit_chunk(&mut out, b"info\n", false).unwrap();
        assert!(out.is_empty());
        w.emit_chunk(&mut out, utf8_line, false).unwrap();
        assert!(out.is_empty());
        assert_eq!(w.pending_line, utf8_line);
        w.emit_chunk(&mut out, utf8_rest, false).unwrap();
        assert_eq!(String::from_utf8(out.clone()).unwrap(), "Ошибка: сбой\n");
        assert_eq!(w.pending_line, b"ERR");

        // Final unterminated line flushes on EOF.
        w.emit_chunk(&mut out, b"OR: tail", true).unwrap();
        assert_eq!(
            String::from_utf8(out.clone()).unwrap(),
            "Ошибка: сбой\nERROR: tail"
        );
        assert!(w.pending_line.is_empty());

        // Fallback rolls offset back to the start of the buffered partial line.
        w.offset = 100;
        w.emit_chunk(&mut out, b"partial", false).unwrap();
        w.offset = 107;
        w.rollback_pending();
        assert_eq!(w.offset, 100);
        assert!(w.pending_line.is_empty());
    }
}
