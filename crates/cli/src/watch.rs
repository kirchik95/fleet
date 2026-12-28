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
use std::fs::File;
use std::io::{BufWriter, Write};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::{
    io::AsyncReadExt,
    time::{sleep, timeout},
};

/// `--until` found its line. The watcher stops without waiting for the job.
#[derive(Debug)]
struct Matched;

impl std::fmt::Display for Matched {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("matched")
    }
}

impl std::error::Error for Matched {}

pub async fn logs(c: &Client<'_>, h: &HostConfig, id: &str, out: Writer<'_>) -> Result<u8> {
    let n = number(c.a, "lines", 80).max(1);
    if let Some(pattern) = c.a.get_one::<String>("until") {
        // Read from the first byte: the line may predate this call.
        let mut watcher = Watcher {
            stream: true,
            limit: number(c.a, "timeout", 0),
            filter: Some(Regex::new(pattern).map_err(|e| anyhow::anyhow!("Invalid --until: {e}"))?),
            until: true,
            ..Default::default()
        };
        return match watcher.observe(c, h, id, out).await {
            Err(e) if e.is::<Matched>() => Ok(0),
            Err(e) => Err(e),
            Ok(result) if result["status"] == "timeout" => {
                eprintln!("fleet: no matching line within the time limit");
                Ok(124)
            }
            Ok(_) => {
                eprintln!("fleet: the job ended without a matching line");
                Ok(1)
            }
        };
    }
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

// Consume the only handle. The map can outlive it without keeping a writer open.
fn map_line(file: File) -> std::io::Result<memmap2::Mmap> {
    // SAFETY: Both callers use anonymous tempfile() files. No cloned handles
    // exist and all writes have completed before creating this read-only map.
    unsafe { memmap2::Mmap::map(&file) }
}

fn line_matches(re: &Regex, line: &[u8]) -> Result<bool> {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    if line.len() <= MAX_PENDING_LINE {
        return Ok(re.is_match(&String::from_utf8_lossy(line)));
    }
    if let Ok(text) = std::str::from_utf8(line) {
        return Ok(re.is_match(text));
    }
    // Preserve lossy matching for binary logs without allocating the whole
    // decoded string. Output always uses the original bytes.
    let mut decoded = BufWriter::new(tempfile::tempfile()?);
    for chunk in line.utf8_chunks() {
        decoded.write_all(chunk.valid().as_bytes())?;
        if !chunk.invalid().is_empty() {
            decoded.write_all("\u{fffd}".as_bytes())?;
        }
    }
    let text = map_line(decoded.into_inner()?)?;
    Ok(re.is_match(std::str::from_utf8(&text)?))
}

fn emit(out: Writer<'_>, data: &[u8], filter: Option<&Regex>) -> Result<()> {
    emit_until(out, data, filter, false)
}

fn emit_until(out: Writer<'_>, data: &[u8], filter: Option<&Regex>, until: bool) -> Result<()> {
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
                if line_matches(re, line)? {
                    out.write_all(line)?;
                    wrote = true;
                    if until {
                        if !line.ends_with(b"\n") {
                            out.write_all(b"\n")?;
                        }
                        out.flush()?;
                        return Err(Matched.into());
                    }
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
    spilled: Option<(File, u64)>,
    verbose: bool,
    until: bool,
}
impl Watcher {
    fn append_pending(&mut self, bytes: &[u8]) -> Result<()> {
        if self.spilled.is_none() {
            if self.pending_line.len().saturating_add(bytes.len()) <= MAX_PENDING_LINE {
                self.pending_line.extend_from_slice(bytes);
                return Ok(());
            }
            // Regex anchors and matches can span any number of chunks. Spill
            // long unfinished lines instead of treating a size limit as EOF.
            let mut file = tempfile::tempfile()?;
            file.write_all(&self.pending_line)?;
            self.spilled = Some((file, self.pending_line.len() as u64));
            self.pending_line.clear();
        }
        let (file, len) = self.spilled.as_mut().unwrap();
        file.write_all(bytes)?;
        *len += bytes.len() as u64;
        Ok(())
    }

    fn emit_chunk(&mut self, out: Writer<'_>, mut bytes: &[u8], eof: bool) -> Result<()> {
        if self.filter.is_none() {
            return emit(out, bytes, None);
        }
        if self.spilled.is_some() || !self.pending_line.is_empty() {
            let end = match memchr::memchr(b'\n', bytes) {
                Some(index) => index + 1,
                None if eof => bytes.len(),
                None => return self.append_pending(bytes),
            };
            self.append_pending(&bytes[..end])?;
            if let Some((file, _)) = self.spilled.take() {
                emit_until(out, &map_line(file)?, self.filter.as_ref(), self.until)?;
            } else {
                emit_until(out, &self.pending_line, self.filter.as_ref(), self.until)?;
                self.pending_line.clear();
            }
            bytes = &bytes[end..];
        }
        if eof {
            return emit_until(out, bytes, self.filter.as_ref(), self.until);
        }
        let end = memchr::memrchr(b'\n', bytes).map_or(0, |i| i + 1);
        emit_until(out, &bytes[..end], self.filter.as_ref(), self.until)?;
        self.append_pending(&bytes[end..])
    }

    fn rollback_pending(&mut self) {
        let pending = self
            .spilled
            .take()
            .map_or(self.pending_line.len() as u64, |(_, len)| len);
        self.offset = self.offset.saturating_sub(pending);
        self.pending_line.clear();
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
            // In a stream the agent answers as soon as it has new output.
            if final_window && (!self.stream || bytes.is_empty() || remaining.is_zero()) {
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
            let mut stdout = child.stdout.take().unwrap();
            let mut stderr = child.stderr.take().unwrap();
            // Both outlive a window that the watchdog stops.
            let mut control = Vec::new();
            let mut received = 0;
            let receive = async {
                let mut tail = Vec::new();
                if self.stream {
                    let mut buf = vec![0; 16384];
                    loop {
                        let count = stdout.read(&mut buf).await?;
                        if count == 0 {
                            break;
                        }
                        // One SSH window may end while the job is mid-line.
                        self.emit_chunk(out, &buf[..count], false)?;
                        self.offset += count as u64;
                        received += count as u64;
                    }
                } else {
                    stdout.read_to_end(&mut tail).await?;
                }
                Ok::<_, anyhow::Error>(
                    String::from_utf8_lossy(&tail)
                        .trim_end_matches('\n')
                        .to_owned(),
                )
            };
            let finish = async {
                stderr.read_to_end(&mut control).await?;
                Ok::<_, anyhow::Error>(child.wait().await?)
            };
            let reply = timeout(Duration::from_secs(chunk + 12), async {
                tokio::try_join!(receive, finish)
            })
            .await;
            let (tail, stopped) = match reply {
                Ok(r) => (r?.0, false),
                Err(_) => (String::new(), true),
            };
            let control = text(&control);
            let (frames, mut errors): (Vec<_>, Vec<_>) = control
                .lines()
                .partition(|line| line.starts_with("__FLEET__ "));
            if stopped {
                errors.push("SSH watchdog timed out");
            }
            let mut running = None;
            for frame in frames.iter().filter_map(|l| l.strip_prefix("__FLEET__ ")) {
                if let Some(raw) = frame.strip_prefix("FROM ") {
                    self.offset = raw.parse::<u64>()? + received;
                    self.start_tail = 0;
                } else if stopped {
                    // The end of the output can be missing. Read it again before its result.
                    break;
                } else if let Some(raw) = frame.strip_prefix("DONE ") {
                    self.emit_chunk(out, &[], true)?;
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
                    self.emit_chunk(out, &[], true)?;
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
                    "Lost connection to {}: {}",
                    h.name,
                    errors.join("\n")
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
    fn regression_filtered_log_preserves_long_lines_and_offsets() {
        let mut w = Watcher {
            filter: Some(Regex::new(r"^a+ERROR$").unwrap()),
            ..Default::default()
        };
        let mut out = Vec::new();
        let mut prefix = vec![b'a'; MAX_PENDING_LINE - 2];
        prefix.extend_from_slice(b"ER");
        for chunk in prefix.chunks(8192) {
            w.emit_chunk(&mut out, chunk, false).unwrap();
        }
        w.emit_chunk(&mut out, b"ROR\nignore\n", false).unwrap();
        assert_eq!(out.len(), prefix.len() + 4);
        assert!(out.starts_with(&prefix) && out.ends_with(b"ROR\n"));

        out.clear();
        let mut long = vec![b'a'; 2 * MAX_PENDING_LINE];
        long.extend_from_slice(b"ERROR");
        w.emit_chunk(&mut out, &long, false).unwrap();
        assert!(out.is_empty(), "a partial line must wait for EOF");
        assert!(w.pending_line.len() <= MAX_PENDING_LINE);
        w.offset = 37 + long.len() as u64;
        w.rollback_pending();
        assert_eq!(w.offset, 37);
        w.emit_chunk(&mut out, &long, false).unwrap();
        w.emit_chunk(&mut out, b"", true).unwrap();
        assert_eq!(out.len(), long.len());
        assert!(out == long);

        // A non-UTF8 line matches its lossy representation, but prints verbatim.
        out.clear();
        w.filter = Some(Regex::new(r"^a+\x{FFFD}ERROR$").unwrap());
        long[MAX_PENDING_LINE * 2 - 1] = 0xff;
        w.emit_chunk(&mut out, &long, false).unwrap();
        w.emit_chunk(&mut out, b"", true).unwrap();
        assert_eq!(out.len(), long.len());
        assert!(out == long);
    }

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
