//! Build a plan once. Only retry a submission after an explicit worker refusal.
pub(crate) mod distributed;
mod forecast;
mod hint;
mod join;
mod measured;
mod metrics;
pub(crate) mod predict;
mod rex;
use crate::{
    args,
    client::*,
    jobs,
    project::{self, Profile, Project, source},
    stage::{self, Stage, slug},
    transfer::{self, CopyPlan, SentCopy},
    watch,
};
use anyhow::{Context, Result, bail, ensure};
use clap::ArgMatches;
use fleet_core::{
    HostConfig,
    cli::{Forecast, MeasuredPick, PickCandidate, PickDetails, PickOutcome},
    monitor::{
        Contest, PickChange, Query, Reading, Requirements, daemon::statistics::SubmitMode,
        selection_reason,
    },
    ssh_failure::NotConnected,
};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use tokio::{
    signal::unix::{Signal, SignalKind, signal},
    time::sleep,
};

static LABEL_PREFIXES: LazyLock<[Regex; 3]> = LazyLock::new(|| {
    [
        Regex::new(r#"^(?:sh|bash|zsh)\s+-[a-z]*c\s+['"]?"#).unwrap(),
        Regex::new(r"^cd\s+[^;&|]+&&\s*").unwrap(),
        Regex::new(r"^(?:[A-Z_][A-Z0-9_]*=\S+\s+)+").unwrap(),
    ]
});
static LABEL_TOKENS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z0-9_.-]+").unwrap());

pub fn label(a: &ArgMatches, cmd: &str) -> String {
    let named = value(a, "label").trim();
    if !named.is_empty() {
        return named.into();
    }
    let mut cleaned = cmd.trim().to_owned();
    for prefix in &*LABEL_PREFIXES {
        cleaned = prefix.replace(&cleaned, "").into_owned();
    }
    let ignore = [
        "bundle", "exec", "uv", "run", "npx", "yarn", "pnpm", "npm", "python3", "python", "env",
        "bash", "sh",
    ];
    let words: Vec<_> = LABEL_TOKENS
        .find_iter(&cleaned)
        .map(|s| s.as_str())
        .collect();
    let mut picked = words
        .iter()
        .copied()
        .filter(|s| !ignore.contains(s))
        .take(2)
        .collect::<Vec<_>>();
    if picked.is_empty() {
        picked.extend(words.into_iter().take(2));
    }
    slug(&picked.join("-"), 24)
}
fn command(a: &ArgMatches) -> Result<String> {
    let parts = args::strings(a, "cmd");
    let cmd = if parts.len() == 1 {
        parts[0].clone()
    } else {
        parts
            .iter()
            .map(|s| {
                if !s.is_empty()
                    && s.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"@%_+=:,./-".contains(&c))
                {
                    s.clone()
                } else {
                    quote(s)
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    ensure!(!cmd.trim().is_empty(), "Command is required");
    Ok(cmd)
}
struct Plan {
    req: Requirements,
    copy: Option<CopyPlan>,
    command: String,
    profile: Profile,
    meta: Value,
    cwd: String,
    cache_probe: tokio::sync::OnceCell<forecast::CacheProbe>,
    custom_env: bool,
    keep: bool,
}
impl Plan {
    async fn new(c: &Client<'_>) -> Result<Self> {
        Self::build(c, true).await
    }

    async fn build(c: &Client<'_>, show_profile_hints: bool) -> Result<Self> {
        let a = c.a;
        let command = command(a)?;
        ensure!(
            !a.get_flag("bg") || !(a.contains_id("pull") || a.contains_id("tail")),
            "--pull and --tail require foreground mode"
        );
        let sync = a.contains_id("sync");
        let capture_changes = a.get_flag("capture-changes");
        if capture_changes {
            ensure!(
                sync && a.get_flag("isolated"),
                "--capture-changes requires --sync --isolated"
            );
            ensure!(
                !a.get_flag("join"),
                "--capture-changes cannot share a job with --join"
            );
        }
        ensure!(
            sync || !(a.get_flag("isolated") || a.contains_id("ref")),
            "--isolated and --ref require --sync"
        );
        let local = if sync {
            source(value(a, "sync"))?
        } else {
            std::env::current_dir()?
        };
        let mut project = Project::detect(&local).await?;
        // Directory sync already discloses the basename to the worker. Plain commands
        // outside Git should not expose an arbitrary local directory.
        if sync && project.project.is_empty() {
            project.project = local
                .file_name()
                .and_then(|v| v.to_str())
                .unwrap_or_default()
                .into();
        }
        let mut profile = if a.get_flag("no-profile") {
            Profile::default()
        } else {
            Profile::load(&local, &project, show_profile_hints)?
        };
        if !sync || a.get_flag("no-setup") {
            profile.setup.clear();
        }
        // The worker builds an image from the synced copy. Without a copy there are no inputs.
        if !sync {
            profile.images.clear();
        }
        profile.cache |= a.get_flag("cache");
        profile.timeout = number(a, "timeout", profile.timeout);
        let cpus = number(a, "cpus", profile.cpus);
        ensure!(
            a.get_one::<u64>("cpus").is_none() || (1..=project::MAX_CPUS).contains(&cpus),
            "--cpus requires an integer from 1 to {}",
            project::MAX_CPUS
        );
        let mut req = args::requirements(a).map_err(anyhow::Error::msg)?;
        req.project_dir = sync.then(|| local.clone());
        req.locks.append(&mut profile.locks);
        stage::validate_locks(&req.locks)?;
        ensure!(
            req.locks.is_empty() || !(req.exclusive || a.get_flag("force")),
            "Resource locks cannot be combined with --exclusive or --force"
        );
        req.min_ram_gb = req.min_ram_gb.max(profile.min_ram_gb);
        req.fast_single |= profile.fast_single;
        req.needs.append(&mut profile.need);
        if !profile.images.is_empty() {
            req.needs.push("docker".into());
        }
        let copy = if sync {
            let reference = value(a, "ref").to_owned();
            Some(CopyPlan {
                tracked: true,
                remote: project.remote(&local)?,
                local,
                isolated: a.get_flag("isolated") || profile.sync.isolated || !reference.is_empty(),
                git: reference.is_empty() && project.root.is_some(),
                reference,
                include_env: profile.sync.include_env,
                excludes: std::mem::take(&mut profile.sync.exclude),
                ..Default::default()
            })
        } else {
            None
        };
        let cwd = a.get_one::<String>("cwd").cloned().unwrap_or_else(|| {
            if sync {
                profile.cwd.clone()
            } else {
                String::new()
            }
        });
        let mut meta = json!({"label":label(a,&command),"project":a.get_one::<String>("project").unwrap_or(&project.project),
            "branch":a.get_one::<String>("branch").unwrap_or(&project.branch),"worktree":project.worktree,
            "caller":c.caller(),"session":c.session(),"exclusive":req.exclusive,"bg":a.get_flag("bg"),
            "cmd":command.chars().take(300).collect::<String>()});
        let inside_copy = !cwd.starts_with(['/', '~', '$']) && !cwd.split('/').any(|p| p == "..");
        // The worker saves the resolved cwd, which includes a per-launch suffix. Match
        // repeated copies without guessing names or exposing the local path in history.
        if let Some(copy) = &copy
            && copy.isolated
            && inside_copy
        {
            use sha2::{Digest, Sha256};
            let mut key = Sha256::new();
            key.update(copy.local.as_os_str().as_encoded_bytes());
            key.update([0]);
            key.update(cwd.as_bytes());
            meta["isolated_cwd_key"] = stage::hex(key.finalize()).into();
        }
        if capture_changes {
            ensure!(
                inside_copy,
                "--capture-changes requires a working directory inside the isolated copy"
            );
            meta["capture_changes"] = true.into();
        }
        if !req.locks.is_empty() {
            meta["locks"] = json!(req.locks);
        }
        if profile.timeout > 0 {
            meta["timeout_s"] = profile.timeout.into();
        }
        // Check before adding the deterministic --cpus values. At the storage limit
        // two different commands can have the same prefix.
        let custom_env = !profile.env.is_empty() || !profile.resource_env.is_empty();
        if meta["project"]
            .as_str()
            .is_some_and(|p| !p.trim().is_empty())
            && command.chars().take(300).count() < 300
            && let Some(settings) = measured::settings(&profile, copy.as_ref(), a.get_flag("keep"))
        {
            meta["comparison_settings"] = settings;
        }
        if cpus > 0 {
            meta["cpus"] = cpus.into();
            // A value from the profile's own env wins over the hint.
            for (key, value) in project::cpu_env(cpus) {
                profile.env.entry(key).or_insert(value);
            }
        }
        Ok(Self {
            req,
            copy,
            profile,
            meta,
            cwd,
            command,
            cache_probe: Default::default(),
            custom_env,
            keep: a.get_flag("keep"),
        })
    }
    fn mac_paths_on_linux(&self, a: &ArgMatches, h: &HostConfig) -> bool {
        h.os == "linux"
            && !a.get_flag("allow-mac-paths")
            && (self.command.contains("/Users/") || self.cwd.starts_with("/Users/"))
    }

    async fn check_capture(&self, c: &Client<'_>, h: &HostConfig) -> Result<()> {
        let probe = c
            .remote(
                h,
                r#""$HOME/.local/share/fleet/agent/fleet-agent" capture-changes"#,
                10,
            )
            .await?;
        ensure!(
            probe.status.success() && text(&probe.stdout) == "1",
            "--capture-changes requires a compatible fleet-agent on {}. Install or update the agent first",
            h.name
        );
        Ok(())
    }

    /// Setup and image builds run before the command and count as the setup stage.
    fn prepares(&self) -> bool {
        !self.profile.setup.is_empty() || !self.profile.images.is_empty()
    }
    fn resolve(&self, sent: &SentCopy) -> Value {
        let mut meta = self.meta.clone();
        if sent.unverified_paths {
            meta.as_object_mut().unwrap().remove("comparison_settings");
        }
        let copy = &sent.data;
        let base = copy["remote"].as_str().unwrap_or("");
        let cwd = if base.is_empty() || self.cwd.starts_with(['/', '~', '$']) {
            self.cwd.clone()
        } else if self.cwd.is_empty() {
            base.into()
        } else {
            format!("{base}/{}", self.cwd)
        };
        meta["cwd"] = cwd.into();
        if let Some(sha) = copy.get("commit") {
            meta["commit"] = sha.clone();
            meta["dirty"] = copy["dirty"].clone();
        }
        meta
    }
    fn preview(
        &self,
        c: &Client<'_>,
        h: &HostConfig,
        reason: &str,
        sent: &SentCopy,
        out: Writer<'_>,
    ) -> Result<u8> {
        let mut data = self.resolve(sent);
        let copy = &sent.data;
        let env = self
            .profile
            .env
            .keys()
            .chain(&self.profile.resource_env)
            .map(String::as_str)
            .collect::<Vec<_>>();
        let images = self
            .profile
            .images
            .iter()
            .map(|i| json!({"name":i.name,"env":i.env(),"dockerfile":i.dockerfile,"inputs":i.inputs}))
            .collect::<Vec<_>>();
        let extra = json!({"ok":true,"dry_run":true,"host":h.name,"pick_reason":reason,
            "cmd":self.command,"setup":self.profile.setup,"images":images,"env":env,"cache":self.profile.cache,"timeout_s":self.profile.timeout,"sync":copy});
        data.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        if c.json {
            for key in ["pick_details", "forecast"] {
                if let Some(value) = c.extra.get(key) {
                    data[key] = value.clone();
                }
            }
            writeln!(out, "{data}")?;
        } else {
            writeln!(out, "Dry run on {} ({reason})", h.name)?;
            if !self.req.locks.is_empty() {
                writeln!(out, "  locks: {}", self.req.locks.join(", "))?;
            }
            if self.copy.is_some() {
                transfer::show(out, copy)?;
                if data["capture_changes"] == true {
                    writeln!(out, "  capture changes: $FLEET_OUT/changes")?;
                }
            }
            for image in &self.profile.images {
                writeln!(out, "  image: {} -> ${}", image.name, image.env())?;
            }
            writeln!(
                out,
                "  cwd: {}\n  setup: {}\n  command: {}\n  env: {}",
                data["cwd"],
                self.profile.setup,
                self.command,
                env.join(", ")
            )?;
        }
        Ok(0)
    }
    fn stage(&self, meta: &Value, h: &HostConfig, copy: &Value, c: &Client<'_>) -> Result<Stage> {
        let a = c.a;
        const FAILED: &str = "{ __fleet_rc=$?; : > \"${FLEET_OUT%/out/*}/jobs/$FLEET_JOB_ID.setupfail\"; exit $__fleet_rc; }";
        let mut cmd = String::new();
        if !self.profile.images.is_empty() {
            cmd.push_str(include_str!("worker/image.sh"));
            for image in &self.profile.images {
                let words = [&image.name, &image.dockerfile]
                    .into_iter()
                    .chain(&image.inputs)
                    .map(|w| stage::quote(w))
                    .collect::<Vec<_>>()
                    .join(" ");
                let env = image.env();
                // Assign outside a subshell so that setup and the command both see the tag.
                cmd.push_str(&format!(
                    "{env}=$(__fleet_image {words}) || {FAILED}\nexport {env}\n"
                ));
            }
        }
        if !self.profile.setup.is_empty() {
            cmd.push_str(&format!("( {}\n) || {FAILED}\n", self.profile.setup));
        }
        if self.prepares() {
            cmd.push_str("(date +%s > \"${FLEET_OUT%/out/*}/jobs/$FLEET_JOB_ID.setupdone\") 2>/dev/null || :\n");
        }
        cmd.push_str(&self.command);
        let mut env = self.profile.env.clone();
        if !self.profile.resource_env.is_empty() {
            // Generate once per submission. Both setup and the command inherit the same ID.
            let id = format!("fleet_{}", nonce(12)?);
            for name in &self.profile.resource_env {
                env.insert(name.clone(), id.clone());
            }
        }
        Ok(Stage {
            meta: meta.clone(),
            command: cmd,
            capture_excludes: a
                .get_flag("capture-changes")
                .then(|| self.copy.as_ref().unwrap().excludes.clone()),
            force: a.get_flag("force"),
            // A job can start during sync. Recheck for an empty worker under
            // its admission lock without reserving it for the entire run.
            max_jobs: if a.get_flag("forecast-choice") {
                1
            } else {
                h.max_jobs
            },
            detach: !rex::requested(c, h),
            work: copy["remote"].as_str().unwrap_or_default().into(),
            remove: copy["isolated"] == true && !a.get_flag("keep"),
            cache: self.profile.cache,
            timeout: self.profile.timeout,
            env,
        })
    }
}

enum Submission {
    Reply(std::process::Output),
    Interrupted(u8),
}

/// Check the file on disk without letting the probe read the launch envelope.
/// A running monitor can outlive an upgrade or downgrade of that file.
fn exclusive_command(refusal: &str) -> String {
    format!(
        r#"agent="$HOME/.local/share/fleet/agent/fleet-agent"
if capability=$("$agent" --version stage 1 exclusive </dev/null 2>/dev/null) &&
   [ "$capability" = "{}" ]; then
    exec "$agent" stage 1 exclusive {}
else
    cat >/dev/null || exit 1
    echo "{refusal}" >&2
    exit 78
fi"#,
        stage::exclusive_capability(),
        env!("CARGO_PKG_VERSION")
    )
}

fn refused_before_launch(reply: &std::process::Output, marker: &str) -> bool {
    if reply.status.code() != Some(78) || !reply.stdout.is_empty() {
        return false;
    }
    // SSH can add warnings around the refusal. Do not trim or accept even a
    // partial match, and never retry in the presence of a staged receipt.
    let stderr = String::from_utf8_lossy(&reply.stderr);
    stderr.lines().any(|line| line == marker)
        && !stderr
            .lines()
            .any(|line| line.starts_with("__FLEET__ STAGED "))
}

async fn submit(
    c: &Client<'_>,
    h: &HostConfig,
    stage: Stage,
    has_setup: bool,
    target: Option<&distributed::Target>,
    obs: &mut metrics::Observation,
) -> Result<Submission> {
    // Select the wire format before sending anything. Never retry a submission on transport failure.
    // Older helpers can miss the starting-to-running handoff. Check the monitor
    // and require the executable itself to accept the versioned exclusive mode.
    let exclusive = stage.compact_exclusive();
    let plain = stage.capture_excludes.is_none()
        && stage.meta.get("locks").is_none()
        && stage.meta["exclusive"] == false;
    let version = (exclusive || has_setup || stage.cache || !stage.env.is_empty())
        .then_some(env!("CARGO_PKG_VERSION"));
    if (plain || exclusive)
        && let Some(endpoint) = c.endpoint()
        && endpoint.supports_stage_version(h, version).await
    {
        let envelope = serde_json::to_vec(&stage)?;
        if envelope.len() <= stage::MAX_BYTES {
            let refusal = exclusive
                .then(|| nonce(16))
                .transpose()?
                .map(|token| format!("__FLEET__ NO_EXCLUSIVE_STAGE {token}"));
            let command = refusal.as_deref().map(exclusive_command);
            if let Some(target) = target {
                target.begin_submission();
            }
            let ssh = c.ssh(
                h,
                command
                    .as_deref()
                    .unwrap_or(r#"exec "$HOME/.local/share/fleet/agent/fleet-agent" stage 1"#),
            )?;
            let reply = obs.send_request(SubmitMode::Agent, ssh, &envelope).await?;
            // Only our pre-exec branch can return this one-use refusal. Never
            // resend on a lost acknowledgment, an agent error or an SSH error.
            if !refusal.is_some_and(|marker| refused_before_launch(&reply, &marker)) {
                return Ok(Submission::Reply(reply));
            }
            if let Some(code) = target.and_then(distributed::Target::before_retry) {
                return Ok(Submission::Interrupted(code));
            }
        }
    }
    let script = stage.render()?;
    if let Some(target) = target {
        target.begin_submission();
    }
    obs.send_request(
        SubmitMode::Script,
        c.ssh(h, "exec sh -s")?,
        script.as_bytes(),
    )
    .await
    .map(Submission::Reply)
}

/// The catalog itself rules the request out, so `--wait-lock` cannot help: no worker has the
/// requested capabilities, or none has the requested name.
#[derive(Debug)]
struct Unsatisfiable(String);

impl std::fmt::Display for Unsatisfiable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Unsatisfiable {}

#[derive(Default)]
struct SelectionReport {
    details: PickDetails,
    forecast: Option<Forecast>,
    cache: Option<forecast::Observation>,
    survey: Option<Survey>,
}

/// The direct readings of one automatic selection. After a refusal, the launch takes the next
/// worker from them. The worker checks its slots and locks again before it accepts the job.
struct Survey {
    rows: Vec<Reading>,
    hosts: Vec<HostConfig>,
    start: Instant,
}

impl Survey {
    /// In 14 days of launches with a refusal, at most 5% of the workers with a free slot were
    /// full 5 s later, and 11% after 10 s. A wrong worker costs a sync, on average 4 s, and a
    /// new survey of a healthy pool costs 0.25 s. So an older survey does not pay off.
    const LIFE: Duration = Duration::from_secs(5);

    /// The readings that can still name a worker for this request, or nothing.
    fn next(mut self, req: &Requirements, candidates: &[&HostConfig]) -> Option<Self> {
        // The catalog can change between two attempts.
        self.rows.retain(|row| {
            let same = |h: &&HostConfig| h.name == row.host.name && self.hosts.contains(h);
            candidates.iter().any(same)
        });
        let usable = self.rows.iter().any(|r| req.evaluate(&r.host).is_ok());
        (usable && self.start.elapsed() < Self::LIFE).then_some(self)
    }
}

// A distributed test fixes its worker before any of the targets start syncing.
struct Assignment {
    host: HostConfig,
    cache: forecast::Observation,
}

async fn cache_query<'a>(
    plans: impl IntoIterator<Item = &'a Plan>,
) -> (forecast::CacheProbe, Query) {
    let mut plans = plans.into_iter().peekable();
    let Some(&first) = plans.peek() else {
        return Default::default();
    };
    // Targets share their inputs. Reuse local stamps while waiting, but
    // always request a fresh cache observation from each candidate.
    let probe = first
        .cache_probe
        .get_or_init(|| forecast::CacheProbe::new(first))
        .await
        .clone();
    // Targets share a profile, but only some command lengths may fit in history.
    let history =
        probe.cargo_project.is_some() && plans.any(|p| p.meta.get("comparison_settings").is_some());
    let query = Query {
        cargo_project: probe.cargo_project.clone(),
        image_sets: probe.image_sets.clone(),
        history: if history { measured::HISTORY } else { 0 },
        ..Default::default()
    };
    (probe, query)
}

async fn choose(
    c: &Client<'_>,
    req: &Requirements,
    skip: &HashSet<String>,
    plan: Option<&Plan>,
    check_pinned_busy: bool,
    queue: Option<&mut crate::queue::Contention>,
    output: &mut SelectionReport,
) -> Result<(HostConfig, String, Option<PickChange>)> {
    let report = &mut output.details;
    let target = value(c.a, "host");
    let (probe, mut cache_query) = cache_query(plan).await;
    cache_query.project_dir = req.project_dir.clone();
    cache_query.groups = req.groups.clone();
    if target != "auto" {
        let host = c.launch_host(target).map_err(|error| {
            // A catalog that cannot be read now may be readable at the next attempt.
            if c.monitor.hosts().is_ok() {
                anyhow::Error::new(Unsatisfiable(error.to_string()))
            } else {
                error
            }
        })?;
        if !req.allows_project(&host) {
            return Err(Unsatisfiable(format!(
                "{}: {}",
                host.name,
                fleet_core::hosts_config::PROJECT_DENIED
            ))
            .into());
        }
        if !req.allows_group(&host.capabilities) {
            return Err(Unsatisfiable(format!("{}: outside selected groups", host.name)).into());
        }
        let forecast_choice = plan.is_some() && c.a.get_flag("forecast-choice");
        if forecast_choice {
            let missing = req.missing_capabilities(&host.capabilities);
            if !missing.is_empty() {
                return Err(
                    Unsatisfiable(format!("{}: missing {}", host.name, missing.join(","))).into(),
                );
            }
        }
        if skip.contains(&host.name)
            && let Some(turn) = queue
        {
            turn.local_only = true;
            bail!("Another local launch has priority on {}", host.name);
        }
        // A forecast can be stale on any attempt, even without sync or after a retry.
        let pre_sync = (check_pinned_busy || forecast_choice).then_some(req);
        let row = crate::policy::check_admission(c, &host, pre_sync, queue, cache_query).await?;
        output.cache = Some(probe.selected(row.as_ref()));
        return Ok((host, "explicit".into(), None));
    }
    // Advisory only. Never let a cached GUI preview affect worker selection.
    let preview = if c.json && c.caller() == "fleet-next" {
        std::env::var("FLEET_APP_PREVIEW_WORKER").ok()
    } else {
        None
    };
    let mut excluded = None;
    let explain = plan.is_some() && c.json && c.a.get_flag("dry-run");
    let mut rejected = Vec::new();
    let catalog = c.monitor.hosts()?;
    let mut candidates = Vec::new();
    let mut static_rejected = Vec::new();
    let mut skipped = Vec::new();
    for machine in &catalog {
        if skip.contains(&machine.config.name) {
            if queue.is_some() && req.catalog_rejection(&machine.config).is_none() {
                // Earlier tickets and confirmed refusals are temporary, so keep our place.
                skipped.push(machine.config.name.clone());
            }
            continue;
        }
        let name = &machine.config.name;
        if let Some(why) = req.catalog_rejection(&machine.config) {
            static_rejected.push(format!("{name}: {why}"));
            if explain {
                rejected.push(PickCandidate::rejected(name, why.clone()));
            }
            if preview.as_ref() == Some(name) {
                excluded = Some(PickChange::Rejected(why));
            }
        } else if catalog
            .iter()
            .any(|other| other.config.name != *name && other.matches(name))
        {
            // Snapshot resolves names as aliases. Never let a skipped worker re-enter
            // selection through another worker's name, including in dry-run mode.
            static_rejected.push(format!("Ambiguous host: {name}"));
            if explain {
                rejected.push(PickCandidate {
                    host: name.clone(),
                    outcome: PickOutcome::Ambiguous,
                });
            }
        } else {
            candidates.push(&machine.config);
        }
    }
    if candidates.is_empty() {
        report.candidates = rejected;
        let reason = if static_rejected.is_empty() {
            "no available hosts".into()
        } else {
            static_rejected.join("; ")
        };
        // Skipped workers count too: a rejection there was about load, not capabilities.
        if !catalog.is_empty()
            && catalog.iter().all(|m| {
                !req.allows_project(&m.config)
                    || !req.allows_group(&m.config.capabilities)
                    || !req.missing_capabilities(&m.config.capabilities).is_empty()
            })
        {
            return Err(anyhow::Error::new(Unsatisfiable(reason)));
        }
        if let Some(turn) = queue {
            turn.local_only = !skipped.is_empty();
            turn.targets = Some(skipped);
            if turn.local_only {
                bail!("Waiting for a turn on the selected workers");
            }
        }
        return Err(anyhow::Error::msg(reason));
    }
    let asked: HashSet<_> = candidates.iter().map(|h| h.name.clone()).collect();
    // Only tracked automatic launches can ask for history. Reuse the direct
    // selection probe so the measurements and admission checks have one source.
    let prefer = plan.is_some() && c.a.get_flag("prefer-measured");
    let workload = match plan {
        Some(plan) if prefer && candidates.len() > 1 => measured::Workload::new(plan).await,
        _ => None,
    };
    let query = Query {
        affinity_dir: plan
            .and_then(|p| p.copy.as_ref())
            .filter(|p| !p.isolated)
            .map(|p| p.remote.clone())
            .unwrap_or_default(),
        history: if cache_query.history > 0
            || workload.is_some()
            || (explain && plan.is_some_and(|p| p.meta.get("comparison_settings").is_some()))
        {
            measured::HISTORY
        } else {
            0
        },
        skip_docker: true,
        ..cache_query
    };
    // An explanation, a forecast and a comparison of past runs need every reading.
    let everyone = explain || workload.is_some();
    let known = output.survey.take().filter(|_| !everyone);
    let survey = match known.and_then(|s| s.next(req, &candidates)) {
        Some(survey) => survey,
        None => {
            let start = Instant::now();
            let rows = if everyone {
                c.monitor.snapshot_for_launch(query, &candidates).await?
            } else {
                let contest = Contest {
                    requirements: req,
                    daemon: c.endpoint(),
                    shown: preview.as_deref(),
                };
                c.monitor
                    .snapshot_for_pick(query, Some(&candidates), &contest)
                    .await?
            };
            let hosts = candidates.iter().map(|&h| h.clone()).collect();
            Survey { rows, hosts, start }
        }
    };
    let rows = &survey.rows;
    // The catalog can change between filtering and the fresh snapshot.
    let candidates = rows.iter().filter(|r| !skip.contains(&r.host.name));
    let available = candidates.clone().map(|r| &r.host);
    if explain {
        // Use only the selection snapshot. A separate probe can disagree and would
        // risk contacting machines excluded by project policy.
        report
            .candidates
            .extend(available.clone().map(|h| PickCandidate::evaluate(req, h)));
        report.candidates.extend(rejected);
    }
    let standard = req.pick(available.clone()).map_err(|why| {
        if let Some(turn) = queue {
            turn.observe(req, skipped, available);
        }
        if let Some(hint) = crate::hosts::example_hint(c.monitor, rows) {
            anyhow::Error::msg(hint)
        } else if static_rejected.is_empty() || why.contains("local sandbox blocks ssh") {
            anyhow::Error::msg(why)
        } else {
            let mut combined = static_rejected;
            combined.push(why);
            anyhow::Error::msg(combined.join("; "))
        }
    })?;
    let (h, detail) = if let Some((worker, selected_s, standard_s)) =
        workload.and_then(|work| work.prefer(req, standard, candidates))
    {
        report.measured = Some(MeasuredPick::Faster {
            standard_host: standard.name.clone(),
            standard_s,
            selected_s,
        });
        (
            worker,
            format!(
                ", measured=median {selected_s}s vs {standard_s}s (3 runs each, excludes wait and sync)"
            ),
        )
    } else if prefer {
        report.measured = Some(MeasuredPick::Standard);
        (
            standard,
            ", measured=standard pick (no clear advantage from comparable runs)".into(),
        )
    } else {
        (standard, String::new())
    };
    if !explain {
        output.cache = Some(probe.selected(rows.iter().find(|r| r.host.name == h.name)));
    }
    if explain && let Some(plan) = plan {
        output.forecast = forecast::compare(c, plan, req, h, rows, &probe).await;
    }
    let host = catalog
        .into_iter()
        .find(|m| m.config.name == h.name)
        .map(|m| m.config)
        .context("Missing worker")?;
    let change = preview.filter(|name| name != &h.name).map(|name| {
        if skip.contains(&name) {
            PickChange::RefusedAtLaunch
        } else {
            let row = rows.iter().map(|r| &r.host).find(|row| row.name == name);
            match excluded {
                Some(why) => why,
                None if row.is_none() && asked.contains(&name) => PickChange::NoAnswer,
                None => req.explain_change(h, row),
            }
        }
    });
    let reason = selection_reason(h) + &detail;
    output.survey = Some(survey);
    Ok((host, reason, change))
}

async fn exec(c: &Client<'_>) -> Result<u8> {
    ensure!(
        !c.monitor.is_demo(),
        "Untracked commands are disabled in simulation"
    );
    if c.a.get_flag("exclusive") {
        eprintln!(
            "fleet: `exec` does not reserve the worker, other jobs can start on it. Use `fleet run --exclusive`"
        );
    }
    let (h, _, _) = choose(
        c,
        &args::requirements(c.a).map_err(anyhow::Error::msg)?,
        &HashSet::new(),
        None,
        false,
        None,
        &mut SelectionReport::default(),
    )
    .await?;
    let script = format!(
        "X_CWD={}\nX_CMD={}\nX_TIMEOUT={}\n{}",
        quote(value(c.a, "cwd")),
        quote(&command(c.a)?),
        number(c.a, "timeout", 60),
        stage::supervise() + include_str!("worker/exec.sh")
    );
    let mut ssh = c.ssh(&h, &script)?;
    if c.a.get_flag("stdin") {
        ssh.stdin(Stdio::inherit());
    }
    Ok(ssh.status().await?.code().unwrap_or(1) as u8)
}

pub async fn run(c: &mut Client<'_>, name: &str, out: Writer<'_>) -> Result<u8> {
    if name == "exec" {
        return exec(c).await;
    }
    if !c.a.get_flag("join") || c.a.get_flag("bg") {
        return tracked(c, out, None, None).await;
    }
    // A joined run can go back to selection when its owner stops the job.
    // Keep listening across that transition, including the next sync.
    let mut signals = Signals::new()?;
    let (cancel, stop) = tokio::sync::watch::channel(0);
    let control = distributed::Target::new(stop);
    let code = {
        let launch = tracked(c, out, None, Some(&control));
        tokio::pin!(launch);
        tokio::select! {
            biased;
            code = signals.recv() => {
                if control.submitted() {
                    // Only follow() can stop a job that this client submitted.
                    let _ = cancel.send(code);
                    return launch.await;
                }
                code
            },
            result = &mut launch => return result,
        }
    };
    if let (Some(id), Some(host)) = (c.extra["job_id"].as_str(), c.extra["host"].as_str()) {
        eprintln!("fleet: detached {id} on {host}");
    }
    Ok(code)
}

async fn tracked(
    c: &mut Client<'_>,
    out: Writer<'_>,
    assigned: Option<(Plan, &Assignment)>,
    target: Option<&distributed::Target>,
) -> Result<u8> {
    let mut observation = metrics::Observation::default();
    let result = run_tracked(c, out, &mut observation, assigned, target).await;
    if let Err(error) = &result {
        observation.failed(c, error);
    }
    result
}

async fn run_tracked(
    c: &mut Client<'_>,
    out: Writer<'_>,
    obs: &mut metrics::Observation,
    assigned: Option<(Plan, &Assignment)>,
    target: Option<&distributed::Target>,
) -> Result<u8> {
    let a = c.a;
    let (plan, worker) = match assigned {
        Some((plan, worker)) => (plan, Some(worker)),
        None => (Plan::new(c).await?, None),
    };
    // A test target cannot fall back to another target's worker on refusal.
    let auto = worker.is_none() && value(a, "host") == "auto";
    use fleet_core::monitor::daemon::statistics::Choice;
    obs.timing.choice = Some(if auto || worker.is_some() {
        Choice::Auto
    } else {
        Choice::Named
    });
    let mut shared = join::prepare(c, &plan).await?;
    while let Some(key) = shared.as_ref().map(|s| s.key.clone())
        && let Some((h, id, home)) = join::running(c, &key, &plan.req).await
    {
        // The next identical launch finds the same job in the index.
        if let Some(shared) = &mut shared {
            shared.release();
        }
        match attach(c, &plan, &h, &id, &home, &key, out).await {
            Err(e) if e.is::<join::Stopped>() => {
                eprintln!("fleet: joined job {id} was stopped. Starting a new one");
                c.extra = json!({});
                // Another joiner may already be replacing the stopped job.
                shared = join::prepare(c, &plan).await?;
            }
            done => {
                // The launch was valid. A later error belongs to the job of another launch.
                obs.accepted = true;
                return done;
            }
        }
    }
    let queued = worker.is_none() && a.get_flag("queue") && !a.get_flag("dry-run");
    let limit = Duration::from_secs(number(a, "wait-lock", if queued { 600 } else { 0 }));
    let mut ticket = if queued {
        c.stage = "queue";
        let project = plan.meta["project"].as_str().unwrap_or_default();
        Some(crate::queue::Ticket::enter(c, &plan.req, project, limit)?)
    } else {
        None
    };
    let waited = Instant::now();
    let mut waiter = metrics::Waiter::default();
    let mut skip = HashSet::new();
    let mut refusals = Vec::new();
    let mut copies = HashMap::new();
    let mut survey = None;
    let check_pinned_busy =
        !auto && plan.copy.is_some() && !a.get_flag("dry-run") && !a.get_flag("force");
    loop {
        c.stage = "select";
        let start = Instant::now();
        let mut turn = crate::queue::Contention::default();
        let mut report = SelectionReport {
            survey: survey.take(),
            ..Default::default()
        };
        let choice = if let Some(assignment) = worker {
            let worker = &assignment.host;
            ensure!(
                &c.host(&worker.name)? == worker,
                "Worker settings changed since test selection"
            );
            Ok((worker.clone(), "distinct test worker".into(), None))
        } else if let Some(ticket) = &ticket {
            let blocked = ticket.blocked(c)?;
            let excluded = skip.union(&blocked).cloned().collect();
            // The fresh catalog read belongs to choose(). A transient read failure
            // delays this turn without authorizing a launch from stale settings.
            tokio::select! {
                result = choose(c, &plan.req, &excluded, Some(&plan), true, Some(&mut turn), &mut report) => result,
                () = ticket.interrupted() => continue,
            }
        } else {
            choose(
                c,
                &plan.req,
                &skip,
                Some(&plan),
                check_pinned_busy && copies.is_empty(),
                None,
                &mut report,
            )
            .await
        };
        obs.timing.select += start.elapsed();
        if !report.details.candidates.is_empty() {
            c.extra["dry_run"] = true.into();
            c.extra["pick_details"] = json!(report.details);
            if let Some(forecast) = report.forecast {
                c.extra["forecast"] = json!(forecast);
            }
        }
        if let Err(error) = &choice {
            if skip.is_empty() {
                obs.blocked(&error.to_string());
            }
            if !auto {
                obs.host = c.launch_host(value(a, "host")).ok();
            }
        }
        let (h, reason, change) = match choice {
            Ok(result) => result,
            Err(e) if e.is::<Unsatisfiable>() => {
                if let Some(ticket) = &ticket {
                    ticket.withdraw(c)?;
                }
                if auto && !limit.is_zero() {
                    eprintln!(
                        "fleet: not waiting: no worker in the catalog meets the requirements"
                    );
                }
                return Err(e);
            }
            Err(error) if queued || waited.elapsed() < limit => {
                let local_only = turn.local_only && skip.is_empty();
                skip.clear();
                // Selection leaves out the workers that refused this round at launch.
                if !turn.local_only || refusals.is_empty() {
                    refusals.push(error.to_string());
                }
                let why = std::mem::take(&mut refusals).join("; ");
                if let Some(ticket) = &mut ticket {
                    ticket.refused(c, why.clone(), Some(turn))?;
                    obs.pause_queued(&mut waiter, c, ticket, &why, local_only)
                        .await;
                    continue;
                }
                let remaining = limit.saturating_sub(waited.elapsed());
                let pinned = (!auto)
                    .then(|| obs.host.as_ref().map(|h| h.name.clone()))
                    .flatten();
                obs.pause_with(
                    &mut waiter,
                    c,
                    &plan.req,
                    remaining,
                    pinned.as_deref(),
                    &why,
                )
                .await;
                continue;
            }
            Err(e) => {
                // One busy worker is enough: it can become free, so the caller may retry.
                if !skip.is_empty() || obs.admission_busy() {
                    c.code = 75;
                }
                if !auto {
                    obs.suggest(c, &plan.req).await;
                }
                return Err(e);
            }
        };
        if let Some(ticket) = &mut ticket
            && !ticket.claim(c, &h.name)?
        {
            // A higher-priority caller arrived during the snapshot. Select again.
            continue;
        }
        obs.host = Some(h.clone());
        if plan.mac_paths_on_linux(a, &h) {
            c.code = 2;
            c.stage = "validate";
            bail!("macOS path on Linux. Use --allow-mac-paths to override")
        }
        c.stage = "sync";
        let mut synced_at = None;
        let key = h.ssh.clone();
        if let Some(copy) = &plan.copy
            && !copies.contains_key(&key)
        {
            let start = Instant::now();
            if a.get_flag("capture-changes") {
                // Refuse an unsupported helper before copying the project, even in a dry run.
                plan.check_capture(c, &h).await?;
            }
            let sent = copy.send(c, &h).await;
            let end = Instant::now();
            *obs.timing.sync.get_or_insert(Duration::ZERO) += end.duration_since(start);
            synced_at = Some(end);
            copies.insert(key.clone(), sent?);
        }
        let no_copy = SentCopy::default();
        let sent = copies.get(&key).unwrap_or(&no_copy);
        let copy = &sent.data;
        if a.get_flag("dry-run") {
            return plan.preview(c, &h, &reason, sent, out);
        }
        c.stage = "launch";
        let current = c.host(&h.name)?;
        ensure!(
            current == h,
            "Worker settings changed during preparation. Retry selection"
        );
        if plan.copy.is_some() {
            crate::policy::check(c, &current).await?;
        }
        let mut meta = plan.resolve(sent);
        let label = meta["label"].as_str().unwrap_or("job");
        let id = format!(
            "{}-{}-{}",
            chrono::Local::now().format("%H%M%S"),
            slug(label, 28),
            nonce(4)?
        );
        meta["id"] = json!(id);
        if let Some(shared) = &shared {
            meta["join"] = json!(shared.key);
        }
        // Freeze a local estimate before submission. Never re-probe a worker or
        // read Git again: resolve() describes the files actually sent. Discard
        // the estimate on refusal, cancellation or missing acknowledgement.
        let prediction = if !sent.unverified_paths
            && let Some(observed) = report.cache.as_ref().or_else(|| worker.map(|w| &w.cache))
            && let Some(workload) = forecast::launched_key(&plan, &meta)
            && let Some(ep) = c.endpoint()
        {
            // A missing database on the first launch must not prevent learning.
            // A retry can carry costs from a different host. Keep its identity
            // so a failed run interrupts the streak, but don't score its timing.
            let cache = observed.cache_for(&meta);
            let estimate = if cache.known()
                && obs.timing.pressure.is_none()
                && observed.allows_estimate(&plan, &meta, &h.name)
            {
                ep.forecast_with_cache(
                    &h,
                    &workload,
                    &[],
                    plan.copy.is_some(),
                    cache,
                    Duration::from_millis(15),
                )
                .ok()
                .flatten()
            } else {
                None
            };
            Some((workload, estimate, cache))
        } else {
            None
        };
        // The script may include profile values. Never expose them in local process arguments.
        let started = Instant::now();
        if let Some(end) = synced_at {
            *obs.timing
                .submission
                .after_sync
                .get_or_insert(Duration::ZERO) += started.duration_since(end);
        }
        let submission = submit(
            c,
            &h,
            plan.stage(&meta, &h, copy, c)?,
            plan.prepares(),
            target,
            obs,
        )
        .await;
        *obs.timing.submit.get_or_insert(Duration::ZERO) += started.elapsed();
        // The pair lets a caller check the job with `wait`. It does not prove a start.
        let mut unconfirmed = json!({"host":h.name,"job_id":id,"unconfirmed":true});
        if let Some(queue_id) = c.extra.get("queue_id") {
            unconfirmed["queue_id"] = queue_id.clone();
        }
        let result = match submission {
            Ok(Submission::Reply(result)) => result,
            Ok(Submission::Interrupted(code)) => {
                if !a.get_flag("keep")
                    && copy["isolated"] == true
                    && let Some(remote) = copy["remote"].as_str()
                {
                    let _ = transfer::cleanup_isolated(c, &h, remote).await;
                }
                return Ok(code);
            }
            Err(e) => {
                c.extra = unconfirmed;
                return Err(e.context(format!("Uncertain launch of {id} on {}", h.name)));
            }
        };
        let stderr = text(&result.stderr);
        let home = stderr
            .lines()
            .find_map(|s| s.strip_prefix("__FLEET__ STAGED "));
        // An SSH wrapper can also exit 75 after losing the acknowledgment. Only
        // an explicit admission refusal permits retrying an exclusive launch.
        if result.status.code() == Some(75)
            && home.is_none()
            && (!plan.req.exclusive
                || stderr.lines().any(|line| {
                    line.starts_with("FLEET_BUSY:") || line.starts_with("FLEET_LOCKED:")
                }))
        {
            let interrupted = target
                .filter(|_| auto || !limit.is_zero())
                .and_then(distributed::Target::before_retry);
            obs.blocked(&stderr);
            let stderr = metrics::explain_refusal(&stderr, a.get_flag("forecast-choice"));
            let why = format!("{}: {}", h.name, metrics::refusal(&stderr));
            // Only an ordinary named launch retains its copy. A new queue turn can use
            // a different worker or follow another sync into the same shared directory.
            if !auto && !queued && interrupted.is_none() && waited.elapsed() < limit {
                let remaining = limit.saturating_sub(waited.elapsed());
                obs.pause_with(&mut waiter, c, &plan.req, remaining, Some(&h.name), &why)
                    .await;
                continue;
            }
            if !a.get_flag("keep")
                && copy["isolated"] == true
                && let Some(copy) = copies.remove(&key)
                && let Some(remote) = copy.data["remote"].as_str()
            {
                let _ = transfer::cleanup_isolated(c, &h, remote).await;
            }
            if let Some(code) = interrupted {
                return Ok(code);
            }
            if let Some(ticket) = &mut ticket {
                copies.remove(&key);
                ticket.retry()?;
                ticket.refused(c, why.clone(), None)?;
                if !auto {
                    obs.pause_queued(&mut waiter, c, ticket, &why, false).await;
                    continue;
                }
            }
            if auto {
                refusals.push(why);
                skip.insert(h.name);
                survey = report.survey;
                continue;
            }
            c.code = 75;
            obs.suggest(c, &plan.req).await;
            bail!("{stderr}")
        }
        // The helper can time out or receive a signal between publishing
        // STAGED and detaching the runner. Keep the pair for recovery.
        let interrupted =
            plan.req.exclusive && matches!(result.status.code(), Some(124 | 129 | 130 | 143));
        let Some(home) = home.filter(|_| !interrupted) else {
            // SSH reports its own failures with this code.
            if result.status.code() == Some(255)
                && let Some(failure) = NotConnected::new(&h.ssh, &stderr)
            {
                let known = unconfirmed.as_object_mut().unwrap();
                known.remove("unconfirmed");
                known.remove("job_id");
                c.extra = unconfirmed;
                return Err(anyhow::Error::new(failure)
                    .context(format!("The job did not start on {}", h.name)));
            }
            c.extra = unconfirmed;
            bail!("Launch unconfirmed for {id} on {}: {stderr}", h.name)
        };
        // A restored draft keeps the worker's admission checks but has no
        // original command to match against the one the user re-entered.
        let restored = ticket.as_ref().is_some_and(|t| t.restored);
        drop(ticket);
        if auto && a.get_flag("prefer-measured") {
            if c.json {
                c.extra["pick_reason"] = reason.into();
                c.extra["measured"] = json!(report.details.measured);
            } else if !a.get_flag("quiet") {
                eprintln!("[fleet] {} ({reason})", h.name);
            }
        }
        if let Some((key, estimate, cache)) = prediction {
            // Only attribute a recommendation when the actual workload and
            // cache state on this worker still support a local estimate.
            let has_estimate = estimate.is_some();
            obs.timing.submission.set_forecast(key, estimate);
            if let Some(bytes) = sent.transferred_bytes {
                obs.timing.submission.set_sync_bytes(bytes);
            }
            obs.timing.submission.set_forecast_cache(cache);
            if worker.is_none()
                && !a.get_flag("join")
                && !a.get_flag("prefer-measured")
                && !a.get_flag("force")
            {
                use fleet_core::monitor::daemon::statistics::PickMethod;
                if auto {
                    obs.timing.submission.set_pick_method(PickMethod::Auto);
                } else if a.get_flag("forecast-choice") && has_estimate && !restored {
                    obs.timing
                        .submission
                        .set_pick_method(PickMethod::Recommended);
                }
            }
        }
        let pending_stats = obs.started(c, &id);
        let sync_dir = plan.copy.as_ref().map(|copy| copy.local.as_path());
        if let Err(e) = jobs::record(c, &h, &meta, sync_dir) {
            eprintln!("fleet: failed to index {id} on {}: {e}", h.name);
        }
        if let Some(shared) = &mut shared {
            shared.release();
        }
        let result = if a.get_flag("bg") {
            let mut answer = background_answer(&h, &id, home, &meta);
            if plan.copy.is_some()
                && let Some(sync) = sync_summary(copy)
            {
                answer["sync"] = sync;
            }
            if let Some(change) = change {
                answer["pick_change"] = json!(change);
            }
            add_launch_details(c, &mut answer);
            if rex::requested(c, &h)
                && let Err(error) = rex::launch(c, &h, &id, &mut answer).await
            {
                // Either launcher may have started the staged job before losing its reply.
                c.extra = unconfirmed;
                return Err(error.context(format!("Launch unconfirmed for {id} on {}", h.name)));
            }
            c.emit(
                out,
                &answer,
                format!(
                    "Started {id} on {} ({}){}",
                    h.name,
                    answer["launched_via"].as_str().unwrap_or("detached"),
                    crate::render::locks(&plan.req.locks)
                ),
            )?;
            if pending_stats.is_some() {
                // Give the caller the job ID before SQLite can block again.
                out.flush()?;
            }
            Ok(0)
        } else {
            follow(
                c,
                &h,
                &id,
                copy["isolated"] == true && !a.get_flag("keep"),
                false,
                target,
                out,
            )
            .await
        };
        // The queue and join locks are released. Retry only the local transaction once.
        if let Some(at) = pending_stats
            && let Err(err) = obs.record_accepted(c, &id, at)
        {
            eprintln!("Fleet statistics: {err}");
        }
        return result;
    }
}

/// JSON callers see no line on stderr, so the answer carries the advice, also after a wait.
fn add_launch_details(c: &Client<'_>, answer: &mut Value) {
    for key in ["hint", "pick_reason", "measured"] {
        if let Some(detail) = c.extra.get(key) {
            answer[key] = detail.clone();
        }
    }
}

/// Compact sync measurements for background launches, without paths or free-form text.
fn sync_summary(copy: &Value) -> Option<Value> {
    let mut summary = serde_json::Map::new();
    if let Some(duration) = copy.get("duration_s").filter(|v| v.is_number()) {
        summary.insert("duration_s".into(), duration.clone());
    }
    for key in ["base_hit", "base_applied_in_prepare"] {
        if let Some(flag) = copy.get(key).filter(|v| v.is_boolean()) {
            summary.insert(key.into(), flag.clone());
        }
    }
    (!summary.is_empty()).then_some(Value::Object(summary))
}

/// The answer of a background launch. A joined launch reports the same fields.
fn background_answer(h: &HostConfig, id: &str, home: &str, meta: &Value) -> Value {
    let state = format!("{home}/.local/state/fleet");
    let mut answer = json!({"ok":true,"host":h.name,"job_id":id,"launched_via":"nohup",
        "rex_session":null,"rex_block":null,"log":format!("{state}/logs/{id}.log"),
        "out_dir":format!("{state}/out/{id}"),"result":format!("{state}/results/{id}.json")});
    for k in ["label", "project", "caller", "session", "cwd", "exclusive"] {
        answer[k] = meta[k].clone();
    }
    if let Some(locks) = meta.get("locks") {
        answer["locks"] = locks.clone();
    }
    answer
}

/// Use a job that an identical launch started. This launch sends no files and takes no slot.
async fn attach(
    c: &mut Client<'_>,
    plan: &Plan,
    h: &HostConfig,
    id: &str,
    home: &str,
    key: &str,
    out: Writer<'_>,
) -> Result<u8> {
    let mut meta = plan.meta.clone();
    meta["id"] = json!(id);
    meta["join"] = json!(key);
    meta["joined"] = true.into();
    if let Some(ep) = c.endpoint()
        && let Err(err) = ep.record_join(h, id)
    {
        eprintln!("Fleet statistics: {err}");
    }
    if let Err(e) = jobs::record(c, h, &meta, None) {
        eprintln!("fleet: failed to index {id} on {}: {e}", h.name);
    }
    if c.a.get_flag("bg") {
        let mut answer = background_answer(h, id, home, &meta);
        answer["launched_via"] = "joined".into();
        answer["joined"] = true.into();
        // The owner chose the working directory of the job.
        answer.as_object_mut().unwrap().remove("cwd");
        c.emit(out, &answer, format!("Joined {id} on {}", h.name))?;
        return Ok(0);
    }
    follow(c, h, id, false, true, None, out).await
}

/// A single run listens as soon as it starts following a job. A test batch
/// subscribes before planning and sends the same event to every target.
struct Signals {
    int: Signal,
    term: Signal,
    hup: Signal,
}

impl Signals {
    fn new() -> Result<Self> {
        Ok(Self {
            int: signal(SignalKind::interrupt())?,
            term: signal(SignalKind::terminate())?,
            hup: signal(SignalKind::hangup())?,
        })
    }

    async fn recv(&mut self) -> u8 {
        tokio::select! {
            _ = self.int.recv() => 130,
            _ = self.term.recv() => 143,
            _ = self.hup.recv() => 129,
        }
    }
}

async fn follow(
    c: &mut Client<'_>,
    h: &HostConfig,
    id: &str,
    removed: bool,
    joined: bool,
    target: Option<&distributed::Target>,
    out: Writer<'_>,
) -> Result<u8> {
    c.stage = "wait";
    c.extra["host"] = json!(h.name);
    c.extra["job_id"] = json!(id);
    let quiet = c.json || c.a.get_flag("quiet");
    // Install the handlers before the first line. A caller may interrupt as soon as it reads it.
    let mut signals = target.is_none().then(Signals::new).transpose()?;
    let interrupt = async {
        if let Some(signals) = &mut signals {
            signals.recv().await
        } else {
            target.unwrap().interrupted().await
        }
    };
    if joined {
        // Always say whose job this is: its result does not come from this launch.
        eprintln!("[fleet] joined {id} on {}", h.name);
    } else if !quiet {
        eprintln!("[fleet] {} {id}", h.name);
    }
    let mut result = tokio::select! {
        biased;
        code = interrupt => {
            if code == 130 && !joined {
                // Only the launch that started the job may stop it.
                jobs::stop(c, h, id).await?;
                eprintln!("fleet: killed {id} on {}", h.name);
            } else {
                eprintln!("fleet: detached {id} on {}", h.name);
            }
            return Ok(code);
        },
        result = watch::wait(c,h,id,out,true) => result?,
    };
    let rc = result["exit_code"].as_u64().context("Missing exit code")? as u8;
    if joined {
        // A command may return a signal-like code itself. Only a confirmed
        // stop of the shared job permits another submission.
        if result["stopped"] == true && rc != 0 {
            return Err(join::Stopped.into());
        }
        result["joined"] = true.into();
    }
    if let Some(dest) = c.a.get_one::<String>("pull") {
        c.stage = "pull";
        match transfer::pull(c, h, id, dest, 500, false).await {
            Ok(data) => result["pulled"] = data["dest"].clone(),
            // Keep the exit code of the stop. The files of a stopped job can be incomplete.
            Err(e) if result["stopped"] == true && rc != 0 => eprintln!("fleet: {e}"),
            Err(e) => return Err(e),
        }
    }
    add_launch_details(c, &mut result);
    if c.json {
        writeln!(out, "{result}")?;
    } else if let Some(tail) = result["tail"].as_str().filter(|s| !s.is_empty()) {
        writeln!(out, "{tail}")?;
    }
    if !quiet {
        eprintln!("[fleet] {id} exit={rc}{}", jobs::stopped(&result));
        jobs::explain(&result);
        if removed {
            eprintln!(
                "{}",
                if rc == 0 {
                    "one-off copy removed"
                } else {
                    "kept for inspection"
                }
            );
        }
    }
    Ok(rc)
}
