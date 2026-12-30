//! Worker protocol. stdout is log data. Only stderr can contain control frames.
mod attempt;
mod hints;

use crate::{client::*, jobs};
use anyhow::{Result, bail, ensure};
use attempt::{Attempt, Event, Window};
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
use std::process::ExitStatus;
use std::time::Duration;
use tokio::time::{Instant, sleep, sleep_until, timeout};

/// The script sends a frame every second. A longer silence means a lost connection.
const SILENCE: Duration = Duration::from_secs(3);
/// A new SSH connection needs about ten round trips before the first frame.
const FIRST_ANSWER: Duration = Duration::from_secs(5);
/// The daemon waits this long for the answer of a worker.
const AGENT_SILENCE: Duration = Duration::from_secs(2);
const RIVAL_PAUSE: Duration = Duration::from_secs(1);
const MAX_REFUSALS: u32 = 5;
/// If this many connections in a row brought nothing new, the worker itself is slow.
const MAX_REPLACED: u32 = 2;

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
    own: bool,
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
    let ssh = if own {
        c.own_ssh(h, &script).await
    } else {
        c.ssh(h, &script)
    };
    let output = capture(ssh.ok()?, None, 3).await.ok()?;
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
    /// The daemon got no answer over its connection, so the shared one is probably lost too.
    agent_silent: bool,
    /// The next window starts on a separate connection.
    own: bool,
    /// Separate connections that the worker or this computer did not allow.
    refusals: u32,
    /// The first connection answered after a rival had started.
    false_alarms: u32,
    /// Connections in a row that gave way to a rival without new data.
    replaced: u32,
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
            let asked = Instant::now();
            let Some(ReadReply::Progress {
                job,
                base64,
                offset,
                elapsed_s,
            }) = endpoint.read(h, query).await
            else {
                self.agent_silent = asked.elapsed() >= AGENT_SILENCE;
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
        let mut retries = 0;
        let mut waiting = None;
        loop {
            let next = match waiting.take() {
                Some(rival) => rival,
                None => {
                    self.connect(c, h, id, self.next_window(start), self.own)
                        .await?
                }
            };
            let (attempt, status, rival) = self.window(c, h, id, out, next).await?;
            // A rival that is still connecting continues as the next window.
            waiting = rival;
            let mut errors = attempt.errors;
            if status.is_none() {
                errors.push("SSH watchdog timed out".into());
            }
            let success = status.is_some_and(|status| status.success());
            let mut test_log_size = None;
            let tail = String::from_utf8_lossy(&attempt.output);
            let tail = tail.trim_end_matches('\n');
            let mut running = None;
            // Without an exit status the end of the output can be missing. Read it again
            // before its result.
            let frames = status.map(|_| attempt.frames).unwrap_or_default();
            for frame in &frames {
                if let Some(raw) = frame.strip_prefix("TEST_LOG ") {
                    test_log_size = raw.parse().ok();
                } else if let Some(raw) = frame.strip_prefix("DONE ") {
                    self.emit_chunk(out, &[], true)?;
                    let mut result =
                        jobs::summary(&h.name, id, serde_json::from_str(raw)?, tail, self.verbose)?;
                    if self.tests
                        && success
                        && let Some(size) = test_log_size
                    {
                        let tests =
                            direct_tests(c, h, id, size, &attempt.output, attempt.own).await;
                        include_tests(&mut result, tests);
                    }
                    return Ok(result);
                } else if let Some(raw) = frame.strip_prefix("OFF ") {
                    let end = raw.parse()?;
                    if self.stream && !success && self.offset < end {
                        // The connection broke before the last bytes arrived.
                        break;
                    }
                    self.offset = end;
                    self.start_tail = 0;
                } else if let Some(fields) = frame.strip_prefix("RUNNING ") {
                    running = Some(fields);
                } else if matches!(frame.as_str(), "LOST" | "UNKNOWN" | "STUCK") {
                    self.emit_chunk(out, &[], true)?;
                    bail!("Job {id} on {}: {frame}", h.name)
                }
            }
            // After a loss, stay with the connection that works.
            self.own = attempt.own && running.is_some();
            if let Some(fields) = running {
                retries = 0;
                self.replaced = 0;
                if attempt.window.is_final
                    || (self.limit > 0 && start.elapsed().as_secs() >= self.limit)
                {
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
                if retries > 4 || (self.limit != 0 && start.elapsed().as_secs() >= self.limit) {
                    return Err(
                        anyhow::anyhow!(errors.join("\n")).context(ConnectionLost(h.name.clone()))
                    );
                }
                sleep(Duration::from_secs(retries)).await;
            }
        }
    }

    fn next_window(&self, start: Instant) -> Window {
        let remaining = if self.limit == 0 {
            u64::MAX
        } else {
            self.limit.saturating_sub(start.elapsed().as_secs())
        };
        let secs = remaining.clamp(1, 45);
        Window {
            end: Instant::now() + Duration::from_secs(secs),
            is_final: remaining <= secs,
        }
    }

    async fn connect(
        &self,
        c: &Client<'_>,
        h: &HostConfig,
        id: &str,
        window: Window,
        own: bool,
    ) -> Result<Attempt> {
        let rest = window.end.saturating_duration_since(Instant::now());
        // The script counts whole seconds.
        let chunk = rest.as_secs_f64().ceil().max(1.0) as u64;
        let script = format!(
            "JOB_ID={id}\nW_STREAM={}\nW_OFF={}\nW_START_TAIL={}\nW_TAIL_DONE={}\nW_TAIL_RUN={}\nW_MAX={chunk}\nW_TEST_MAX={}\nW_TEST_HINT={}\n{}",
            u8::from(self.stream),
            self.offset,
            self.start_tail,
            self.tail,
            if window.is_final { self.tail } else { 0 },
            if self.tests { MAX_LOG_BYTES } else { 0 },
            quote(hints::PATTERN),
            include_str!("worker/watch.sh")
        );
        let ssh = if own {
            c.own_ssh(h, &script).await?
        } else {
            c.ssh(h, &script)?
        };
        // The script needs more time than its window: for the login and the last answer.
        Attempt::spawn(ssh, own, window, Duration::from_secs(chunk + 12))
    }

    /// Run the script until its window ends. Returns no status if the watchdog stopped it.
    ///
    /// SSH notices a silent loss only after 30–45 seconds, and a new session over the same
    /// shared connection is silent too. So a silent script gets a rival on a separate
    /// connection. The first one that answers stays. Only its bytes count, and a rival starts
    /// at the last delivered byte, so the output has neither repeats nor gaps.
    ///
    /// A rival gets only the rest of the window. If the script has announced its last answer,
    /// the silence can also mean a long log. Then the first complete answer counts.
    async fn window(
        &mut self,
        c: &Client<'_>,
        h: &HostConfig,
        id: &str,
        out: Writer<'_>,
        mut main: Attempt,
    ) -> Result<(Attempt, Option<ExitStatus>, Option<Attempt>)> {
        let mut rival = None;
        // A rival that takes over does not get more time.
        let (window, deadline) = (main.window, main.deadline);
        let first_answer = if std::mem::take(&mut self.agent_silent) {
            SILENCE - AGENT_SILENCE
        } else {
            FIRST_ANSWER
        };
        let mut due = Instant::now() + self.patience(first_answer);
        loop {
            let may_replace = self.refusals < MAX_REFUSALS && self.replaced < MAX_REPLACED;
            let event = tokio::select! {
                biased;
                event = main.next() => {
                    let event = event?;
                    if !matches!(event, Event::End(_)) && let Some(rival) = rival.take() {
                        self.false_alarms += 1;
                        retire(c, h, rival);
                    }
                    event
                }
                () = sleep_until(deadline) => return Ok((main, None, rival)),
                event = attempt::next(&mut rival) => {
                    let mut next = rival.take().unwrap();
                    let answered = !next.frames.is_empty();
                    let event = match event {
                        Ok(Event::End(status)) if status.success() && answered => Event::End(status),
                        Ok(Event::End(_)) => {
                            self.count_refusal(&next.errors.join("\n"));
                            due = Instant::now() + RIVAL_PAUSE * (1 << self.refusals);
                            continue;
                        }
                        Err(_) => {
                            self.refusals = MAX_REFUSALS;
                            continue;
                        }
                        Ok(event) => event,
                    };
                    let waits = main.last && match &event {
                        Event::End(_) => false,
                        Event::Output => !self.stream,
                        Event::Frame(_) => true,
                    };
                    if waits {
                        if let Event::Frame(frame) = event {
                            next.take(frame);
                        }
                        rival = Some(next);
                        continue;
                    }
                    self.replaced += 1;
                    retire(c, h, std::mem::replace(&mut main, next));
                    event
                }
                () = sleep_until(due), if rival.is_none() && may_replace => {
                    match self.connect(c, h, id, window, true).await {
                        Ok(next) => rival = Some(next),
                        // This computer cannot start one more SSH. The first one goes on.
                        Err(_) => self.refusals = MAX_REFUSALS,
                    }
                    continue;
                }
            };
            let mut end = None;
            match event {
                Event::End(status) => end = Some(status),
                Event::Frame(frame) => {
                    if let Some(raw) = frame.strip_prefix("FROM ") {
                        self.offset = raw.parse()?;
                        self.start_tail = 0;
                    } else {
                        main.take(frame);
                    }
                }
                Event::Output => {}
            }
            // A followed log can begin in the middle. Its first bytes wait for their offset or
            // for the complete answer. Otherwise a rival could not continue after them.
            let complete = end.is_some_and(|status| status.success());
            if self.stream && !main.output.is_empty() && (self.start_tail == 0 || complete) {
                // One SSH window may end while the job is mid-line.
                self.emit_chunk(out, &main.output, false)?;
                self.offset += main.output.len() as u64;
                self.replaced = 0;
                main.output.clear();
            }
            if end.is_some() {
                return Ok((main, end, rival));
            }
            due = Instant::now() + self.patience(SILENCE);
        }
    }

    /// A lost network costs nothing. Repeated logins can make the worker block this computer.
    fn count_refusal(&mut self, errors: &str) {
        match SshFailure::find(errors) {
            Some(SshFailure::NoAnswer | SshFailure::Unresolved) => {}
            None if errors.contains("timed out") => {}
            None => self.refusals += 1,
            Some(_) => self.refusals = MAX_REFUSALS,
        }
    }

    /// Wait twice as long after each false alarm. A slow link thus gets a few extra
    /// connections during the whole wait. Parallel waits must not log in at the same moment,
    /// because `sshd` drops some of many simultaneous logins.
    fn patience(&self, base: Duration) -> Duration {
        // Neighbouring process numbers give distant values.
        let spread = Duration::from_millis(u64::from(std::process::id()) * 617 % 1000);
        base * (1 << self.false_alarms.min(5)) + spread
    }
}

fn retire(c: &Client<'_>, h: &HostConfig, loser: Attempt) {
    let check = c.ssh_with(h, "", &["-Ocheck"]);
    tokio::spawn(loser.discard(check.ok()));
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
    fn only_a_lost_network_allows_unlimited_rivals() {
        let count = |errors: &str| {
            let mut w = Watcher::default();
            w.count_refusal(errors);
            w.refusals
        };
        assert_eq!(
            count("ssh: connect to host w1 port 22: Network is unreachable"),
            0
        );
        assert_eq!(count("Connection timed out during banner exchange"), 0);
        assert_eq!(count("Connection closed by 192.0.2.1 port 22"), 1);
        assert_eq!(
            count("dev@w1: Permission denied (publickey)."),
            MAX_REFUSALS
        );
        assert_eq!(count("Host key verification failed."), MAX_REFUSALS);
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
