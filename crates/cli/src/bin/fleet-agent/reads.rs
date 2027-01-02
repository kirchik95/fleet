//! Worker reads are scoped to Fleet records. A slow or exceptional case can use direct SSH.
#[path = "../../watch/hints.rs"]
mod hints;

use crate::{changes::Directory, runtime::Artifact};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use fleet_core::monitor::{
    daemon::protocol::{ReadQuery, ReadReply, SmallFile, WatchRequest, validate_id, wire},
    timestamp,
};
use fleet_core::test_summary::{MAX_LOG_BYTES, TestSummary, parse_tests};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::time::{Duration, Instant};

const RECORD_LIMIT: u64 = 1024 * 1024;
const LOG_LIMIT: u64 = wire::MAX_TAIL as u64;
/// Snapshots and logs wait behind the files of a job on the shared connection. A log read has two
/// seconds. In this time a link with 12 KB/s must carry this frame and a snapshot on each side.
const FILES_FRAME: usize = 8 * 1024;
/// Text takes less space in the frame. These limits only bound the work on the worker.
const FILES_TOTAL: u64 = 64 * 1024;
const FILES_COUNT: usize = 256;

fn open(path: &Path) -> Result<Option<File>> {
    ensure!(
        !path.parent().unwrap().is_symlink(),
        "Linked state directory"
    );
    match File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)
    {
        Ok(file) => {
            ensure!(file.metadata()?.is_file(), "Expected a regular file");
            Ok(Some(file))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn record(path: &Path, id: &str, budget: &mut u64) -> Result<Option<Value>> {
    let Some(file) = open(path)? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    file.take(*budget + 1).read_to_end(&mut bytes)?;
    *budget = budget
        .checked_sub(bytes.len() as u64)
        .context("Record limit")?;
    let value: Value = serde_json::from_slice(&bytes)?;
    ensure!(value["id"] == id, "Mismatched job ID");
    Ok(Some(value))
}

fn alive(job: &Value) -> bool {
    let Some(pid) = job["pid"]
        .as_i64()
        .and_then(|n| i32::try_from(n).ok())
        .filter(|n| *n > 0)
    else {
        return false;
    };
    // SAFETY: Signal 0 checks the positive PID without sending a signal.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// A runner can end without its cleanup while its command still runs. The supervisor of the
/// command has the path of the job's `.pgid` file in its arguments. The worker scripts
/// search in the same way, and only for a job with a dead runner.
fn supervised(id: &str) -> bool {
    use std::process::{Command, Stdio};
    Command::new("pgrep")
        .args(["-f", &format!("/jobs/{id}[.]pgid")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn range(file: &File, offset: u64, size: u64) -> Result<Vec<u8>> {
    let mut bytes = vec![0; usize::try_from(size)?];
    file.read_exact_at(&mut bytes, offset)?;
    Ok(bytes)
}

/// Search backwards, treating a final newline as part of the last line. The offset
/// and contents always refer to the same file length, even during concurrent writes.
fn tail(file: &File, lines: u64, limit: u64) -> Result<(Vec<u8>, u64)> {
    let end = file.metadata()?.len();
    if lines == 0 || end == 0 {
        return Ok((Vec::new(), end));
    }
    // Keep at most one extra byte to detect a newline just before a full tail.
    let window = usize::try_from(end.min(limit.saturating_add(1)))?;
    let mut chunk = 8192;
    let mut buf = vec![0; window.min(chunk)];
    let mut cursor = buf.len();
    let mut remaining = lines;
    while cursor > 0 {
        let start = cursor.saturating_sub(chunk);
        let file_offset = end - (buf.len() - start) as u64;
        file.read_exact_at(&mut buf[start..cursor], file_offset)?;
        // A delimiter at EOF terminates the last line.
        let stop = cursor.min(buf.len() - 1);
        for index in memchr::memrchr_iter(b'\n', &buf[start..stop]) {
            remaining -= 1;
            if remaining == 0 {
                let offset = start + index + 1;
                buf.copy_within(offset.., 0);
                buf.truncate(buf.len() - offset);
                return Ok((buf, end));
            }
        }
        cursor = start;
        // Most requests fit in the first block. Grow once and retain those bytes.
        if cursor == 0 && buf.len() < window {
            cursor = window - buf.len();
            let mut expanded = vec![0; window];
            expanded[cursor..].copy_from_slice(&buf);
            buf = expanded;
        }
        chunk *= 2;
    }
    ensure!(end <= limit, "Requested tail exceeds frame budget");
    Ok((buf, end))
}

fn jobs(state: &Path, lines: usize) -> Result<ReadReply> {
    let mut active = Vec::new();
    let mut history = Vec::new();
    let mut budget = RECORD_LIMIT;
    let dir = state.join("jobs");
    if dir.try_exists()? {
        ensure!(!dir.is_symlink(), "Linked job directory");
        let mut paths = Vec::new();
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if path.extension().is_some_and(|s| s == "json") {
                ensure!(paths.len() < 1024, "Too many job files");
                paths.push(path);
            }
        }
        paths.sort_unstable();
        for path in paths {
            let id = path
                .file_stem()
                .and_then(|n| n.to_str())
                .context("Job name")?;
            validate_id(id)?;
            if let Some(job) = record(&path, id, &mut budget)?
                && (alive(&job) || supervised(id))
            {
                active.push(job);
            }
        }
    }
    if lines != 0
        && let Some(file) = open(&state.join("history.jsonl"))?
    {
        let (bytes, _) = tail(&file, lines as u64, budget)?;
        history.extend(
            bytes
                .split(|b| *b == b'\n')
                .filter_map(|s| serde_json::from_slice::<Value>(s).ok()),
        );
    }
    Ok(ReadReply::Jobs {
        active,
        history,
        now: timestamp(),
    })
}

// Read the file locally once, only after completion. Never put the whole log
// in an RPC frame or write test details to the worker's job/history files.
fn log_tests(log: &Path) -> Option<TestSummary> {
    let file = open(log).ok()??;
    let size = file.metadata().ok()?.len();
    if size == 0 || size > MAX_LOG_BYTES as u64 {
        return None;
    }
    let bytes = range(&file, 0, size).ok()?;
    if file.metadata().ok()?.len() != size {
        return None;
    }
    let text = std::str::from_utf8(&bytes).ok()?;
    // Avoid running the line parsers over unrelated build output.
    if !hints::likely(text) {
        return None;
    }
    parse_tests(text)
}

fn watch(state: &Path, q: WatchRequest) -> Result<ReadReply> {
    let id = &q.id;
    let result = state.join(format!("results/{id}.json"));
    let active = state.join(format!("jobs/{id}.json"));
    let log = state.join(format!("logs/{id}.log"));
    let deadline = Instant::now() + Duration::from_millis(q.wait_ms);
    let mut delay = Duration::from_millis(12);
    loop {
        let mut budget = RECORD_LIMIT;
        let running = record(&active, id, &mut budget)?;
        let mut job = if running.is_none() {
            record(&result, id, &mut budget)?
        } else {
            None
        };
        let expired = Instant::now() >= deadline;
        if job.is_none() && !running.as_ref().is_some_and(alive) {
            // Let the compatibility watcher handle history, lost workers and stalled launches.
            let starting = state.join(format!("jobs/{id}.starting"));
            if expired || (!starting.is_file() && !result.is_file()) {
                return Ok(ReadReply::Unavailable);
            }
        } else {
            let mut offset = q.offset;
            let mut data = Vec::new();
            let mut done = job.is_some();
            if q.stream {
                if let Some(file) = open(&log)? {
                    if q.start_tail > 0 {
                        (data, offset) = tail(&file, q.start_tail, LOG_LIMIT)?;
                    } else {
                        let size = file.metadata()?.len();
                        let count = size.saturating_sub(offset).min(LOG_LIMIT);
                        data = range(&file, offset, count)?;
                        offset += count;
                        // Drain all bytes before publishing the final result.
                        done &= offset >= size;
                    }
                }
            } else if (done || (expired && q.final_window))
                && q.tail > 0
                && let Some(file) = open(&log)?
            {
                data = tail(&file, q.tail, LOG_LIMIT)?.0;
            }
            if done || expired || !data.is_empty() {
                if !q.stream
                    && let Some(job) = &mut job
                {
                    // Null means the worker checked the file. Older agents omit
                    // this key altogether, so the client can try a bounded read.
                    job["tests"] = serde_json::json!(log_tests(&log));
                }
                let elapsed_s = running
                    .and_then(|j| j["started_at"].as_i64())
                    .map(|t| timestamp().saturating_sub(t).max(0));
                return Ok(ReadReply::Progress {
                    job: if done { job } else { None },
                    base64: STANDARD.encode(data),
                    offset,
                    elapsed_s,
                });
            }
        }
        std::thread::sleep(delay.min(deadline.saturating_duration_since(Instant::now())));
        delay = (delay + Duration::from_millis(8)).min(Duration::from_millis(100));
    }
}

/// The small files of a finished job. Any doubt is an error, and then the client uses rsync: a
/// subdirectory, a link, a file that changed since the manifest or that has special permissions.
fn files(state: &Path, id: &str, job: &Value) -> Result<ReadReply> {
    let items = Vec::<Artifact>::deserialize(&job["artifacts"])?;
    let total = items.iter().fold(0, |n: u64, f| n.saturating_add(f.size));
    ensure!(
        (1..=FILES_COUNT).contains(&items.len()) && total <= FILES_TOTAL,
        "Not a small set"
    );
    let path = state.canonicalize()?.join("out").join(id);
    let dir = Directory::open(&path)?;
    let group = path.metadata()?.gid();
    let mut files = Vec::with_capacity(items.len());
    for item in &items {
        // This refuses a name with a slash.
        let file = dir.child(&item.path, false)?;
        let info = file.metadata()?;
        ensure!(
            info.is_file() && info.mode() & 0o7000 == 0 && info.gid() == group,
            "Special file"
        );
        let mut bytes = Vec::new();
        file.take(item.size + 1).read_to_end(&mut bytes)?;
        ensure!(
            crate::stage::hex(Sha256::digest(&bytes)) == item.sha256,
            "Changed file"
        );
        files.push(SmallFile {
            mode: info.mode() & 0o777,
            modified: info.modified()?,
            contents: bytes.into_iter().map(char::from).collect(),
        });
    }
    let job = job.clone();
    let reply = ReadReply::Files { job, files };
    let mut frame = Vec::new();
    let json = serde_json::to_vec(&reply)?;
    wire::send(&mut frame, &json, wire::Compression::Adaptive)?;
    ensure!(frame.len() <= FILES_FRAME, "Too long for a slow link");
    Ok(reply)
}

pub enum Answer {
    Reply(ReadReply),
    Tail(Vec<u8>),
}

pub fn answer(state: &Path, query: ReadQuery) -> Result<Answer> {
    let reply = match query {
        ReadQuery::Jobs { history } => jobs(state, history),
        ReadQuery::Exists { id } => {
            for name in [
                format!("jobs/{id}.json"),
                format!("results/{id}.json"),
                format!("logs/{id}.log"),
                format!("jobs/{id}.starting"),
            ] {
                if open(&state.join(name))?.is_some() {
                    return Ok(Answer::Reply(ReadReply::Exists { found: true }));
                }
            }
            Ok(ReadReply::Exists { found: false })
        }
        ReadQuery::Manifest { ref id } | ReadQuery::Files { ref id } => {
            let mut budget = RECORD_LIMIT;
            let job = record(&state.join(format!("results/{id}.json")), id, &mut budget)?
                .context("Missing manifest")?;
            let small = match query {
                ReadQuery::Files { .. } => files(state, id, &job).ok(),
                _ => None,
            };
            Ok(small.unwrap_or(ReadReply::Manifest { job }))
        }
        ReadQuery::Tail { id, lines } => {
            let file = open(&state.join(format!("logs/{id}.log")))?.context("Missing log")?;
            return Ok(Answer::Tail(tail(&file, lines, LOG_LIMIT)?.0));
        }
        ReadQuery::Watch(q) => watch(state, q),
    }?;
    Ok(Answer::Reply(reply))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn bounded_tail_preserves_binary_and_unterminated_lines() {
        let mut f = tempfile::tempfile().unwrap();
        f.write_all(b"old\n\0\xff\nlast").unwrap();
        assert_eq!(tail(&f, 2, 7).unwrap().0, b"\0\xff\nlast");
        assert!(tail(&f, 3, 7).is_err());
        f.write_all(b"\n").unwrap();
        assert_eq!(tail(&f, 1, 5).unwrap().0, b"last\n");
        assert_eq!(tail(&f, 0, 0).unwrap().0, b"");
        f.write_all(&vec![b'a'; 16384]).unwrap();
        assert_eq!(tail(&f, 1, 16384).unwrap().0.len(), 16384);
        assert!(tail(&f, 1, 16383).is_err());
    }

    #[test]
    fn tails_cross_buffer_boundaries_and_follow_appends() {
        let mut f = tempfile::tempfile().unwrap();
        let mut expected = Vec::new();
        f.write_all(b"old\n").unwrap();
        for n in [8191, 8192, 8193, 24576, 65536] {
            let row = [vec![0xff; n - 1], vec![b'\n']].concat();
            f.write_all(&row).unwrap();
            expected.extend_from_slice(&row);
            assert_eq!(tail(&f, 1, n as u64).unwrap().0, row);
            assert!(tail(&f, 1, n as u64 - 1).is_err());
        }
        let len = expected.len() as u64;
        assert_eq!(tail(&f, 5, len).unwrap(), (expected, len + 4));
        f.write_all(b"\nnew").unwrap();
        let (short, offset) = tail(&f, 2, LOG_LIMIT).unwrap();
        assert_eq!(short, b"\nnew");
        assert_eq!(offset, len + 8);
        assert!(short.capacity() <= 8192);
    }
}
