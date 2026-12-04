use crate::models::{CleanAuditResponse, FleetStatusResponse, HistoryJob, JobsResponse};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Instant;
use tokio::process::Command;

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
    /// Human-readable CLI preview shown inside the Run Task Sheet.
    pub fn cli_preview(&self) -> String {
        let mut parts = Vec::new();
        let mut preview_cwd = self.cwd.trim().to_string();
        if let Some(dir) = &self.sync_local_dir {
            let trimmed = dir.trim();
            if !trimmed.is_empty() {
                let target = if preview_cwd.is_empty() {
                    if let Some(name) = std::path::Path::new(trimmed)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .filter(|s| !s.is_empty())
                    {
                        preview_cwd = format!("~/fleet-work/{name}");
                    }
                    self.host.clone()
                } else {
                    format!("{}:{}", self.host, preview_cwd)
                };
                parts.push(format!("fleet sync {trimmed} {target} &&"));
            }
        }
        parts.push("fleet run".to_string());
        parts.push(format!("--host {}", self.host));
        if self.host == "auto" && self.fast_single {
            parts.push("--fast-single".to_string());
        }
        if self.bg {
            parts.push("--bg".to_string());
        }
        if self.exclusive {
            parts.push("--exclusive".to_string());
        }
        let lbl = if self.label.trim().is_empty() {
            "task"
        } else {
            self.label.trim()
        };
        parts.push(format!("--label {lbl}"));
        if !preview_cwd.is_empty() {
            parts.push(format!("--cwd {preview_cwd}"));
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

#[derive(Debug, Clone, Default, Deserialize)]
struct PickResponse {
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    host: String,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct SyncResponse {
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    remote: String,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct StatusSnapshot {
    pub response: FleetStatusResponse,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone)]
pub struct FleetClient {
    fleet_bin: PathBuf,
    enriched_path: String,
}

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
            format!("/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin:{existing_path}")
        };

        Self {
            fleet_bin,
            enriched_path,
        }
    }

    fn fleet_cmd(&self) -> Command {
        let mut cmd = Command::new(&self.fleet_bin);
        cmd.env("PATH", &self.enriched_path);
        cmd.env("FLEET_CALLER", "fleet-app");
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
        let mut args = vec!["status", "--json", "--timeout", "6"];
        if no_rex {
            args.push("--no-rex");
        }
        let out = self
            .fleet_cmd()
            .args(&args)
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

    pub async fn fetch_history(&self, per_host: usize) -> Result<Vec<HistoryJob>> {
        let out = self
            .fleet_cmd()
            .args(["jobs", "--history", &per_host.to_string(), "--json"])
            .output()
            .await
            .context("Failed to execute `fleet jobs --history`")?;

        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            bail!("fleet jobs failed: {}", err.trim());
        }
        let parsed: JobsResponse =
            serde_json::from_slice(&out.stdout).context("Invalid JSON from `fleet jobs`")?;

        let mut flat = Vec::new();
        for row in parsed.hosts {
            for mut job in row.history {
                if job.host.is_empty() {
                    job.host = row.host.clone();
                }
                flat.push(job);
            }
        }
        flat.sort_by_key(|a| std::cmp::Reverse(a.finished_at));
        Ok(flat)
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
            .args(["clean", "--json", "--timeout", "6"])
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

    pub async fn kill_job(&self, host: &str, job_id: &str) -> Result<String> {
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
        Ok(format!("Остановлена задача {job_id} на {host}"))
    }

    pub async fn remove_containers(&self, host_ssh: &str, names: &[String]) -> Result<String> {
        if names.is_empty() {
            return Ok("Нечего удалять".to_string());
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
        Ok(format!("Удалено контейнеров на {host_ssh}: {}", names.len()))
    }

    pub async fn run_task(&self, req: &RunTaskRequest) -> Result<RunTaskResponse> {
        let label = req.label.trim();
        let cmd_str = req.cmd.trim();
        if label.is_empty() {
            bail!("Укажи Label для задачи");
        }
        if cmd_str.is_empty() {
            bail!("Укажи команду для запуска");
        }

        let mut target_host = req.host.trim().to_string();
        let mut effective_cwd = req.cwd.trim().to_string();

        // Optional sync step first if user provided a local directory
        if let Some(local_dir) = &req.sync_local_dir {
            let local_trimmed = local_dir.trim();
            if !local_trimmed.is_empty() {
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
                        let msg = picked
                            .error
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| {
                                String::from_utf8_lossy(&pick_out.stderr).trim().to_string()
                            });
                        bail!("fleet pick failed: {msg}");
                    }
                    target_host = picked.host;
                }
                let target = if effective_cwd.is_empty() {
                    target_host.clone()
                } else {
                    format!("{target_host}:{effective_cwd}")
                };
                let sync_out = self
                    .fleet_cmd()
                    .args(["sync", local_trimmed, &target, "--json"])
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
                if effective_cwd.is_empty() && !sync_parsed.remote.is_empty() {
                    effective_cwd = sync_parsed.remote;
                }
            }
        }

        let mut args = vec![
            "run".to_string(),
            "--host".to_string(),
            target_host.clone(),
            "--label".to_string(),
            label.to_string(),
            "--caller".to_string(),
            "fleet-app".to_string(),
            "--bg".to_string(),
            "--json".to_string(),
        ];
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

        let parsed: RunTaskResponse = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| {
            RunTaskResponse {
                ok: out.status.success(),
                error: Some(
                    String::from_utf8_lossy(&out.stderr)
                        .trim()
                        .to_string(),
                ),
                ..Default::default()
            }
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

    #[test]
    fn cli_preview_infers_fleet_work_cwd_when_sync_without_cwd() {
        let req = RunTaskRequest {
            host: "auto".to_string(),
            label: "rspec".to_string(),
            cwd: String::new(),
            cmd: "bundle exec rspec".to_string(),
            bg: true,
            exclusive: false,
            fast_single: true,
            sync_local_dir: Some("/path/to/my-repo".to_string()),
        };
        let preview = req.cli_preview();
        assert!(preview.contains("fleet sync /path/to/my-repo auto &&"));
        assert!(preview.contains("--cwd ~/fleet-work/my-repo"));
    }
}
