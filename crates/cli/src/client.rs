//! Transport and session settings are resolved once by the selected CLI profile.
use crate::{audit, demo, jobs, launch, transfer};
use anyhow::{Context, Result, ensure};
use clap::ArgMatches;
use fleet_core::{
    HostConfig,
    hosts_config::validate_ssh_target,
    monitor::{Machine, Monitor},
};
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;
use tokio::{io::AsyncWriteExt, process::Command, time::timeout};

pub type Writer<'a> = &'a mut dyn Write;
pub fn value<'a>(a: &'a ArgMatches, k: &str) -> &'a str {
    a.get_one::<String>(k)
        .map(String::as_str)
        .unwrap_or_default()
}
pub fn number(a: &ArgMatches, k: &str, default: u64) -> u64 {
    a.get_one::<u64>(k).copied().unwrap_or(default)
}
pub use crate::stage::{nonce, quote};
pub use fleet_core::monitor::daemon::protocol::validate_id;
pub fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_owned()
}
pub fn checked(output: Output) -> Result<String> {
    ensure!(
        output.status.success(),
        "{} ({})",
        text(&output.stderr),
        output.status
    );
    Ok(text(&output.stdout))
}

pub struct Client<'a> {
    pub mode: crate::Mode,
    pub monitor: &'a Monitor,
    pub a: &'a ArgMatches,
    pub json: bool,
    pub stage: &'static str,
    pub code: u8,
    pub extra: Value,
}
impl Client<'_> {
    /// Single launches and distributed target rows share the same recovery hints.
    pub fn failure(&mut self, err: &anyhow::Error) -> Value {
        let mut payload = self.extra.take();
        payload["ok"] = false.into();
        payload["error"] = format!("{err:#}").into();
        payload["stage"] = self.stage.into();
        if self.code == 75 {
            payload["status"] = "busy".into();
        }
        if payload["unconfirmed"] == true {
            jobs::diagnose(&mut payload, fleet_core::cli::JobIssue::LaunchUnconfirmed);
        } else if self.stage == "wait" {
            let issue = if err.is::<crate::watch::ConnectionLost>() {
                fleet_core::cli::JobIssue::ConnectionLost
            } else {
                fleet_core::cli::JobIssue::ResultUnknown
            };
            jobs::diagnose(&mut payload, issue);
        }
        payload
    }

    pub fn path(&self, key: &str) -> Option<&Path> {
        self.a.get_one::<PathBuf>(key).map(PathBuf::as_path)
    }
    pub fn endpoint(&self) -> Option<fleet_core::monitor::daemon::Endpoint> {
        if self.monitor.is_demo() {
            return None;
        }
        Some(fleet_core::monitor::daemon::Endpoint::new(
            self.path("state-dir")?,
            self.monitor.path(),
            self.path("ssh")?,
        ))
    }
    pub fn rsync(&self) -> &Path {
        self.path("rsync-bin").unwrap_or(Path::new("rsync"))
    }
    pub fn session(&self) -> &str {
        value(self.a, "session")
    }
    pub fn caller(&self) -> &str {
        if self.monitor.is_demo() {
            "fleet-next"
        } else {
            self.a
                .try_get_one::<String>("caller")
                .ok()
                .flatten()
                .map(String::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("user")
        }
    }
    pub fn hosts(&self, names: &[String]) -> Result<Vec<HostConfig>> {
        let catalog = self.monitor.hosts()?;
        for name in names {
            Machine::resolve(&catalog, name)?;
        }
        Ok(catalog
            .into_iter()
            .filter(|h| names.is_empty() || names.iter().any(|n| h.matches(n)))
            .map(|h| h.config)
            .collect())
    }
    pub fn host(&self, name: &str) -> Result<HostConfig> {
        self.hosts(&[name.into()])?.pop().context("Missing worker")
    }

    /// Launches reuse the canonical name for probes, retries and job lookup.
    /// A unique alias alone is insufficient if that name resolves ambiguously.
    pub fn launch_host(&self, name: &str) -> Result<HostConfig> {
        let catalog = self.monitor.hosts()?;
        let host = Machine::resolve(&catalog, name)?;
        if host.name != name {
            ensure!(
                Machine::resolve(&catalog, &host.name)? == host,
                "Ambiguous host: {}",
                host.name
            );
        }
        Ok(host.clone())
    }
    pub fn ssh(&self, h: &HostConfig, script: &str) -> Result<Command> {
        self.ssh_with(h, script, &[])
    }

    /// A separate connection. It neither uses nor replaces the connection that other SSH
    /// processes share, and it leaves the ports from the SSH configuration alone.
    pub async fn own_ssh(&self, h: &HostConfig, script: &str) -> Result<Command> {
        let mut options = vec![
            "-oControlMaster=no",
            "-oControlPath=none",
            "-oClearAllForwardings=yes",
            // `SshFailure` needs the reason even if the configuration silences SSH.
            "-oLogLevel=ERROR",
        ];
        let jump = self.own_jump(h).await;
        options.extend(jump.as_deref());
        self.ssh_with(h, script, &options)
    }

    /// SSH passes no options on to a jump host, so the way there could lead through a shared
    /// connection again.
    async fn own_jump(&self, h: &HostConfig) -> Option<String> {
        let config = self.ssh_with(h, "", &["-G"]).ok()?;
        let config = capture(config, None, 1).await.ok()?.stdout;
        let config = String::from_utf8(config).ok()?;
        let hosts = config.lines().find_map(|l| l.strip_prefix("proxyjump "))?;
        let hosts = hosts.replace('%', "%%");
        let (before, last) = match hosts.rsplit_once(',') {
            Some((before, last)) => (format!("-J {} ", quote(before)), last),
            None => (String::new(), hosts.as_str()),
        };
        let ssh = quote(self.path("ssh")?.to_str()?);
        (last != "none").then(|| {
            format!(
                "-oProxyCommand={ssh} -oBatchMode=yes -oConnectTimeout=5 -oControlMaster=no -oControlPath=none {before}-W '[%h]:%p' {}",
                quote(&format!("ssh://{last}"))
            )
        })
    }

    pub fn ssh_with(&self, h: &HostConfig, script: &str, options: &[&str]) -> Result<Command> {
        validate_ssh_target(&h.ssh)?;
        let mut cmd = Command::new(
            self.path("ssh")
                .context("No remote transport in simulation")?,
        );
        cmd.kill_on_drop(true)
            .stdin(Stdio::null())
            .args([
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=5",
                "-o",
                "ServerAliveInterval=15",
            ])
            .args(options)
            .arg(&h.ssh)
            .arg(format!("sh -c {}", quote(script)));
        Ok(cmd)
    }
    pub async fn remote(&self, h: &HostConfig, script: &str, secs: u64) -> Result<Output> {
        capture(self.ssh(h, script)?, None, secs).await
    }
    pub fn emit(&self, out: Writer<'_>, data: &Value, human: impl std::fmt::Display) -> Result<()> {
        if self.json {
            writeln!(out, "{data}")?
        } else {
            writeln!(out, "{human}")?
        }
        Ok(())
    }
}

pub async fn capture(mut cmd: Command, input: Option<&[u8]>, secs: u64) -> Result<Output> {
    cmd.kill_on_drop(true)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    let mut child = cmd.spawn()?;
    let stdin = child.stdin.take();
    let write = async {
        if let (Some(mut pipe), Some(bytes)) = (stdin, input) {
            pipe.write_all(bytes).await?;
        }
        Ok::<(), std::io::Error>(())
    };
    let (result, sent) = timeout(Duration::from_secs(secs), async {
        tokio::join!(child.wait_with_output(), write)
    })
    .await
    .context("Command timed out")?;
    let result = result?;
    if result.status.success() {
        sent?;
    }
    Ok(result)
}

pub async fn dispatch(
    name: &str,
    a: &ArgMatches,
    monitor: &Monitor,
    mode: crate::Mode,
    out: Writer<'_>,
) -> Result<u8> {
    let mut c = Client {
        mode,
        monitor,
        a,
        json: a.get_flag("json"),
        stage: "validate",
        code: 1,
        extra: json!({}),
    };
    // Prediction shares the run parser. Only a named launch can accept a recommendation.
    if matches!(name, "run" | "predict")
        && a.get_flag("forecast-choice")
        && (name != "run" || matches!(value(a, "host"), "" | "auto"))
    {
        return crate::error(out, c.json, "--forecast-choice requires run --host NAME", 2);
    }
    let changes = match name {
        "run" | "sync" => !a.get_flag("dry-run"),
        "kill" | "container" | "exec" => true,
        "gc" => a.get_flag("apply"),
        "toolchain" => value(a, "action") == "apply",
        _ => false,
    };
    if changes && mode == crate::Mode::Preview && !monitor.is_demo() && !a.get_flag("allow-write") {
        return crate::error(
            out,
            c.json,
            "Remote changes require --allow-write with --config and --ssh",
            2,
        );
    }
    let result = match name {
        "mcp" => crate::mcp::run(&c, out).await,
        "agent" => crate::agent::dispatch(&c, out).await,
        "update" => crate::update::run(&c, out).await,
        "diagnose" => crate::diagnostics::show(&c, out).await,
        "stats" => crate::statistics::show(&c, out).await,
        "add" => crate::hosts::add(&c, out).await,
        "policy" => crate::policy::show(&c, out),
        "storage" => crate::storage::run(&c, out).await,
        "autostart" => crate::autostart::run(&c, out),
        "skill" => crate::skill::run(&c, out),
        "toolchain" => crate::toolchain::run(&mut c, out).await,
        "forward" => crate::forward::run(&mut c, out).await,
        "test" => launch::distributed::run(&mut c, out).await,
        "predict" => launch::predict::run(&mut c, out).await,
        "jobs" => jobs::list(&c, out).await,
        "queue" => crate::queue::dispatch(&c, out),
        "wait" | "logs" | "kill" | "pull" => jobs::action(&mut c, name, out).await,
        "run" if monitor.is_demo() => demo::start(&c, out).await,
        "sync" if monitor.is_demo() => {
            if a.contains_id("group") {
                let target = value(a, "target");
                transfer::sync_host(&c, target.split_once(':').map_or(target, |(host, _)| host))?;
            }
            writeln!(out, "{}", json!({"ok":true,"simulated":true}))?;
            Ok(0)
        }
        "run" | "exec" => launch::run(&mut c, name, out).await,
        "sync" => transfer::sync(&mut c, out).await,
        "doctor" | "clean" | "gc" | "container" => audit::run(&c, name, out).await,
        _ => unreachable!(),
    };
    match result {
        Err(err) if !crate::broken_pipe(&err) => {
            let payload = c.failure(&err);
            if c.json {
                writeln!(out, "{payload}")?
            } else {
                eprintln!("fleet: {err:#}");
                jobs::explain(&payload);
            }
            Ok(c.code)
        }
        r => r,
    }
}
