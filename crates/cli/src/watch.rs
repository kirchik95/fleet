//! Worker protocol. stdout is log data. Only stderr can contain control frames.
mod hints;

use crate::{client::*, jobs};
use anyhow::{Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use fleet_core::{
    HostConfig,
    monitor::daemon::{
        Endpoint,
        protocol::{MAX_WAIT_MS, ReadQuery, ReadReply, WatchRequest},
    },
    ssh_failure::SshFailure,
    test_summary::{MAX_LOG_BYTES, TestSummary, parse_tests},
};
use regex::Regex;
use serde_json::{Value, json};
use std::cell::Cell;
use std::future::pending;
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::{
    io::AsyncReadExt,
    time::{sleep, timeout},
};

/// The script sends a line every second. SSH itself needs up to a minute to notice a loss.
const SILENCE: Duration = Duration::from_secs(5);
/// SSH reports a failed connection on its own within this time.
const CONNECT: Duration = Duration::from_secs(5);

/// `--until` found its line. The watcher stops without waiting for the job.
#[derive(Debug)]
struct Matched;

impl std::fmt::Display for Matched {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("matched")
    }
}

impl std::error::Error for Matched {}

#[derive(Debug)]
pub(crate) struct ConnectionLost(String);

impl std::fmt::Display for ConnectionLost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Lost connection to {}", self.0)
    }
}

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

fn emit(out: Writer<'_>, data: &[u8], filter: Option<&Regex>) -> Result<()> {
    emit_until(out, data, filter, false)
}

fn emit_until(out: Writer<'_>, data: &[u8], filter: Option<&Regex>, until: bool) -> Result<()> {
    match filter {
        None => out.write_all(data)?,
        Some(re) => {
            for line in data.split_inclusive(|&b| b == b'\n') {
                let text = String::from_utf8_lossy(line.strip_suffix(b"\n").unwrap_or(line));
                if re.is_match(&text) {
                    out.write_all(line)?;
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
        tests: c.json,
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

/// Read a finished job without recording a local observation or returning log lines.
pub(crate) async fn completed(c: &Client<'_>, h: &HostConfig, id: &str) -> Result<Value> {
    validate_id(id)?;
    Watcher {
        tests: true,
        limit: 1,
        ..Default::default()
    }
    .observe(c, h, id, &mut std::io::sink())
    .await
}

fn include_tests(result: &mut Value, tests: Option<TestSummary>) {
    if result["timed_out"] != true
        && result["stopped"] != true
        && result["stage"] != "setup"
        && let Some(tests) = tests
    {
        result["tests"] = json!(tests);
    }
}

// Fetch missing bytes only after DONE, outside the watch window. Losing this
// connection must never discard the job result or its requested tail.
async fn direct_tests(
    c: &Client<'_>,
    h: &HostConfig,
    id: &str,
    size: usize,
    tail: &[u8],
    separate: bool,
) -> Option<TestSummary> {
    if !(1..=MAX_LOG_BYTES).contains(&size) || tail.len() > size {
        return None;
    }
    if tail.len() == size {
        return parse_tests(std::str::from_utf8(tail).ok()?);
    }
    // Recheck the path on this connection and read one extra byte to detect growth.
    let script = format!(
        r#"logs="$HOME/.local/state/fleet/logs"
log="$logs/{id}.log"
[ ! -L "$logs" ] && [ ! -L "$log" ] && [ -f "$log" ] || exit 1
head -c {} "$log""#,
        size + 1
    );
    let ssh = c.watch_ssh(h, &script, separate).ok()?;
    let output = capture(ssh, None, 3).await.ok()?;
    if !output.status.success() || output.stdout.len() != size || !output.stdout.ends_with(tail) {
        return None;
    }
    parse_tests(std::str::from_utf8(&output.stdout).ok()?)
}

// Older agents return only the requested tail. Inspect a fixed window even
// for --tail 0 and MCP. A hint can justify a read but cannot establish counts.
const HINT_LINES: u64 = 80;

async fn legacy_tests(
    endpoint: &Endpoint,
    h: &HostConfig,
    job: &Value,
    bytes: &[u8],
) -> Option<TestSummary> {
    let command = job["cmd"].as_str().unwrap_or_default();
    let tail = String::from_utf8_lossy(last_lines(bytes, HINT_LINES));
    if !hints::likely(&tail)
        && !hints::likely(command)
        && ![
            "cargo test",
            "pytest",
            "jest",
            "go test",
            "npm test",
            "yarn test",
            "pnpm test",
        ]
        .iter()
        .any(|marker| command.contains(marker))
    {
        return None;
    }
    let id = job["id"].as_str()?;
    let mut log = Vec::new();
    loop {
        let query = ReadQuery::Watch(WatchRequest {
            id: id.into(),
            stream: true,
            offset: log.len() as u64,
            start_tail: 0,
            tail: 0,
            wait_ms: 0,
            final_window: true,
        });
        let ReadReply::Progress {
            job: end,
            base64,
            offset,
            ..
        } = endpoint.read(h, query).await?
        else {
            return None;
        };
        let bytes = STANDARD.decode(base64).ok()?;
        if bytes.is_empty()
            || offset > MAX_LOG_BYTES as u64
            || offset != (log.len() + bytes.len()) as u64
        {
            return None;
        }
        log.extend_from_slice(&bytes);
        if let Some(end) = end {
            if end["id"] != id || end["finished_at"] != job["finished_at"] {
                return None;
            }
            return parse_tests(std::str::from_utf8(&log).ok()?);
        }
    }
}

// Match tail -n first. Trimming trailing newlines before slicing loses empty lines.
fn last_lines(log: &[u8], lines: u64) -> &[u8] {
    if lines == 0 {
        return &[];
    }
    let rows = log.strip_suffix(b"\n").unwrap_or(log);
    let start = memchr::memrchr_iter(b'\n', rows)
        .nth(usize::try_from(lines - 1).unwrap_or(usize::MAX))
        .map_or(0, |index| index + 1);
    &log[start..]
}

#[derive(Default)]
struct Watcher {
    stream: bool,
    tests: bool,
    offset: u64,
    start_tail: u64,
    tail: u64,
    limit: u64,
    filter: Option<Regex>,
    /// Regex anchors and matches can span any number of chunks, so an unfinished line has
    /// no size limit.
    pending_line: Vec<u8>,
    verbose: bool,
    until: bool,
}
impl Watcher {
    fn emit_chunk(&mut self, out: Writer<'_>, mut bytes: &[u8], eof: bool) -> Result<()> {
        if self.filter.is_none() {
            return emit(out, bytes, None);
        }
        if !self.pending_line.is_empty() {
            let newline = memchr::memchr(b'\n', bytes);
            let end = newline.map_or(bytes.len(), |i| i + 1);
            self.pending_line.extend_from_slice(&bytes[..end]);
            if newline.is_none() && !eof {
                return Ok(());
            }
            let line = std::mem::take(&mut self.pending_line);
            emit_until(out, &line, self.filter.as_ref(), self.until)?;
            bytes = &bytes[end..];
        }
        if eof {
            return emit_until(out, bytes, self.filter.as_ref(), self.until);
        }
        let end = memchr::memrchr(b'\n', bytes).map_or(0, |i| i + 1);
        emit_until(out, &bytes[..end], self.filter.as_ref(), self.until)?;
        self.pending_line.extend_from_slice(&bytes[end..]);
        Ok(())
    }

    fn rollback_pending(&mut self) {
        self.offset = self.offset.saturating_sub(self.pending_line.len() as u64);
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
                tail: if self.tests {
                    self.tail.max(HINT_LINES)
                } else {
                    self.tail
                },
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
                // Both finished and timed-out responses expose only --tail N.
                tail = String::from_utf8_lossy(last_lines(&bytes, self.tail))
                    .trim_end_matches('\n')
                    .to_owned();
            }
            if let Some(mut job) = job {
                let summary = job.as_object_mut().and_then(|job| job.remove("tests"));
                let mut result = jobs::summary(&h.name, id, job, &tail, self.verbose)?;
                if self.tests {
                    let tests = match summary {
                        Some(value) => serde_json::from_value(value).ok(),
                        None => timeout(
                            Duration::from_secs(3),
                            legacy_tests(&endpoint, h, &result["job"], &bytes),
                        )
                        .await
                        .ok()
                        .flatten(),
                    };
                    include_tests(&mut result, tests);
                }
                return Ok(Some(result));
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
        let limit = self.limit;
        let over = || limit != 0 && start.elapsed().as_secs() >= limit;
        let (mut failures, mut retries) = (0, 0);
        let mut patience = SILENCE;
        // A silent connection can be a shared one. The next attempt then avoids it.
        let (mut separate, mut refused) = (false, false);
        // Until then, the connection that was stopped for its silence could have recovered.
        let mut spared = start;
        loop {
            let remaining = if self.limit == 0 {
                u64::MAX
            } else {
                self.limit.saturating_sub(start.elapsed().as_secs())
            };
            let chunk = remaining.clamp(1, 45);
            let final_chunk = remaining <= chunk;
            let script = format!(
                "JOB_ID={id}\nW_STREAM={}\nW_OFF={}\nW_START_TAIL={}\nW_TAIL_DONE={}\nW_TAIL_RUN={}\nW_MAX={chunk}\nW_TEST_MAX={}\nW_TEST_HINT={}\n{}",
                u8::from(self.stream),
                self.offset,
                self.start_tail,
                self.tail,
                if final_chunk { self.tail } else { 0 },
                if self.tests { MAX_LOG_BYTES } else { 0 },
                quote(hints::PATTERN),
                include_str!("worker/watch.sh")
            );
            let begin = Instant::now();
            let mut watchdog = Duration::from_secs(chunk + 12);
            if over() && begin < spared {
                // A retry after the time limit must not extend the wait.
                watchdog = watchdog.min(spared - begin);
            }
            let mut child = c
                .watch_ssh(h, &script, separate)?
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?;
            let mut stdout = child.stdout.take().unwrap();
            let mut stderr = child.stderr.take().unwrap();
            // Both outlive a window that the watchdog stops.
            let mut control = Vec::new();
            let mut received = 0;
            // The last sign of life, or nothing after the complete answer: then only the exit
            // of SSH is missing.
            let heard = Cell::new(Some(begin + CONNECT));
            let slow = Cell::new(false);
            let receive = async {
                let mut tail = Vec::new();
                let mut buf = vec![0; 16384];
                loop {
                    let count = stdout.read(&mut buf).await?;
                    if count == 0 {
                        break;
                    }
                    if self.stream {
                        // One SSH window may end while the job is mid-line.
                        self.emit_chunk(out, &buf[..count], false)?;
                        self.offset += count as u64;
                        received += count as u64;
                    } else {
                        tail.extend_from_slice(&buf[..count]);
                    }
                    // Only now: a reader of the output can block it for long.
                    heard.set(heard.get().map(|_| Instant::now()));
                }
                Ok::<_, anyhow::Error>(tail)
            };
            let finish = async {
                while stderr.read_buf(&mut control).await? > 0 {
                    let complete = memchr::memmem::find(&control, b"__FLEET__ OFF ").is_some();
                    heard.set((!complete).then(Instant::now));
                }
                Ok::<_, anyhow::Error>(child.wait().await?)
            };
            let silence = async {
                while let Some(last) = heard.get() {
                    let quiet = last.elapsed();
                    slow.set(slow.get() || quiet >= SILENCE);
                    let next = if quiet < SILENCE { SILENCE } else { patience };
                    if quiet < next {
                        sleep(next - quiet).await;
                    } else if over() {
                        // No time for a retry. The watchdog decides.
                        break;
                    } else {
                        return;
                    }
                }
                pending().await
            };
            let (reply, silent) = tokio::select! {
                biased;
                reply = timeout(watchdog, async { tokio::try_join!(receive, finish) }) => (reply.ok(), false),
                () = silence => (None, true),
            };
            let (bytes, stopped, success) = match reply {
                Some(r) => {
                    let (bytes, status) = r?;
                    (bytes, false, status.success())
                }
                None => {
                    // One connection at a time.
                    let _ = child.kill().await;
                    (Vec::new(), true, false)
                }
            };
            if silent {
                spared = begin + watchdog;
                // A connection that is only slow gets more time.
                patience *= 2;
            }
            let control = text(&control);
            let (frames, mut errors): (Vec<_>, Vec<_>) = control
                .lines()
                .partition(|line| line.starts_with("__FLEET__ "));
            if stopped {
                errors.push("SSH watchdog timed out");
            }
            let mut test_log_size = None;
            let tail = String::from_utf8_lossy(&bytes);
            let tail = tail.trim_end_matches('\n');
            let mut running = None;
            for frame in frames.iter().filter_map(|l| l.strip_prefix("__FLEET__ ")) {
                if let Some(raw) = frame.strip_prefix("FROM ") {
                    self.offset = raw.parse::<u64>()? + received;
                    self.start_tail = 0;
                } else if stopped {
                    // The end of the output can be missing. Read it again before its result.
                    break;
                } else if let Some(raw) = frame.strip_prefix("TEST_LOG ") {
                    test_log_size = raw.parse().ok();
                } else if let Some(raw) = frame.strip_prefix("DONE ") {
                    self.emit_chunk(out, &[], true)?;
                    let mut result =
                        jobs::summary(&h.name, id, serde_json::from_str(raw)?, tail, self.verbose)?;
                    if self.tests
                        && success
                        && let Some(size) = test_log_size
                    {
                        let tests = direct_tests(c, h, id, size, &bytes, separate).await;
                        include_tests(&mut result, tests);
                    }
                    return Ok(result);
                } else if let Some(raw) = frame.strip_prefix("OFF ") {
                    let end = raw.parse()?;
                    if self.stream && !success && self.offset < end {
                        // The connection broke before the last bytes. Read them again.
                        break;
                    }
                    self.offset = end;
                    self.start_tail = 0;
                } else if let Some(fields) = frame.strip_prefix("RUNNING ") {
                    running = Some(fields);
                } else if matches!(frame, "LOST" | "UNKNOWN" | "STUCK") {
                    self.emit_chunk(out, &[], true)?;
                    bail!("Job {id} on {}: {frame}", h.name)
                }
            }
            refused |= SshFailure::find(&errors.join("\n")) == Some(SshFailure::Login);
            separate = if separate {
                !frames.is_empty()
            } else {
                stopped && !refused
            };
            if let Some(fields) = running {
                (failures, retries) = (0, 0);
                if !slow.get() {
                    patience = SILENCE;
                }
                if final_chunk || over() {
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
                if self.offset > 0 {
                    self.start_tail = 0;
                }
                failures += 1;
                let pause = Duration::from_secs(failures.min(5));
                if Instant::now() + pause >= spared {
                    retries += 1;
                    if retries > 4 || over() {
                        return Err(anyhow::anyhow!(errors.join("\n"))
                            .context(ConnectionLost(h.name.clone())));
                    }
                }
                sleep(pause).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHUNK: usize = 64 * 1024;

    #[test]
    fn regression_filtered_log_preserves_long_lines_and_offsets() {
        let mut w = Watcher {
            filter: Some(Regex::new(r"^a+ERROR$").unwrap()),
            ..Default::default()
        };
        let mut out = Vec::new();
        let mut prefix = vec![b'a'; CHUNK - 2];
        prefix.extend_from_slice(b"ER");
        for chunk in prefix.chunks(8192) {
            w.emit_chunk(&mut out, chunk, false).unwrap();
        }
        w.emit_chunk(&mut out, b"ROR\nignore\n", false).unwrap();
        assert_eq!(out.len(), prefix.len() + 4);
        assert!(out.starts_with(&prefix) && out.ends_with(b"ROR\n"));

        out.clear();
        let mut long = vec![b'a'; 2 * CHUNK];
        long.extend_from_slice(b"ERROR");
        w.emit_chunk(&mut out, &long, false).unwrap();
        assert!(out.is_empty(), "a partial line must wait for EOF");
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
        long[CHUNK * 2 - 1] = 0xff;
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
