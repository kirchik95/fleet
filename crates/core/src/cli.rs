use crate::hosts_config::{HostProbeInfo, parse_new_host_probe, validate_ssh_target};
use crate::models::{
    CleanAuditResponse, FleetStatusResponse, HistoryJob, HostStatus, MutagenIssue,
};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;

#[derive(Debug, Clone)]
pub struct RunTaskRequest {
    pub host: String,
    pub label: String,
    pub cwd: String,
    pub cmd: String,
    pub bg: bool,
    pub exclusive: bool,
    pub fast_single: bool,
    pub sync_local_dir: Option<String>,
}

mod launch;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RunTaskResponse {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub job_id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub launched_via: String,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PickResponse {
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    host: String,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct SyncResponse {
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    error: Option<String>,
}

/// Takes the longest valid UTF-8 prefix out of `buf`.
/// A multi-byte character cut by a read boundary stays in `buf` for the next call.
pub fn take_utf8_prefix(buf: &mut Vec<u8>) -> String {
    // The usual case transfers the allocation to the consumer without copying the log.
    match String::from_utf8(std::mem::take(buf)) {
        Ok(text) => text,
        Err(err) => {
            let invalid = err.utf8_error();
            let mut bytes = err.into_bytes();
            if invalid.error_len().is_none() {
                *buf = bytes.split_off(invalid.valid_up_to());
            }
            String::from_utf8_lossy(&bytes).into_owned()
        }
    }
}

#[derive(Debug, Clone)]
pub struct StatusSnapshot {
    pub response: FleetStatusResponse,
    pub elapsed_ms: u64,
}

impl StatusSnapshot {
    /// Finished jobs of all hosts, newest first.
    pub fn history(&self) -> Vec<HistoryJob> {
        Self::history_from(&self.response.hosts)
    }

    pub fn history_from(hosts: &[HostStatus]) -> Vec<HistoryJob> {
        let mut flat: Vec<HistoryJob> = Vec::new();
        for host in hosts {
            for job in &host.history {
                let mut job = job.clone();
                if job.host.is_empty() {
                    job.host = host.name.clone();
                }
                flat.push(job);
            }
        }
        flat.sort_by_key(|a| std::cmp::Reverse(a.finished_at));
        flat
    }
}

#[derive(Debug, Clone)]
pub struct FleetClient {
    fleet_bin: PathBuf,
    enriched_path: String,
    /// Extra variables for every `fleet` call. Contract tests use them to point at fake workers.
    extra_env: Vec<(String, String)>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum StatusLine {
    Host {
        index: usize,
        host: Box<HostStatus>,
    },
    Done {
        ok: bool,
        count: usize,
        timestamp: i64,
    },
}

/// Publish host rows immediately. Only a complete, validated stream may remove missing hosts.
async fn read_status_rows(
    input: impl AsyncRead + Unpin,
    tx: mpsc::Sender<(usize, HostStatus)>,
) -> Result<()> {
    let mut lines = BufReader::new(input).lines();
    let mut indices = std::collections::BTreeSet::new();
    let mut names = std::collections::HashSet::new();
    let mut finished = false;
    while let Some(line) = lines.next_line().await? {
        if finished {
            bail!("Unexpected output after status completion");
        }
        let row: StatusLine = serde_json::from_str(&line).with_context(|| {
            // CLI validation errors are written as one JSON object, not as status rows.
            let error = serde_json::from_str::<serde_json::Value>(&line)
                .ok()
                .and_then(|value| value.get("error")?.as_str().map(str::to_owned));
            error.unwrap_or_else(|| "Invalid status row".to_string())
        })?;
        match row {
            StatusLine::Host { index, host } => {
                if host.name.trim().is_empty()
                    || !indices.insert(index)
                    || !names.insert(host.name.clone())
                {
                    bail!("Invalid or duplicate status host at index {index}");
                }
                tx.send((index, *host))
                    .await
                    .context("Status receiver closed")?;
            }
            StatusLine::Done {
                ok,
                count,
                timestamp,
            } => {
                if !ok
                    || timestamp < 0
                    || count != indices.len()
                    || indices.last().is_some_and(|&last| last >= count)
                {
                    bail!("Incomplete status poll");
                }
                finished = true;
            }
        }
    }
    if !finished {
        bail!("Status stream ended before completion");
    }
    Ok(())
}

/// Log followers own a local process group containing only the CLI and its SSH reader.
/// The remote job runs separately. Closing the reader must never cancel that job.
struct LogFollower(tokio::process::Child);

impl LogFollower {
    fn spawn(cmd: &mut Command) -> Result<Self> {
        #[cfg(unix)]
        cmd.process_group(0);
        cmd.kill_on_drop(true)
            .spawn()
            .map(Self)
            .context("Failed to start log reader")
    }
}

#[cfg(unix)]
impl Drop for LogFollower {
    fn drop(&mut self) {
        // Child::id becomes None after wait. Until wait the PID remains reserved.
        if let Some(pid) = self
            .0
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .filter(|&id| id > 1)
        {
            // SAFETY: process_group(0) made this child the leader of its own group.
            unsafe {
                libc::killpg(pid, libc::SIGTERM);
            }
        }
    }
}

/// Arguments of `fleet status` for the main window. Contract tests run the same list.
fn status_args(no_rex: bool) -> Vec<&'static str> {
    // One probe per host returns live state and recent history together.
    // The slower Rex block listing is opt-in for JSON output.
    let mut args = vec!["status", "--json", "--timeout", "6", "--history", "12"];
    if !no_rex {
        args.push("--rex");
    }
    args
}

/// Arguments of the `fleet clean` audit. Contract tests run the same list.
const CLEAN_AUDIT_ARGS: [&str; 4] = ["clean", "--json", "--timeout", "6"];

impl FleetClient {
    pub fn discover() -> Self {
        Self {
            fleet_bin: crate::next::next_cli(),
            enriched_path: "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin".into(),
            extra_env: Vec::new(),
        }
    }

    fn fleet_cmd(&self) -> Command {
        let mut cmd = Command::new(&self.fleet_bin);
        cmd.env("PATH", &self.enriched_path);
        cmd.env("FLEET_CALLER", "fleet-next");
        cmd.envs(self.extra_env.iter().map(|(k, v)| (k, v)));
        cmd.stdin(Stdio::null());
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
        cmd
    }

    pub async fn fetch_status(&self) -> Result<StatusSnapshot> {
        self.fetch_status_opts(false).await
    }

    pub async fn fetch_status_opts(&self, no_rex: bool) -> Result<StatusSnapshot> {
        let t0 = Instant::now();
        let out = self
            .fleet_cmd()
            .args(status_args(no_rex))
            .output()
            .await
            .context("Failed to execute `fleet status --json`")?;

        let elapsed_ms = t0.elapsed().as_millis() as u64;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            bail!("fleet status failed: {}", err.trim());
        }
        let response: FleetStatusResponse =
            serde_json::from_slice(&out.stdout).context("Invalid JSON from `fleet status`")?;
        Ok(StatusSnapshot {
            response,
            elapsed_ms,
        })
    }

    /// Deliver individual hosts before the slowest worker finishes.
    pub async fn stream_status(
        &self,
        no_rex: bool,
        deferred: &[(String, String)],
        tx: mpsc::Sender<(usize, HostStatus)>,
    ) -> Result<u64> {
        let start = Instant::now();
        let mut cmd = self.fleet_cmd();
        cmd.args(status_args(no_rex)).arg("--stream");
        for (name, ssh) in deferred {
            cmd.arg("--defer-offline").arg(name).arg(ssh);
        }
        let mut child = cmd
            .kill_on_drop(true)
            .spawn()
            .context("Failed to start fleet status")?;
        let stdout = child.stdout.take().context("Missing status output")?;
        // Drain stderr concurrently so diagnostic output cannot block stdout.
        let (rows, output) = tokio::time::timeout(Duration::from_secs(30), async move {
            tokio::join!(read_status_rows(stdout, tx), child.wait_with_output())
        })
        .await
        .context("Fleet status timed out")?;
        let output = output?;
        if !output.status.success() && !output.stderr.is_empty() {
            bail!(
                "fleet status failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        rows?;
        if !output.status.success() {
            bail!("fleet status failed: {}", output.status);
        }
        Ok(start.elapsed().as_millis() as u64)
    }

    /// Follow a job log with `fleet logs -f`: sends the last `lines` lines, then new output
    /// until the job ends. Returns when the job ends, the stream breaks, or `tx` is closed.
    pub async fn stream_logs(
        &self,
        host: &str,
        job_id: &str,
        lines: usize,
        tx: mpsc::Sender<String>,
    ) -> Result<()> {
        let mut cmd = self.fleet_cmd();
        cmd.args(["logs", host, job_id, "-n", &lines.to_string(), "-f"]);
        cmd.stderr(Stdio::null());
        let mut child = LogFollower::spawn(&mut cmd)?;
        let mut stdout = child
            .0
            .stdout
            .take()
            .context("`fleet logs -f` has no stdout")?;

        const MAX_BATCH: usize = 96 * 1024;
        let mut pending: Vec<u8> = Vec::new();
        let mut buf = vec![0u8; 16 * 1024];
        // Batch output so a chatty job does not redraw the UI for every line.
        let mut flush = tokio::time::interval(Duration::from_millis(150));
        flush.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = tx.closed() => return Ok(()),
                _ = flush.tick(), if !pending.is_empty() => {
                    let text = take_utf8_prefix(&mut pending);
                    if !text.is_empty() && tx.send(text).await.is_err() {
                        return Ok(());
                    }
                }
                read = stdout.read(&mut buf) => {
                    let n = read.context("Read job log")?;
                    if n == 0 {
                        break;
                    }
                    pending.extend_from_slice(&buf[..n]);
                    // Bound memory even if a single job fills the pipe between timer ticks.
                    if pending.len() >= MAX_BATCH && tx.send(take_utf8_prefix(&mut pending)).await.is_err() {
                        return Ok(());
                    }
                },
            }
        }
        if !pending.is_empty() {
            let _ = tx
                .send(String::from_utf8_lossy(&pending).into_owned())
                .await;
        }
        let status = child.0.wait().await?;
        if !status.success() {
            bail!("Reading the job log failed ({status})");
        }
        Ok(())
    }

    pub async fn fetch_logs(&self, host: &str, job_id: &str, lines: usize) -> Result<String> {
        let out = self
            .fleet_cmd()
            .args(["logs", host, job_id, "-n", &lines.to_string()])
            .kill_on_drop(true)
            .output()
            .await
            .context("Failed to execute `fleet logs`")?;

        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            bail!("{}", err.trim());
        }
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    }

    pub async fn fetch_clean_audit(&self) -> Result<CleanAuditResponse> {
        self.audit(&CLEAN_AUDIT_ARGS).await
    }

    pub async fn fetch_mutagen_issues(&self) -> Result<Vec<MutagenIssue>> {
        let audit = self.audit(&["clean", "--json", "--mutagen-only"]).await?;
        Ok(audit.mutagen_issues)
    }

    async fn audit(&self, args: &[&str]) -> Result<CleanAuditResponse> {
        let out = self
            .fleet_cmd()
            .args(args)
            .output()
            .await
            .context("Failed to execute `fleet clean --json`")?;

        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            bail!("fleet clean failed: {}", err.trim());
        }
        let parsed: CleanAuditResponse =
            serde_json::from_slice(&out.stdout).context("Invalid JSON from `fleet clean`")?;
        if !parsed.ok {
            bail!("fleet clean returned an unsuccessful audit");
        }
        Ok(parsed)
    }

    pub async fn kill_job(&self, host: &str, job_id: &str) -> Result<()> {
        let out = self
            .fleet_cmd()
            .args(["kill", host, job_id, "--json"])
            .output()
            .await
            .context("Failed to execute `fleet kill`")?;

        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            let stdout = String::from_utf8_lossy(&out.stdout);
            bail!(
                "fleet kill failed: {}",
                if !err.trim().is_empty() {
                    err.trim()
                } else {
                    stdout.trim()
                }
            );
        }
        Ok(())
    }

    // No external tool invocation from the simulation, including the Add Host dialog.
    pub async fn probe_new_host(&self, ssh_target: &str) -> Result<HostProbeInfo> {
        let target = ssh_target.trim();
        validate_ssh_target(target)?;
        if target == "demo-offline" {
            bail!("Simulated unreachable worker");
        }
        let (os, arch, cpu, docker) = if target == "demo-mac" {
            ("Darwin", "arm64", "Apple M4", "")
        } else {
            ("Linux", "x86_64", "Demo CPU", "native")
        };
        parse_new_host_probe(&format!(
            "OS={os}\nARCH={arch}\nCORES=10\nMEM_BYTES=17179869184\nCPU={cpu}\nDOCKER={docker}\nRSYNC=1\n"
        ))
    }

    pub async fn inspect_mutagen(&self, _session_name: &str) -> Result<String> {
        Ok("Fleet Next · simulation".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(cwd: &str, sync: Option<&str>) -> RunTaskRequest {
        RunTaskRequest {
            host: "auto".to_string(),
            label: "rspec".to_string(),
            cwd: cwd.to_string(),
            cmd: "bundle exec rspec".to_string(),
            bg: true,
            exclusive: false,
            fast_single: true,
            sync_local_dir: sync.map(str::to_string),
        }
    }

    #[test]
    fn cli_preview_uses_run_sync_when_no_remote_dir_is_given() {
        let preview = request("", Some("/path/to/my-repo")).cli_preview();
        assert!(preview.starts_with("fleet-next run --host auto --sync /path/to/my-repo"));
        assert!(!preview.contains("fleet sync"));
        assert!(!preview.contains("--cwd"));
    }

    #[test]
    fn cli_preview_syncs_into_explicit_remote_dir() {
        let mut req = request("~/work/app", Some("/path/to/my-repo"));
        req.exclusive = true;
        let preview = req.cli_preview();
        assert!(preview.starts_with("fleet-next pick --json --fast-single --exclusive"));
        assert_eq!(preview.matches("--exclusive").count(), 2);
        assert!(preview.contains("fleet-next sync /path/to/my-repo '<selected-host>:~/work/app'"));
        assert!(preview.contains("fleet-next run --host '<selected-host>'"));
        assert!(preview.contains("--cwd '~/work/app'"));
        assert!(!preview.contains("--sync "));
    }

    #[test]
    fn preview_without_rex_still_runs_detached() {
        let mut req = request("", None);
        req.bg = false;
        req.label = "two words".into();
        let preview = req.cli_preview();
        assert!(preview.contains("--bg --json --no-rex"));
        assert!(preview.contains("--label 'two words'"));
    }

    #[test]
    fn cli_preview_omits_empty_label() {
        let mut req = request("", None);
        req.label = "  ".to_string();
        assert!(!req.cli_preview().contains("--label"));
    }

    #[test]
    fn utf8_prefix_keeps_a_split_character_for_the_next_read() {
        let bytes = "лог ✓".as_bytes();
        let mut buf = bytes[..bytes.len() - 1].to_vec();
        assert_eq!(take_utf8_prefix(&mut buf), "лог ");
        assert_eq!(buf.len(), 2);
        buf.push(bytes[bytes.len() - 1]);
        assert_eq!(take_utf8_prefix(&mut buf), "✓");
        assert!(buf.is_empty());

        let mut invalid = vec![b'a', 0xff, b'b'];
        assert_eq!(take_utf8_prefix(&mut invalid), "a\u{fffd}b");
        assert!(invalid.is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancelling_a_quiet_follower_closes_its_descendants_pipes() {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "sleep 10 & echo ready; wait"])
            .stdout(Stdio::piped());
        let mut follower = LogFollower::spawn(&mut cmd).unwrap();
        let mut pipe = BufReader::new(follower.0.stdout.take().unwrap()).lines();
        assert_eq!(pipe.next_line().await.unwrap().as_deref(), Some("ready"));
        drop(follower);
        let eof = tokio::time::timeout(Duration::from_secs(2), pipe.next_line()).await;
        assert!(
            eof.expect("quiet reader survived cancellation")
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn streamed_status_preserves_arrival_order_and_index() {
        let lines = br#"{"type":"host","index":1,"host":{"name":"fast"}}
{"type":"host","index":0,"host":{"name":"slow"}}
{"type":"done","ok":true,"timestamp":123,"count":2}
"#;
        let (tx, mut rx) = mpsc::channel(2);
        read_status_rows(&lines[..], tx).await.unwrap();
        let (index, first) = rx.recv().await.unwrap();
        assert_eq!((index, first.name.as_str()), (1, "fast"));
        assert_eq!(rx.recv().await.unwrap().0, 0);
        assert!(rx.recv().await.is_none());
    }

    #[tokio::test]
    async fn incomplete_or_ambiguous_status_cannot_commit() {
        let row = r#"{"type":"host","index":0,"host":{"name":"worker"}}"#;
        let done = r#"{"type":"done","ok":true,"timestamp":123,"count":1}"#;
        for data in [
            row.to_string(),
            done.to_string(),
            format!("{row}\n{row}\n{done}"),
            format!("{row}\n{done}\n{row}"),
            format!("{}\n{done}", row.replace('0', "1")),
            format!("{row}\n{}", done.replace("true", "false")),
        ] {
            let (tx, _rx) = mpsc::channel(4);
            assert!(
                read_status_rows(data.as_bytes(), tx).await.is_err(),
                "{data}"
            );
        }
    }

    #[test]
    fn status_history_is_flattened_newest_first() {
        let raw = r#"{"ok":true,"hosts":[
            {"name":"a","history":[{"id":"1","finished_at":10},{"id":"2","finished_at":30}]},
            {"name":"b","history":[{"id":"3","finished_at":20,"session":"s1"}]}]}"#;
        let snap = StatusSnapshot {
            response: serde_json::from_str(raw).unwrap(),
            elapsed_ms: 0,
        };
        let hist = snap.history();
        let ids: Vec<&str> = hist.iter().map(|j| j.id.as_str()).collect();
        assert_eq!(ids, ["2", "3", "1"]);
        assert_eq!(hist[1].host, "b");
        assert_eq!(hist[1].session, "s1");
    }
}

#[cfg(test)]
#[path = "cli_contract_tests.rs"]
mod contract_tests;
