use super::Query;
use crate::{
    HostConfig, RexBlock,
    hosts_config::{valid_rex_alias, validate_ssh_target},
    ssh_failure::SshFailure,
};
use anyhow::{Context, Result, bail, ensure};
use std::collections::HashSet;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

pub(super) const PROBE: &str = include_str!("probe.sh");

#[derive(Debug, Clone)]
pub(super) struct Ssh {
    pub ssh: PathBuf,
    pub rex: Option<PathBuf>,
    pub daemon: Option<super::daemon::Endpoint>,
    pub reachable_hosts: Arc<Mutex<HashSet<(String, String)>>>,
}

impl Ssh {
    pub fn was_reachable(&self, name: &str, ssh: &str) -> bool {
        self.reachable_hosts
            .lock()
            .ok()
            .is_some_and(|hosts| hosts.contains(&(name.to_owned(), ssh.to_owned())))
    }

    pub fn set_reachable(&self, name: &str, ssh: &str, reachable: bool) {
        if let Ok(mut hosts) = self.reachable_hosts.lock() {
            let key = (name.to_owned(), ssh.to_owned());
            if reachable {
                hosts.insert(key);
            } else {
                hosts.remove(&key);
            }
        }
    }
    pub async fn probe(&self, host: &HostConfig, query: &Query) -> Result<String> {
        validate_ssh_target(&host.ssh)?;
        let timeout = query.timeout.as_secs().min(5);
        let skip_docker = if query.skip_docker {
            "SKIP_DOCKER=1\n"
        } else {
            ""
        };
        // Stamp names are file names made of [A-Za-z0-9._-]. Drop a set with any other name.
        let image_sets = query
            .image_sets
            .iter()
            .filter(|set| {
                !set.is_empty()
                    && set.iter().all(|name| {
                        !name.is_empty()
                            && !name.starts_with('.')
                            && name
                                .bytes()
                                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
                    })
            })
            .map(|set| set.join(" "))
            .collect::<Vec<_>>()
            .join("|");
        // The helper is sent only for this direct probe. Passive agents do
        // not need a new request type or a copy of the project identifier.
        let cargo = query
            .cargo_project
            .as_deref()
            .filter(|name| {
                (1..=80).contains(&name.len())
                    && name
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
            })
            .map(|name| {
                format!(
                    "CARGO_HINT=$(\nPROJECT='{name}'\n{}\n)\n",
                    include_str!("cargo-cache.sh")
                )
            })
            .unwrap_or_default();
        let script = format!(
            "{skip_docker}HIST_N={}\nAFF_DIR='{}'\nIMG_SETS='{image_sets}'\n{cargo}{PROBE}",
            query.history,
            query.affinity_dir.replace('\'', "'\"'\"'")
        );
        let remote = format!("sh -c '{}'", script.replace('\'', "'\"'\"'"));
        let mut ssh = Command::new(&self.ssh);
        ssh.args([
            "-o",
            "BatchMode=yes",
            "-o",
            &format!("ConnectTimeout={timeout}"),
            "-o",
            "ServerAliveInterval=15",
        ])
        .arg(&host.ssh)
        .arg(remote);
        let output = run(ssh, query.timeout + Duration::from_secs(3)).await?;
        if !output.status.success() {
            let error = String::from_utf8_lossy(&output.stderr);
            let error = error.trim();
            if let Some(cause) = local_cause(error) {
                let detail = error.chars().take(140).collect::<String>();
                bail!("{cause} (ssh: {detail})");
            }
            ensure!(
                !error.is_empty(),
                "exit {}",
                output.status.code().unwrap_or(-1)
            );
            bail!("{error}");
        }
        let text = String::from_utf8_lossy(&output.stdout);
        ensure!(text.contains("===META==="), "missing probe metadata");
        Ok(text.into_owned())
    }

    pub async fn blocks(&self, alias: &str) -> Vec<RexBlock> {
        let Some(bin) = &self.rex else { return vec![] };
        if !valid_rex_alias(alias) {
            return vec![];
        }
        let mut cmd = Command::new(bin);
        cmd.args(["-S", alias, "--timeout", "4s", "block", "list"]);
        match run_group(cmd, Duration::from_secs(6)).await {
            Ok(out) if out.status.success() => parse_blocks(&String::from_utf8_lossy(&out.stdout)),
            _ => vec![],
        }
    }
}

/// A connection can fail on this computer before SSH reaches the worker. A refused system call
/// proves a sandbox. A name that does not resolve proves nothing about the reason.
fn local_cause(error: &str) -> Option<&'static str> {
    match SshFailure::find(error)? {
        SshFailure::Sandbox => {
            Some("sandbox blocked ssh transport: retry outside sandbox / with escalation")
        }
        SshFailure::Unresolved => {
            Some("worker name did not resolve: check the network, the SSH name or the sandbox")
        }
        _ => None,
    }
}

async fn run(mut command: Command, limit: Duration) -> Result<std::process::Output> {
    command.stdin(Stdio::null()).kill_on_drop(true);
    Ok(tokio::time::timeout(limit, command.output())
        .await
        .context("timeout")??)
}

/// Ensures cancelling `rex` also terminates any child `ssh` process it spawned.
struct RexGuard(Option<tokio::process::Child>);

impl Drop for RexGuard {
    fn drop(&mut self) {
        if let Some(child) = &self.0
            && let Some(pid) = child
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

async fn run_group(mut command: Command, limit: Duration) -> Result<std::process::Output> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    let mut guard = RexGuard(Some(command.spawn()?));
    let child = guard.0.as_mut().expect("child present");
    let mut stdout = child.stdout.take().expect("stdout piped");
    let mut stderr = child.stderr.take().expect("stderr piped");
    let read = async {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let (r_out, r_err) =
            tokio::join!(stdout.read_to_end(&mut out), stderr.read_to_end(&mut err));
        r_out?;
        r_err?;
        let status = child.wait().await?;
        Ok::<_, std::io::Error>(std::process::Output {
            status,
            stdout: out,
            stderr: err,
        })
    };
    let result = tokio::time::timeout(limit, read).await.context("timeout")?;
    if result.is_ok() {
        guard.0 = None;
    }
    Ok(result?)
}

fn parse_blocks(text: &str) -> Vec<RexBlock> {
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    let Some(header) = lines.next() else {
        return vec![];
    };
    let mut cols = Vec::new();
    let mut pos = 0;
    for key in header.split_whitespace() {
        let start = pos + header[pos..].find(key).unwrap_or_default();
        cols.push((key.to_lowercase(), start));
        pos = start + key.len();
    }
    lines
        .filter_map(|line| {
            let chars = line.chars().collect::<Vec<_>>();
            let mut block = RexBlock::default();
            for (i, (key, start)) in cols.iter().enumerate() {
                let end = cols
                    .get(i + 1)
                    .map(|p| p.1)
                    .unwrap_or(chars.len())
                    .min(chars.len());
                let value = chars
                    .get(*start..end)
                    .unwrap_or_default()
                    .iter()
                    .collect::<String>();
                let field = match key.as_str() {
                    "session" => &mut block.session,
                    "window" => &mut block.window,
                    "label" => &mut block.label,
                    "id" => &mut block.id,
                    _ => continue,
                };
                *field = value.trim().to_owned();
            }
            (block.label != "shell").then_some(block)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn finishing_between_pid_check_and_output_keeps_a_complete_job() {
        let home = tempfile::tempdir().unwrap();
        let jobs = home.path().join(".local/state/fleet/jobs");
        std::fs::create_dir_all(&jobs).unwrap();
        let job = serde_json::json!({"id":"sample","pid":std::process::id()}).to_string();
        std::fs::write(jobs.join("sample.json"), &job).unwrap();
        // Simulate the wrapper releasing its slot as the probe extracts the PID.
        let hook = r#"sed() {
            command sed "$@"
            mv "$JDIR/sample.json" "$JDIR/finished"
        }"#;
        let section = PROBE
            .split_once("echo \"===JOBS===\"")
            .unwrap()
            .1
            .split_once("echo \"===HIST===\"")
            .unwrap()
            .0;
        let result = std::process::Command::new("/bin/sh")
            .args(["-c", &format!("{hook}\n{section}")])
            .env("HOME", home.path())
            .output()
            .unwrap();
        assert!(result.status.success() && jobs.join("finished").is_file());
        assert_eq!(
            String::from_utf8(result.stdout).unwrap(),
            format!("JOB={job}\nSTARTING_COUNT=0\n")
        );
    }

    #[test]
    fn rex_blocks_preserve_non_ascii_labels_and_skip_plain_shells() {
        let rows = parse_blocks(
            "SESSION  WINDOW  ID  LABEL\ns1       w1      1   shell\ns1       w2      2   Сборка приложения\n",
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].label, "Сборка приложения");
        assert_eq!(rows[0].id, "2");
    }

    #[test]
    fn skip_docker_avoids_docker_cli_and_single_ps_sums_all_rows() {
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let marker = tmp.path().join("docker-called");
        let ps_count = tmp.path().join("ps-count");
        let docker_script = format!(
            "#!/bin/sh\n: > '{}'\necho 'c|Up 1h|1h|img|id'\n",
            marker.display()
        );
        let ps_script = format!(
            "#!/bin/sh\necho x >> '{}'\ni=1\nwhile [ \"$i\" -le 40 ]; do\n  echo \"$i 2.0 0.1 00:01 worker worker-$i\"\n  i=$((i + 1))\ndone\n",
            ps_count.display()
        );
        for (name, body) in [("docker", docker_script), ("ps", ps_script)] {
            let path = bin.join(name);
            std::fs::write(&path, body).unwrap();
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path_env = format!(
            "{}:{}",
            bin.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let out = std::process::Command::new("/bin/sh")
            .args(["-c", PROBE])
            .env("HOME", tmp.path())
            .env("SKIP_DOCKER", "1")
            .env("PATH", &path_env)
            .output()
            .unwrap();
        assert!(out.status.success());
        assert!(!marker.exists(), "SKIP_DOCKER=1 must not invoke docker");
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(stdout.contains("===DOCKER===\n===PROCS===\n"));
        // 40 rows x 2.0% = 80.0% summed across all rows before head -n 35.
        assert!(
            stdout.contains("CPU_SUM=80.0\n"),
            "unexpected stdout: {stdout}"
        );
        let procs = stdout
            .split_once("===PROCS===\n")
            .unwrap()
            .1
            .lines()
            .count();
        assert_eq!(procs, 35);
        assert_eq!(
            std::fs::read_to_string(&ps_count).unwrap().lines().count(),
            1,
            "probe must invoke ps once"
        );
    }
}
