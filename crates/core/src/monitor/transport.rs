use super::Query;
use crate::{
    HostConfig, RexBlock,
    hosts_config::{valid_rex_alias, validate_ssh_target},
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
}

impl Ssh {
    pub async fn probe(&self, host: &HostConfig, query: &Query) -> Result<String> {
        validate_ssh_target(&host.ssh)?;
        let timeout = query.timeout.as_secs().min(5);
        // Only a parsed, unsigned history count can be inserted into the read-only script.
        let script = format!(
            "HIST_N={}\nAFF_DIR='{}'\n{PROBE}",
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
            let lower = error.to_lowercase();
            if [
                "operation not permitted",
                "permission denied",
                "nodename nor servname",
                "could not resolve hostname",
            ]
            .iter()
            .any(|needle| lower.contains(needle))
                && [
                    "connect",
                    "resolve",
                    "socket",
                    "control",
                    "operation not permitted",
                ]
                .iter()
                .any(|needle| lower.contains(needle))
            {
                bail!(
                    "sandbox blocked ssh transport: retry outside sandbox / with escalation (ssh: {})",
                    error.chars().take(140).collect::<String>()
                );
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

async fn run(mut command: Command, limit: Duration) -> Result<std::process::Output> {
    command.stdin(Stdio::null()).kill_on_drop(true);
    Ok(tokio::time::timeout(limit, command.output())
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
    fn embedded_probe_matches_the_standalone_python_driver() {
        let python = include_str!("../../../../cli/reference.py");
        let body = python
            .split_once("PROBE_SCRIPT = r'''")
            .unwrap()
            .1
            .split_once("'''")
            .unwrap()
            .0;
        assert_eq!(PROBE.trim(), body.trim());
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
}
