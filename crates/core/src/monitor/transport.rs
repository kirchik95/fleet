use super::Query;
use crate::{
    HostConfig, RexBlock,
    hosts_config::{valid_rex_alias, validate_ssh_target},
    ssh_failure::SshFailure,
};
use anyhow::{Context, Result, bail, ensure};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

pub(super) const PROBE: &str = include_str!("probe.sh");

#[derive(Debug, Clone)]
pub(super) struct Ssh {
    pub ssh: PathBuf,
    pub rex: Option<PathBuf>,
    pub daemon: Option<super::daemon::Endpoint>,
    /// A selection can end these probes while they run.
    pub cancellable: bool,
}

/// Run a command in a process group that ends when descriptor 0 of this script closes. That
/// happens when Fleet drops the probe, and also when Fleet itself dies of any signal: Ctrl-C
/// in a terminal does not reach another process group.
const LEASH: &str = r#"exec 3<&0 </dev/null
(read -r _ <&3; kill -9 0) >/dev/null 2>&1 &
"$@" 3<&-
code=$?
exec 2>/dev/null
kill -9 $!
exit $code"#;

impl Ssh {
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
        let mut ssh = if self.cancellable {
            let mut shell = Command::new("/bin/sh");
            shell.args(["-c", LEASH, "fleet"]).arg(&self.ssh);
            shell
        } else {
            Command::new(&self.ssh)
        };
        ssh.args([
            "-o",
            "BatchMode=yes",
            "-o",
            &format!("ConnectTimeout={timeout}"),
            "-o",
            "ServerAliveInterval=15",
        ]);
        if self.cancellable {
            // Other sessions would lose a shared connection together with the probe that owns
            // it. The probe can still use a connection that is already open.
            ssh.args(["-o", "ControlMaster=no"]);
        }
        ssh.arg(&host.ssh).arg(remote);
        let limit = query.timeout + Duration::from_secs(3);
        let output = if self.cancellable {
            run_on_leash(ssh, limit).await?
        } else {
            run(ssh, limit).await?
        };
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
        match run(cmd, Duration::from_secs(6)).await {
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

/// `run` for a command that starts with the `LEASH` script.
async fn run_on_leash(mut command: Command, limit: Duration) -> Result<std::process::Output> {
    command
        .process_group(0)
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn()?;
    // `wait_with_output` would close this pipe at once.
    let _leash = child.stdin.take();
    Ok(tokio::time::timeout(limit, child.wait_with_output())
        .await
        .context("timeout")??)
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
