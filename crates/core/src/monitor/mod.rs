//! Read-only fleet queries. The app and the CLI consume the same status stream.
pub mod daemon;
mod demo;
mod parse;
mod pick;
mod transport;

pub use pick::{
    PickChange, PickRejection, Requirements, selection_reason, valid_groups, valid_locks,
    worker_groups,
};

use crate::{HostConfig, HostStatus, hosts_config::read_catalog};
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::task::JoinSet;

#[derive(Clone, Debug)]
pub struct Monitor {
    catalog: PathBuf,
    remote: Option<transport::Ssh>,
}

/// A missing catalog or an empty array can be initialized with the first worker.
/// Other read failures must never trigger initial setup in the dashboard.
#[derive(Debug)]
pub struct EmptyCatalog(PathBuf);

impl std::fmt::Display for EmptyCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "No workers in {} yet. Add your first one: fleet hosts add SSH_ADDRESS",
            self.0.display()
        )
    }
}

impl std::error::Error for EmptyCatalog {}

#[derive(Debug)]
pub struct Machine {
    pub config: HostConfig,
    /// Preserve user-defined keys and omissions for hosts --json.
    pub original: Value,
}

impl Machine {
    pub fn matches(&self, alias: &str) -> bool {
        self.config.matches(alias)
    }

    /// Resolve a name or alias unambiguously within one catalog snapshot.
    pub fn resolve<'a>(catalog: &'a [Self], name: &str) -> Result<&'a HostConfig> {
        let mut matches = catalog.iter().filter(|worker| worker.matches(name));
        let worker = matches
            .next()
            .with_context(|| format!("Unknown host: {name}"))?;
        ensure!(matches.next().is_none(), "Ambiguous host: {name}");
        Ok(&worker.config)
    }

    fn initial(&self) -> HostStatus {
        let c = &self.config;
        HostStatus {
            name: c.name.clone(),
            display_name: c.display_name.clone(),
            short_name: c.short_name.clone(),
            primary: c.primary,
            overflow_priority: c.overflow_priority,
            ssh: c.ssh.clone(),
            rex: (!c.rex.is_empty()).then(|| c.rex.clone()),
            os: c.os.clone(),
            arch: c.arch.clone(),
            cpu_model: c.cpu_model.clone(),
            docker_mode: c.docker.clone(),
            capabilities: c.capabilities.clone(),
            role: c.role.clone(),
            load: vec![0.0; 3],
            cpu_pct: Some(0.0),
            max_jobs: c.max_jobs.max(1),
            admission_blocked: c.fleet_policy.blocked().map(str::to_owned),
            min_free_disk_gb: c.min_free_disk_gb,
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone)]
pub struct Query {
    pub names: Vec<String>,
    /// Local only. Check the current catalog before probing for a directory or image.
    pub project_dir: Option<PathBuf>,
    /// Optional local filter. Never send group names to a worker.
    pub groups: Vec<String>,
    pub history: usize,
    pub affinity_dir: String,
    /// Stamp names of the profile images, one set per CPU architecture.
    pub image_sets: Vec<Vec<String>>,
    /// Validated project slug, only for isolated copies with Cargo caching.
    pub cargo_project: Option<String>,
    pub include_rex: bool,
    pub skip_docker: bool,
    pub deferred: Vec<(String, String)>,
    pub timeout: Duration,
}

impl Default for Query {
    fn default() -> Self {
        Self {
            names: Vec::new(),
            project_dir: None,
            groups: Vec::new(),
            history: 0,
            affinity_dir: String::new(),
            image_sets: Vec::new(),
            cargo_project: None,
            include_rex: false,
            skip_docker: false,
            deferred: Vec::new(),
            timeout: Duration::from_secs(6),
        }
    }
}

/// Keep original job objects for CLI output. Older and newer workers can send different fields.
#[derive(Debug)]
pub struct Reading {
    pub host: HostStatus,
    /// Optional observations from the selection probe, never status fields.
    pub cargo_cache: Option<bool>,
    pub image_cache: Option<bool>,
    jobs: Vec<Value>,
    history: Vec<Value>,
}

impl Reading {
    fn new(host: HostStatus) -> Self {
        Self {
            host,
            cargo_cache: None,
            image_cache: None,
            jobs: vec![],
            history: vec![],
        }
    }

    pub fn to_json(&self) -> Value {
        let mut row = serde_json::json!(&self.host);
        row["jobs"] = Value::Array(self.jobs.clone());
        row["history"] = Value::Array(self.history.clone());
        row
    }

    pub fn raw_history(&self) -> &[Value] {
        &self.history
    }

    pub fn raw_jobs(&self) -> &[Value] {
        &self.jobs
    }
}

pub fn timestamp() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

impl Monitor {
    /// Preview clients always open their own demo catalog.
    pub fn next_demo() -> Self {
        Self::demo_at(crate::next::next_config_dir())
    }

    pub fn demo_at(dir: PathBuf) -> Self {
        Self {
            catalog: dir.join("hosts.json"),
            remote: None,
        }
    }

    /// Requires an explicit catalog. No environment variable can turn a demo into an SSH poll.
    pub fn read_only(catalog: PathBuf, ssh: PathBuf, rex: Option<PathBuf>) -> Self {
        Self {
            catalog,
            remote: Some(transport::Ssh {
                ssh,
                rex,
                daemon: None,
                reachable_hosts: Arc::new(std::sync::Mutex::new(HashSet::new())),
            }),
        }
    }

    pub fn path(&self) -> &Path {
        &self.catalog
    }

    /// Only interactive readers opt in. Scheduling, cleanup and audits always probe directly.
    pub fn with_daemon(mut self, state: &Path) -> Self {
        if let Some(remote) = &mut self.remote {
            remote.daemon = Some(daemon::Endpoint::new(state, &self.catalog, &remote.ssh));
        }
        self
    }

    pub fn daemon(&self) -> Option<&daemon::Endpoint> {
        self.remote.as_ref()?.daemon.as_ref()
    }

    pub(crate) fn direct(&self) -> Self {
        let mut monitor = self.clone();
        if let Some(remote) = &mut monitor.remote {
            remote.daemon = None;
        }
        monitor
    }
    pub fn is_demo(&self) -> bool {
        self.remote.is_none()
    }

    pub(crate) fn ssh_program(&self) -> Option<&Path> {
        self.remote
            .as_ref()
            .map(|transport| transport.ssh.as_path())
    }

    pub fn hosts(&self) -> Result<Vec<Machine>> {
        if self.is_demo() {
            crate::next::ensure_catalog(self.catalog.parent().context("Missing demo directory")?)?;
        }
        let (original, configs) = read_catalog(&self.catalog)?;
        ensure!(!configs.is_empty(), EmptyCatalog(self.catalog.clone()));
        let mut seen = HashSet::new();
        configs
            .into_iter()
            .zip(original)
            .map(|(config, mut original)| {
                ensure!(
                    !config.name.trim().is_empty(),
                    "Empty host name in {}",
                    self.catalog.display()
                );
                ensure!(
                    seen.insert(config.name.to_ascii_lowercase()),
                    "Duplicate host: {}",
                    config.name
                );
                for (key, value) in [
                    ("ssh", &config.ssh),
                    ("os", &config.os),
                    ("arch", &config.arch),
                ] {
                    if original.get(key).is_none() {
                        original[key] = Value::String(value.clone());
                    }
                }
                Ok(Machine { config, original })
            })
            .collect()
    }

    pub async fn start(&self, query: Query) -> Result<Poll> {
        self.poll(query, false, None).await
    }

    /// Fetch current jobs without a full host survey. Never use these rows to schedule work.
    pub async fn jobs(&self, query: Query) -> Result<Vec<Reading>> {
        self.poll(query, true, None).await?.ordered().await
    }

    /// Only probe the workers approved for this launch. Check the names and
    /// settings against the same catalog that supplies the SSH destinations.
    /// If one candidate changed, the others can still take the job.
    pub async fn snapshot_for_launch(
        &self,
        query: Query,
        approved: &[&HostConfig],
    ) -> Result<Vec<Reading>> {
        self.poll(query, false, Some(approved))
            .await?
            .ordered()
            .await
    }

    async fn poll(
        &self,
        query: Query,
        jobs_only: bool,
        approved: Option<&[&HostConfig]>,
    ) -> Result<Poll> {
        let monitor = self.clone();
        let (workers, source) = tokio::task::spawn_blocking(move || -> Result<_> {
            let workers = monitor.hosts()?;
            let source = match monitor.remote {
                Some(mut ssh) => {
                    ssh.daemon = ssh.daemon.map(|endpoint| endpoint.for_poll(jobs_only));
                    Source::Remote(ssh)
                }
                None => Source::Demo(demo::Simulation::load(
                    &monitor.catalog.with_file_name("simulation.json"),
                )?),
            };
            Ok((workers, Arc::new(source)))
        })
        .await??;
        let mut selected = match approved {
            Some(hosts) => select_for_launch(workers, hosts)?,
            None => select(workers, &query.names)?,
        };
        if let Some(dir) = &query.project_dir {
            selected.retain(|w| w.config.allows_project(dir));
            ensure!(!selected.is_empty(), crate::hosts_config::PROJECT_DENIED);
        }
        if !query.groups.is_empty() {
            selected
                .retain(|w| pick::group_priority(&query.groups, &w.config.capabilities).is_some());
            ensure!(
                approved.is_none() || !selected.is_empty(),
                "No workers in selected groups"
            );
        }
        let mut tasks = JoinSet::new();
        let query = Arc::new(query);
        for (index, worker) in selected.into_iter().enumerate() {
            let source = Arc::clone(&source);
            let query = Arc::clone(&query);
            tasks.spawn(async move {
                let row = probe(&worker, &source, &query, jobs_only).await;
                (index, row)
            });
        }
        Ok(Poll { tasks })
    }

    pub async fn snapshot(&self, query: Query) -> Result<Vec<Reading>> {
        self.start(query).await?.ordered().await
    }
}

fn select_for_launch(workers: Vec<Machine>, approved: &[&HostConfig]) -> Result<Vec<Machine>> {
    ensure!(!approved.is_empty(), "No approved workers");
    let mut names = Vec::new();
    let mut rejected = Vec::new();
    for &host in approved {
        let name = &host.name;
        match Machine::resolve(&workers, name) {
            Err(error) => rejected.push(error.to_string()),
            Ok(current) if current != host => {
                rejected.push(format!("{name}: Worker changed during selection"));
            }
            Ok(current) => match current.fleet_policy.blocked() {
                Some(reason) => rejected.push(format!("{name}: policy: {reason}")),
                None => names.push(name.clone()),
            },
        }
    }
    // An empty name filter would poll every worker, including denied ones.
    ensure!(!names.is_empty(), "{}", rejected.join("; "));
    select(workers, &names)
}

fn select(workers: Vec<Machine>, names: &[String]) -> Result<Vec<Machine>> {
    if names.is_empty() {
        return Ok(workers);
    }
    let mut order = Vec::new();
    for token in names {
        let Some(index) = workers.iter().position(|w| w.matches(token)) else {
            let known = workers
                .iter()
                .map(|w| w.config.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            bail!("Unknown host: {token}. Known: {known}");
        };
        if !order.contains(&index) {
            order.push(index);
        }
    }
    let mut rows = workers.into_iter().map(Some).collect::<Vec<_>>();
    Ok(order
        .into_iter()
        .filter_map(|index| rows[index].take())
        .collect())
}

enum Source {
    Demo(demo::Simulation),
    Remote(transport::Ssh),
}

async fn probe(worker: &Machine, source: &Source, query: &Query, jobs_only: bool) -> Reading {
    let mut h = worker.initial();
    // Explicit job lookups remain possible when passive monitoring is off.
    if !jobs_only && h.admission_blocked.as_deref() == Some("off") {
        h.transport = "disabled".into();
        h.error = Some("Monitoring disabled".into());
        return Reading::new(h);
    }
    if query
        .deferred
        .iter()
        .any(|(name, ssh)| *name == h.name && *ssh == h.ssh)
    {
        h.transport = "deferred".into();
        h.error = Some("Waiting to retry".into());
        return Reading::new(h);
    }
    let start = Instant::now();
    let result = match source {
        Source::Demo(simulation) => {
            h.transport = "simulation".into();
            simulation.probe(&worker.config, query.history).await
        }
        Source::Remote(ssh) => {
            let answer = match &ssh.daemon {
                Some(endpoint) if jobs_only => endpoint.jobs(worker, query.history).await,
                Some(endpoint) => endpoint.cached(worker, query).await,
                None => daemon::Answer::Unknown,
            };
            match answer {
                daemon::Answer::Fresh(mut row) => {
                    row.host.probe_ms = start.elapsed().as_millis() as u64;
                    ssh.set_reachable(&row.host.name, &row.host.ssh, row.host.reachable);
                    if query.include_rex
                        && let Some(alias) = &row.host.rex
                    {
                        row.host.rex_blocks = ssh.blocks(alias).await;
                    }
                    return row;
                }
                // The daemon has just made this attempt. Another one would only wait again.
                daemon::Answer::Unreachable { unreachable } => {
                    ssh.set_reachable(&h.name, &h.ssh, false);
                    h.transport = "daemon".into();
                    h.probe_ms = start.elapsed().as_millis() as u64;
                    h.error = Some(unreachable.error);
                    h.last_try_s = Some(unreachable.age_ms / 1000);
                    return Reading::new(h);
                }
                daemon::Answer::Unknown => {}
            }
            h.transport = "ssh".into();
            let overlap_alias =
                (query.include_rex && ssh.rex.is_some() && ssh.was_reachable(&h.name, &h.ssh))
                    .then(|| {
                        h.rex
                            .as_deref()
                            .filter(|a| crate::hosts_config::valid_rex_alias(a))
                            .map(str::to_owned)
                    })
                    .flatten();
            if let Some(alias) = overlap_alias {
                let mut probe_fut = std::pin::pin!(ssh.probe(&worker.config, query));
                let mut rex_fut = std::pin::pin!(ssh.blocks(&alias));
                let (res, early_blocks) = tokio::select! {
                    res = &mut probe_fut => {
                        h.probe_ms = start.elapsed().as_millis() as u64;
                        (res, None)
                    }
                    blocks = &mut rex_fut => {
                        let res = probe_fut.await;
                        h.probe_ms = start.elapsed().as_millis() as u64;
                        (res, Some(blocks))
                    }
                };
                let data = match res {
                    Ok(data) => data,
                    Err(e) => {
                        ssh.set_reachable(&h.name, &h.ssh, false);
                        h.error = Some(e.to_string());
                        return Reading::new(h);
                    }
                };
                let mut row = match parse::reading(h, worker, &data) {
                    Ok(row) => row,
                    Err(error) => {
                        ssh.set_reachable(&worker.config.name, &worker.config.ssh, false);
                        let mut failed = worker.initial();
                        failed.transport = "ssh".into();
                        failed.error = Some(format!("probe failed: {error}"));
                        return Reading::new(failed);
                    }
                };
                ssh.set_reachable(&row.host.name, &row.host.ssh, true);
                row.host.rex_blocks = match early_blocks {
                    Some(blocks) => blocks,
                    None => rex_fut.await,
                };
                return row;
            }
            ssh.probe(&worker.config, query).await
        }
    };
    h.probe_ms = start.elapsed().as_millis() as u64;
    let data = match result {
        Ok(data) => data,
        Err(e) => {
            if let Source::Remote(ssh) = source {
                ssh.set_reachable(&h.name, &h.ssh, false);
            }
            h.error = Some(e.to_string());
            return Reading::new(h);
        }
    };
    let mut row = match parse::reading(h, worker, &data) {
        Ok(row) => row,
        Err(error) => {
            if let Source::Remote(ssh) = source {
                ssh.set_reachable(&worker.config.name, &worker.config.ssh, false);
            }
            let mut failed = worker.initial();
            failed.transport = if matches!(source, Source::Demo(_)) {
                "simulation"
            } else {
                "ssh"
            }
            .into();
            failed.error = Some(format!("probe failed: {error}"));
            return Reading::new(failed);
        }
    };
    if let Source::Remote(ssh) = source {
        ssh.set_reachable(&row.host.name, &row.host.ssh, true);
        if query.include_rex
            && let Some(alias) = &row.host.rex
        {
            row.host.rex_blocks = ssh.blocks(alias).await;
        }
    }
    row
}

/// Dropping a poll aborts every pending worker, including its subprocess.
pub struct Poll {
    tasks: JoinSet<(usize, Reading)>,
}

impl Poll {
    pub async fn next(&mut self) -> Result<Option<(usize, Reading)>> {
        Ok(self.tasks.join_next().await.transpose()?)
    }

    pub async fn ordered(mut self) -> Result<Vec<Reading>> {
        let mut rows = Vec::with_capacity(self.tasks.len());
        while let Some(row) = self.next().await? {
            rows.push(row);
        }
        rows.sort_unstable_by_key(|(index, _)| *index);
        Ok(rows.into_iter().map(|(_, row)| row).collect())
    }
}

#[cfg(test)]
mod tests;
