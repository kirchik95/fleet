use crate::hosts_config::{HostProbeInfo, parse_new_host_probe, validate_ssh_target};
use crate::models::{HistoryJob, HostStatus, MutagenIssue};
use crate::monitor::{Monitor, Query};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::mpsc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunTaskRequest {
    pub host: String,
    pub groups: Vec<String>,
    pub label: String,
    pub cwd: String,
    pub cmd: String,
    pub bg: bool,
    pub exclusive: bool,
    pub locks: Vec<String>,
    pub sync_local_dir: Option<String>,
    pub capture_changes: bool,
    pub queue_priority: Option<String>,
    pub prefer_measured: bool,
    /// The user selected this worker from a forecast. Recheck it before launch.
    pub forecast_choice: bool,
}

mod agent;
mod diagnostics;
mod results;
pub use results::FinishedLog;
mod forward;
pub mod infrastructure;
mod job_issue;
mod updates;
pub use diagnostics::Diagnostics;
pub use job_issue::{JobIssue, UnconfirmedLaunch};
pub use updates::{UpdateOutcome, UpdatePlan, UpdateResult, WorkerUpdate};
mod launch;
pub use launch::{LaunchStep, MeasuredUnavailable};
mod pick_preview;
pub(crate) use pick_preview::valid_preview_name;
pub use pick_preview::{
    Forecast, MeasuredPick, PickCandidate, PickDetails, PickOutcome, PickPreview, WorkerForecast,
};
mod parallel;
pub use parallel::{ParallelNotStarted, ParallelRequest, ParallelState, ParallelTarget};
mod queue;
pub use queue::{QueueDetails, QueueEnd, QueueEntry};
mod live;
pub use agent::{AgentAction, AgentInstall, AgentStatus};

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
    #[serde(
        default,
        deserialize_with = "optional_detail",
        skip_serializing_if = "Option::is_none"
    )]
    pub pick_change: Option<crate::monitor::PickChange>,
    #[serde(
        default,
        deserialize_with = "optional_detail",
        skip_serializing_if = "Option::is_none"
    )]
    pub measured: Option<MeasuredPick>,
    #[serde(
        default,
        deserialize_with = "optional_detail",
        skip_serializing_if = "Option::is_none"
    )]
    pub pick_reason: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

// An unfamiliar explanation from a newer CLI must not hide an accepted job ID.
fn optional_detail<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned>(
    input: D,
) -> Result<Option<T>, D::Error> {
    Ok(serde_json::from_value(serde_json::Value::deserialize(input)?).ok())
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
    pub hosts: Vec<HostStatus>,
    pub elapsed_ms: u64,
}

impl StatusSnapshot {
    /// Finished jobs of all hosts, newest first.
    pub fn history(&self) -> Vec<HistoryJob> {
        Self::history_from(&self.hosts)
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ExecutableStamp {
    pub(super) path: PathBuf,
    pub(super) dev: u64,
    pub(super) ino: u64,
    pub(super) len: u64,
    pub(super) mtime: i64,
    pub(super) mtime_nsec: i64,
    pub(super) ctime: i64,
    pub(super) ctime_nsec: i64,
    pub(super) enriched_path: String,
    pub(super) extra_env: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct FleetClient {
    monitor: Monitor,
    fleet_bin: PathBuf,
    enriched_path: String,
    /// Extra variables for every `fleet` call. Contract tests use them to point at fake workers.
    extra_env: Vec<(String, String)>,
    measured_support: std::sync::Arc<std::sync::Mutex<Option<(ExecutableStamp, bool)>>>,
}

/// Log followers own a local process group containing only the CLI and its SSH reader.
/// The remote job runs separately. Closing the reader must never cancel that job.
struct LogFollower(tokio::process::Child);

impl LogFollower {
    fn spawn(cmd: &mut Command) -> Result<Self> {
        cmd.process_group(0);
        cmd.kill_on_drop(true)
            .spawn()
            .map(Self)
            .context("Failed to start log reader")
    }
}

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

/// Parses `mutagen sync list` output into actionable sync issues.
pub fn parse_mutagen_issues(text: &str) -> Vec<MutagenIssue> {
    let mut sessions: Vec<MutagenIssue> = Vec::new();
    let mut named = false;
    for line in text.lines() {
        let Some((key, value)) = line.trim().split_once(':') else {
            continue;
        };
        let value = value.trim();
        // Mutagen omits the name line of a session without a name. Its commands also accept
        // the identifier from the next line.
        if key == "Name" || key == "Identifier" && !named {
            named = key == "Name";
            sessions.push(MutagenIssue {
                name: value.to_owned(),
                connected: true,
                ..Default::default()
            });
        } else if let Some(item) = sessions.last_mut() {
            match key {
                "Identifier" => named = false,
                "Conflicts" => item.conflicts = value.parse().unwrap_or(0),
                "Status" => item.status = value.to_owned(),
                // Both sides of a session have this line.
                "Connected" => item.connected &= value != "No",
                _ => {}
            }
        }
    }
    sessions.retain(|item| item.conflicts > 0 || !item.connected);
    sessions
}

impl FleetClient {
    pub fn discover() -> Self {
        Self {
            monitor: Monitor::next_demo(),
            fleet_bin: crate::next::next_cli(),
            enriched_path: "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin".into(),
            extra_env: Vec::new(),
            measured_support: std::sync::Arc::new(std::sync::Mutex::new(None)),
        }
    }

    /// Construct a client for an explicit CLI, worker catalog and environment.
    pub fn configured(
        monitor: Monitor,
        fleet_bin: PathBuf,
        enriched_path: String,
        extra_env: Vec<(String, String)>,
    ) -> Self {
        Self {
            monitor,
            fleet_bin,
            enriched_path,
            extra_env,
            measured_support: std::sync::Arc::new(std::sync::Mutex::new(None)),
        }
    }
    pub fn fleet_cmd(&self) -> Command {
        let mut cmd = Command::new(&self.fleet_bin);
        cmd.env("PATH", &self.enriched_path);
        cmd.env("FLEET_CALLER", "fleet-next");
        for key in [
            "FLEET_APP_QUEUE_ID",
            "FLEET_APP_QUEUE_RESTORE",
            "FLEET_APP_QUEUE_DRAFT",
        ] {
            cmd.env_remove(key);
        }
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
        let start = Instant::now();
        let rows = self
            .monitor
            .direct()
            .snapshot(Query {
                include_rex: !no_rex,
                history: 12,
                ..Default::default()
            })
            .await?;
        Ok(StatusSnapshot {
            hosts: rows.into_iter().map(|r| r.host).collect(),
            elapsed_ms: start.elapsed().as_millis() as u64,
        })
    }

    /// The app uses Rust values directly. A cancelled UI drops all in-flight probes.
    pub async fn stream_status(
        &self,
        no_rex: bool,
        deferred: &[(String, String)],
        tx: mpsc::Sender<(usize, HostStatus)>,
    ) -> Result<u64> {
        let start = Instant::now();
        let query = Query {
            include_rex: !no_rex,
            history: 12,
            deferred: deferred.to_vec(),
            ..Default::default()
        };
        tokio::time::timeout(Duration::from_secs(30), async {
            let mut poll = self.monitor.start(query).await?;
            loop {
                tokio::select! {
                    _=tx.closed()=>bail!("Status receiver closed"),
                    next=poll.next()=>{
                        let Some((index,row))=next? else{break;};
                        tx.send((index,row.host)).await.context("Status receiver closed")?;
                    }
                }
            }
            Ok(start.elapsed().as_millis() as u64)
        })
        .await
        .context("Fleet status timed out")?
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

    pub async fn fetch_mutagen_issues(&self) -> Result<Vec<MutagenIssue>> {
        // The simulator has no Mutagen sessions. Avoid launching a process on a timer.
        if self.monitor.is_demo() {
            return Ok(Vec::new());
        }
        let Some(bin) =
            crate::workers::executable(std::ffi::OsStr::new(&self.enriched_path), "mutagen")
        else {
            return Ok(Vec::new());
        };
        let text = self.read_tool(&bin, &["sync", "list"]).await?;
        Ok(parse_mutagen_issues(&text))
    }

    /// Only an explicit user action fetches the job. A previous download is never overwritten.
    pub async fn pull_changes(&self, host: &str, job_id: &str) -> Result<PathBuf> {
        anyhow::ensure!(
            !host.starts_with('-') && !host.contains('/'),
            "Invalid worker name"
        );
        crate::monitor::daemon::protocol::validate_id(job_id)?;
        let result: serde_json::Value = self
            .request_json(&[
                "pull".into(),
                host.into(),
                job_id.into(),
                "--to".into(),
                "~/Downloads/Fleet".into(),
                "--json".into(),
            ])
            .await?;
        anyhow::ensure!(
            result["host"] == host && result["job_id"] == job_id,
            "Unexpected job"
        );
        let preview = PathBuf::from(
            result["changes_preview"]
                .as_str()
                .context("No verified preview available")?,
        );
        let dest = PathBuf::from(
            result["dest"]
                .as_str()
                .context("Missing download directory")?,
        );
        anyhow::ensure!(
            preview == dest.join("changes/preview.diff")
                && preview.canonicalize()? == preview
                && preview.is_file(),
            "Invalid changes preview"
        );
        Ok(preview)
    }

    pub async fn kill_job(&self, host: &str, job_id: &str) -> Result<()> {
        let out = self
            .fleet_cmd()
            .args(["kill", host, job_id, "--json"])
            .output()
            .await
            .context("Failed to execute `fleet kill`")?;

        if !out.status.success() {
            bail!("fleet kill failed: {}", launch::reason(&out));
        }
        Ok(())
    }

    pub async fn probe_new_host(&self, ssh_target: &str) -> Result<HostProbeInfo> {
        let target = ssh_target.trim();
        validate_ssh_target(target)?;
        if let Some(ssh) = self.monitor.ssh_program() {
            return self.probe_ssh(ssh, target).await;
        }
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

    pub async fn inspect_mutagen(&self, session_name: &str) -> Result<String> {
        anyhow::ensure!(
            !session_name.is_empty() && !session_name.starts_with('-'),
            "Invalid Mutagen session"
        );
        self.read_tool(
            std::path::Path::new("mutagen"),
            &["sync", "list", "-l", session_name],
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unknown_selection_reason_never_loses_the_job_reference() {
        let reply: RunTaskResponse = serde_json::from_value(serde_json::json!({
            "ok": true, "host": "worker", "job_id": "job", "pick_change": {"new_constraint": {}},
            "measured": {"unfamiliar": {}}, "pick_reason": {"new_format": true}
        }))
        .unwrap();
        assert_eq!(
            (reply.host.as_str(), reply.job_id.as_str()),
            ("worker", "job")
        );
        assert!(reply.ok && reply.pick_change.is_none());
        assert!(reply.measured.is_none() && reply.pick_reason.is_none());
    }

    #[test]
    fn a_failed_command_gives_its_reason_and_not_its_json() {
        use std::os::unix::process::ExitStatusExt;
        let reply = |stdout: &str, stderr: &str| {
            launch::reason(&std::process::Output {
                status: std::process::ExitStatus::from_raw(256),
                stdout: stdout.into(),
                stderr: stderr.into(),
            })
        };
        let json = r#"{"error":"The job is not running","ok":false}"#;
        assert_eq!(reply(json, ""), "The job is not running");
        assert_eq!(reply(json, "fleet: a warning"), "The job is not running");
        assert_eq!(reply("", " ssh failed \n"), "ssh failed");
        assert_eq!(reply("plain text", ""), "plain text");
    }
    use tokio::io::{AsyncBufReadExt, BufReader};

    fn request(cwd: &str, sync: Option<&str>) -> RunTaskRequest {
        RunTaskRequest {
            host: "auto".to_string(),
            groups: Vec::new(),
            label: "rspec".to_string(),
            cwd: cwd.to_string(),
            cmd: "bundle exec rspec".to_string(),
            bg: true,
            exclusive: false,
            locks: Vec::new(),
            sync_local_dir: sync.map(str::to_string),
            capture_changes: false,
            queue_priority: None,
            prefer_measured: false,
            forecast_choice: false,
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
    fn measured_auto_keeps_all_options_and_isolates_a_copy_once() {
        let mut req = request("", Some("/my project"));
        req.groups = vec!["home".into(), "spare".into()];
        req.locks = vec!["db".into(), "port-8080".into()];
        req.queue_priority = Some("low".into());
        req.bg = false;
        let ordinary = req.cli_preview();
        assert!(!ordinary.contains("--prefer-measured") && !ordinary.contains("--isolated"));
        req.prefer_measured = true;
        let auto = req.cli_preview();
        assert!(auto.contains("--sync '/my project' --isolated"));
        assert!(auto.contains("--fast-single --prefer-measured"));
        assert_eq!(
            auto.replace(" --prefer-measured", "")
                .replace(" --isolated", ""),
            ordinary
        );
        req.capture_changes = true;
        let capture = req.cli_preview();
        assert_eq!(capture.matches("--isolated").count(), 1);
        assert!(capture.contains("--isolated --capture-changes"));
        req.host = "studio".into();
        req.capture_changes = false;
        let manual = req.cli_preview();
        assert!(!manual.contains("--prefer-measured") && !manual.contains("--isolated"));
        req.forecast_choice = true;
        let accepted = req.cli_preview();
        assert!(accepted.contains("--isolated") && !accepted.contains("--prefer-measured"));
    }

    fn preview_client() -> FleetClient {
        FleetClient::configured(
            Monitor::read_only("hosts.json".into(), "unused-ssh".into(), None),
            "unused-fleet".into(),
            String::new(),
            Vec::new(),
        )
    }

    #[test]
    fn only_a_named_forecast_choice_requests_a_recheck_even_in_the_queue() {
        let client = preview_client();
        let mut req = request("", Some("/project"));
        req.forecast_choice = true;
        assert!(!req.cli_preview().contains("--forecast-choice"));
        req.cwd = "~/work".into();
        assert!(!req.cli_preview().contains("--forecast-choice"));
        req.cwd.clear();
        req.host = "studio".into();
        req.groups = vec!["home".into(), "reserve".into()];
        req.locks = vec!["db".into()];
        let accepted = req.cli_preview();
        assert!(accepted.contains("run --host studio --sync /project"));
        assert!(accepted.contains("--forecast-choice") && !accepted.contains("--isolated"));
        req.queue_priority = Some("high".into());
        let queued = client.preview_with_wait(&req, Some(90));
        assert!(queued.contains("--queue --priority high --wait-lock 90"));
        assert_eq!(queued.matches("--forecast-choice").count(), 1);
        req.forecast_choice = false;
        assert_eq!(
            queued.replace(" --forecast-choice", ""),
            client.preview_with_wait(&req, Some(90))
        );
    }

    #[tokio::test]
    async fn a_forecast_choice_cannot_sync_before_the_worker_is_rechecked() {
        let mut req = request("~/work", Some("/project"));
        req.host = "studio".into();
        req.forecast_choice = true;
        let error = preview_client()
            .run_task_observed(&req, None, |_| panic!("unexpected launch step"))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("empty worker folder"));
    }

    #[test]
    fn groups_limit_pick_copy_and_launch_for_an_explicit_destination() {
        let mut req = request("~/work/app", Some("/path/to/my-repo"));
        req.groups = vec!["home".into(), "office".into()];
        let preview = req.cli_preview();
        assert_eq!(
            preview
                .matches("--group home --fallback-group office")
                .count(),
            3
        );
        req.host = "signer".into();
        req.groups.truncate(1);
        let preview = req.cli_preview();
        assert_eq!(preview.matches("--group home").count(), 2);
        assert!(preview.contains("run --host signer"));
        assert!(!preview.contains("fallback") && !preview.contains("pick"));
    }

    #[test]
    fn capture_is_explicit_and_uses_a_one_off_copy() {
        let mut req = request("", Some("/path/to/my-repo"));
        assert!(!req.cli_preview().contains("--capture-changes"));
        req.capture_changes = true;
        assert!(
            req.cli_preview()
                .contains("--sync /path/to/my-repo --isolated --capture-changes")
        );
    }

    #[test]
    fn named_locks_apply_to_both_pick_and_run() {
        let mut req = request("~/work/app", Some("/path/to/my-repo"));
        req.locks = vec!["db".into(), "port-8080".into()];
        let preview = req.cli_preview();
        assert_eq!(preview.matches("--lock db --lock port-8080").count(), 2);
        assert!(!preview.contains("--exclusive"));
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
        let mut req = request("~/work/app", None);
        req.bg = false;
        req.label = "two words".into();
        let preview = req.cli_preview();
        assert!(preview.contains("--bg --json --no-rex"));
        assert!(preview.contains("--label 'two words'"));
        assert!(preview.contains("--fast-single"));
        assert!(preview.contains("--cwd '~/work/app' -- 'bundle exec rspec'"));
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

    #[test]
    fn status_history_is_flattened_newest_first() {
        let raw = r#"[
            {"name":"a","history":[{"id":"1","finished_at":10},{"id":"2","finished_at":30}]},
            {"name":"b","history":[{"id":"3","finished_at":20,"session":"s1"}]}]"#;
        let snap = StatusSnapshot {
            hosts: serde_json::from_str(raw).unwrap(),
            elapsed_ms: 0,
        };
        let hist = snap.history();
        let ids: Vec<&str> = hist.iter().map(|j| j.id.as_str()).collect();
        assert_eq!(ids, ["2", "3", "1"]);
        assert_eq!(hist[1].host, "b");
        assert_eq!(hist[1].session, "s1");
    }

    #[test]
    fn parse_mutagen_issues_reports_conflicts_and_disconnected_sessions() {
        // The layout of Mutagen 0.18: only a session with a name has a `Name` line.
        let session = |name: &str, id: &str, alpha: &str, beta: &str, rest: &str| {
            format!(
                "{name}Identifier: {id}\nAlpha:\n\tURL: /a\n\tConnected: {alpha}\n\
                 Beta:\n\tURL: w1:/b\n\tConnected: {beta}\n{rest}\n{}\n",
                "-".repeat(80)
            )
        };
        let watching = "Status: Watching for changes";
        let conflicts = format!("Conflicts: 2\n{watching}");
        let text = [
            session("Name: healthy\n", "sync_1", "Yes", "Yes", watching),
            session("Name: conflicted\n", "sync_2", "Yes", "Yes", &conflicts),
            session("", "sync_3", "Yes", "No", "Status: Connecting to beta"),
            session("", "sync_4", "Yes", "Yes", watching),
            session("Name: alpha\n", "sync_5", "No", "Yes", "Status: Connecting"),
        ]
        .concat();
        let issues: Vec<_> = parse_mutagen_issues(&text)
            .into_iter()
            .map(|v| (v.name, v.conflicts, v.status, v.connected))
            .collect();
        let row = |name: &str, conflicts, status: &str, connected| {
            (name.to_owned(), conflicts, status.to_owned(), connected)
        };
        assert_eq!(
            issues,
            [
                row("conflicted", 2, "Watching for changes", true),
                row("sync_3", 0, "Connecting to beta", false),
                row("alpha", 0, "Connecting", false),
            ]
        );
    }
}

#[cfg(test)]
#[path = "cli_contract_tests.rs"]
mod contract_tests;
