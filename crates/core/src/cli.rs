use crate::hosts_config::{
    HostProbeInfo, parse_new_host_probe, validate_ssh_target,
};
use crate::models::{CleanAuditResponse, FleetStatusResponse, HistoryJob};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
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
        let mut flat: Vec<HistoryJob> = Vec::new();
        for host in &self.response.hosts {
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
        cmd.kill_on_drop(true);
        let mut child = cmd.spawn().context("Failed to start `fleet logs -f`")?;
        let mut stdout = child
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
        let _ = child.wait().await;
        Ok(())
    }

    pub async fn fetch_logs(&self, host: &str, job_id: &str, lines: usize) -> Result<String> {
        let out = self
            .fleet_cmd()
            .args(["logs", host, job_id, "-n", &lines.to_string()])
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
        let out = self
            .fleet_cmd()
            .args(CLEAN_AUDIT_ARGS)
            .output()
            .await
            .context("Failed to execute `fleet clean --json`")?;

        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            bail!("fleet clean failed: {}", err.trim());
        }
        let parsed: CleanAuditResponse =
            serde_json::from_slice(&out.stdout).context("Invalid JSON from `fleet clean`")?;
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
        if target == "demo-offline" { bail!("Simulated unreachable worker"); }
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
        let preview = request("~/work/app", Some("/path/to/my-repo")).cli_preview();
        assert!(preview.starts_with("fleet-next pick --json --fast-single"));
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
