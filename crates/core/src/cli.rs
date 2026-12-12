use crate::hosts_config::{
    HostProbeInfo, NEW_HOST_PROBE_SCRIPT, parse_new_host_probe, validate_ssh_target,
};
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

impl RunTaskRequest {
    fn sync_dir(&self) -> Option<&str> {
        self.sync_local_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    /// Human-readable CLI preview shown inside the Run Task Sheet.
    pub fn cli_preview(&self) -> String {
        let mut parts = Vec::new();
        let cwd = self.cwd.trim();
        let sync_dir = self.sync_dir();
        // With an explicit remote dir the tree is synced into it first; otherwise
        // `fleet run --sync` picks the host, copies the tree, and runs inside the copy.
        let sync_into_cwd = sync_dir.is_some() && !cwd.is_empty();
        if let (Some(dir), true) = (sync_dir, sync_into_cwd) {
            parts.push(format!("fleet sync {dir} {}:{cwd} &&", self.host));
        }
        parts.push("fleet run".to_string());
        parts.push(format!("--host {}", self.host));
        if let (Some(dir), false) = (sync_dir, sync_into_cwd) {
            parts.push(format!("--sync {dir}"));
        }
        if self.host == "auto" && self.fast_single {
            parts.push("--fast-single".to_string());
        }
        if self.bg {
            parts.push("--bg".to_string());
        }
        if self.exclusive {
            parts.push("--exclusive".to_string());
        }
        if !self.label.trim().is_empty() {
            parts.push(format!("--label {}", self.label.trim()));
        }
        if !cwd.is_empty() {
            parts.push(format!("--cwd {cwd}"));
        }
        let cmd_text = if self.cmd.trim().is_empty() {
            "<command>"
        } else {
            self.cmd.trim()
        };
        parts.push(format!("-- '{cmd_text}'"));
        parts.join(" ")
    }
}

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
    let valid = match std::str::from_utf8(buf) {
        Ok(_) => buf.len(),
        // An incomplete trailing character: wait for the rest of its bytes.
        Err(e) if e.error_len().is_none() => e.valid_up_to(),
        // Bytes that are not UTF-8 at all: replace them and move on.
        Err(_) => {
            let text = String::from_utf8_lossy(buf).into_owned();
            buf.clear();
            return text;
        }
    };
    let rest = buf.split_off(valid);
    let text = String::from_utf8_lossy(buf).into_owned();
    *buf = rest;
    text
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
        let home = std::env::var("HOME").unwrap_or_default();
        let mut candidates = Vec::new();
        if !home.is_empty() {
            candidates.push(PathBuf::from(&home).join(".local/bin/fleet"));
            candidates.push(PathBuf::from(&home).join(".agents/skills/remote-hosts/scripts/fleet"));
        }
        candidates.push(PathBuf::from("/opt/homebrew/bin/fleet"));
        candidates.push(PathBuf::from("/usr/local/bin/fleet"));
        let fleet_bin = candidates
            .into_iter()
            .find(|p| p.exists())
            .unwrap_or_else(|| PathBuf::from("fleet"));

        let existing_path = std::env::var("PATH").unwrap_or_default();
        let enriched_path = if !home.is_empty() {
            let rex_dir = format!(
                "{home}/Library/Application Support/com.superlogical.rex/RexServer/Versions/Current/Rex Server.app/Contents/MacOS"
            );
            format!(
                "{home}/.local/bin:/opt/homebrew/bin:/usr/local/bin:{rex_dir}:/usr/bin:/bin:/usr/sbin:/sbin:{existing_path}"
            )
        } else {
            format!(
                "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin:{existing_path}"
            )
        };

        Self {
            fleet_bin,
            enriched_path,
            extra_env: Vec::new(),
        }
    }

    fn fleet_cmd(&self) -> Command {
        let mut cmd = Command::new(&self.fleet_bin);
        cmd.env("PATH", &self.enriched_path);
        cmd.env("FLEET_CALLER", "fleet-app");
        cmd.envs(self.extra_env.iter().map(|(k, v)| (k, v)));
        cmd.stdin(Stdio::null());
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
        cmd
    }

    fn tool_cmd(&self, bin: &str) -> Command {
        let mut cmd = Command::new(bin);
        cmd.env("PATH", &self.enriched_path);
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
        tx: mpsc::Sender<(usize, HostStatus)>,
    ) -> Result<u64> {
        let start = Instant::now();
        let mut child = self
            .fleet_cmd()
            .args(status_args(no_rex))
            .arg("--stream")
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
                read = stdout.read(&mut buf) => match read {
                    Ok(0) | Err(_) => break,
                    Ok(n) => pending.extend_from_slice(&buf[..n]),
                },
            }
        }
        if !pending.is_empty() {
            let _ = tx
                .send(String::from_utf8_lossy(&pending).into_owned())
                .await;
        }
        let _ = child.0.wait().await;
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

    /// Removes the named containers and returns how many were requested.
    pub async fn remove_containers(&self, host_ssh: &str, names: &[String]) -> Result<usize> {
        if names.is_empty() {
            return Ok(0);
        }
        let quoted: Vec<String> = names.iter().map(|n| shell_quote(n)).collect();
        let remote_cmd = format!(
            "export PATH=\"/opt/homebrew/bin:/usr/local/bin:$PATH\"; docker rm -f {}",
            quoted.join(" ")
        );
        let out = self
            .tool_cmd("ssh")
            .args([
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=5",
                host_ssh,
                &remote_cmd,
            ])
            .output()
            .await
            .context("Failed to execute remote docker rm -f")?;

        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            bail!("docker rm -f ({host_ssh}) failed: {}", err.trim());
        }
        Ok(names.len())
    }

    pub async fn run_task(&self, req: &RunTaskRequest) -> Result<RunTaskResponse> {
        let label = req.label.trim();
        let cmd_str = req.cmd.trim();
        if cmd_str.is_empty() {
            bail!("command is empty");
        }

        let mut target_host = req.host.trim().to_string();
        let effective_cwd = req.cwd.trim().to_string();
        let mut sync_in_run: Option<String> = None;

        if let Some(local_dir) = req.sync_dir() {
            if effective_cwd.is_empty() {
                // One call: fleet picks the host (preferring a warm copy), syncs, and runs inside it.
                sync_in_run = Some(local_dir.to_string());
            } else {
                // Explicit remote dir: sync into it, then run there.
                if target_host == "auto" {
                    let mut pick_args = vec!["pick", "--json"];
                    if req.fast_single {
                        pick_args.push("--fast-single");
                    }
                    let pick_out = self
                        .fleet_cmd()
                        .args(&pick_args)
                        .output()
                        .await
                        .context("Failed to execute `fleet pick` before sync")?;
                    let picked: PickResponse =
                        serde_json::from_slice(&pick_out.stdout).unwrap_or_default();
                    if !pick_out.status.success() || !picked.ok || picked.host.is_empty() {
                        let msg = picked.error.filter(|s| !s.is_empty()).unwrap_or_else(|| {
                            String::from_utf8_lossy(&pick_out.stderr).trim().to_string()
                        });
                        bail!("fleet pick failed: {msg}");
                    }
                    target_host = picked.host;
                }
                let target = format!("{target_host}:{effective_cwd}");
                let sync_out = self
                    .fleet_cmd()
                    .args(["sync", local_dir, &target, "--json"])
                    .output()
                    .await
                    .context("Failed to execute `fleet sync`")?;
                let sync_parsed: SyncResponse =
                    serde_json::from_slice(&sync_out.stdout).unwrap_or_default();
                if !sync_out.status.success() || !sync_parsed.ok {
                    let msg = sync_parsed
                        .error
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| {
                            let err = String::from_utf8_lossy(&sync_out.stderr);
                            if !err.trim().is_empty() {
                                err.trim().to_string()
                            } else {
                                String::from_utf8_lossy(&sync_out.stdout).trim().to_string()
                            }
                        });
                    bail!("fleet sync failed: {msg}");
                }
            }
        }

        let mut args = vec![
            "run".to_string(),
            "--host".to_string(),
            target_host.clone(),
            "--caller".to_string(),
            "fleet-app".to_string(),
            "--bg".to_string(),
            "--json".to_string(),
        ];
        if !label.is_empty() {
            args.push("--label".to_string());
            args.push(label.to_string());
        }
        if let Some(dir) = sync_in_run {
            args.push("--sync".to_string());
            args.push(dir);
        }
        if !req.bg {
            // Even when Rex bg toggle is off, run detached via nohup so GUI never freezes
            args.push("--no-rex".to_string());
        }
        if req.exclusive {
            args.push("--exclusive".to_string());
        }
        if target_host == "auto" && req.fast_single {
            args.push("--fast-single".to_string());
        }
        if !effective_cwd.is_empty() {
            args.push("--cwd".to_string());
            args.push(effective_cwd);
        }
        args.push("--".to_string());
        args.push(cmd_str.to_string());

        let out = self
            .fleet_cmd()
            .args(&args)
            .output()
            .await
            .context("Failed to execute `fleet run`")?;

        let parsed: RunTaskResponse =
            serde_json::from_slice(&out.stdout).unwrap_or_else(|_| RunTaskResponse {
                ok: out.status.success(),
                error: Some(String::from_utf8_lossy(&out.stderr).trim().to_string()),
                ..Default::default()
            });
        if !out.status.success() || !parsed.ok {
            let msg = parsed
                .error
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| String::from_utf8_lossy(&out.stderr).trim().to_string());
            bail!("fleet run failed: {msg}");
        }
        Ok(parsed)
    }

    pub async fn probe_new_host(&self, ssh_target: &str) -> Result<HostProbeInfo> {
        let target = ssh_target.trim();
        validate_ssh_target(target)?;

        let remote_cmd = format!("sh -c {}", shell_quote(NEW_HOST_PROBE_SCRIPT));
        let mut cmd = self.tool_cmd("ssh");
        cmd.kill_on_drop(true);
        cmd.args([
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=5",
            "--",
            target,
            &remote_cmd,
        ]);

        let out = tokio::time::timeout(Duration::from_secs(9), cmd.output())
            .await
            .map_err(|_| anyhow::anyhow!("SSH probe timed out after 9s ({target})"))?
            .with_context(|| format!("Failed to execute ssh probe for {target}"))?;

        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let detail = if err.is_empty() {
                format!("exit code {}", out.status.code().unwrap_or(-1))
            } else {
                err
            };
            bail!("SSH failed ({target}): {detail}");
        }

        let stdout = String::from_utf8_lossy(&out.stdout);
        parse_new_host_probe(&stdout)
    }

    pub async fn inspect_mutagen(&self, session_name: &str) -> Result<String> {
        let out = self
            .tool_cmd("mutagen")
            .args(["sync", "list", "-l", session_name])
            .output()
            .await
            .context("Failed to execute `mutagen sync list -l`")?;
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        if text.trim().is_empty() {
            Ok(String::from_utf8_lossy(&out.stderr).to_string())
        } else {
            Ok(text)
        }
    }
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\"'\"'"))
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
        assert!(preview.starts_with("fleet run --host auto --sync /path/to/my-repo"));
        assert!(!preview.contains("fleet sync"));
        assert!(!preview.contains("--cwd"));
    }

    #[test]
    fn cli_preview_syncs_into_explicit_remote_dir() {
        let preview = request("~/work/app", Some("/path/to/my-repo")).cli_preview();
        assert!(preview.starts_with("fleet sync /path/to/my-repo auto:~/work/app && fleet run"));
        assert!(preview.contains("--cwd ~/work/app"));
        assert!(!preview.contains("--sync "));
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
