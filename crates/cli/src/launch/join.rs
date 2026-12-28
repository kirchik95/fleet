//! Attach to a running job that an identical launch from this computer already started.
//! Both launches must pass `--join`. The first one owns the job: only its Ctrl-C stops it.
use super::*;
use sha2::{Digest, Sha256};
use std::fs::File;

// A longer job is still found while it runs. This only bounds the index scan.
const MAX_AGE_S: i64 = 24 * 3600;
const STALE_LOCK_S: u64 = 24 * 3600;

/// Holds the key and, until the job is indexed, the lock that orders identical launches.
pub(super) struct Shared {
    pub key: String,
    lock: Option<File>,
}

impl Shared {
    /// Let the next identical launch look for the job that this one started or joined.
    pub fn release(&mut self) {
        self.lock = None;
    }
}

/// The joined job was stopped before it finished, so this launch must run its own copy.
#[derive(Debug)]
pub(super) struct Stopped;

impl std::fmt::Display for Stopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the joined job was stopped")
    }
}

impl std::error::Error for Stopped {}

fn key(plan: &Plan, a: &ArgMatches, content: &str) -> String {
    let mut needs = plan.req.needs.clone();
    needs.sort();
    needs.dedup();
    let copy = plan.copy.as_ref();
    let images = plan
        .profile
        .images
        .iter()
        .map(|i| json!([i.name, i.dockerfile, i.inputs]))
        .collect::<Vec<_>>();
    // Everything that changes what the job runs or where it may run. Labels do not.
    let mut identity = json!({
        "content": content,
        "command": plan.command,
        "cwd": plan.cwd,
        "setup": plan.profile.setup,
        "env": plan.profile.env,
        "resource_env": plan.profile.resource_env,
        "images": images,
        "cache": plan.profile.cache,
        "timeout": plan.profile.timeout,
        "needs": needs,
        "min_ram_gb": plan.req.min_ram_gb,
        "fast_single": plan.req.fast_single,
        "exclusive": plan.req.exclusive,
        "locks": plan.req.locks,
        "host": value(a, "host"),
        "force": a.get_flag("force"),
        "remote": copy.map(|p| p.remote.as_str()),
        "isolated": copy.map(|p| p.isolated),
        "excludes": copy.map(|p| p.excludes.as_slice()),
    });
    // Keep existing keys compatible for requests with no group constraint.
    if !plan.req.groups.is_empty() {
        identity["groups"] = json!(plan.req.groups);
    }
    transfer::hex(Sha256::digest(identity.to_string()))[..32].to_owned()
}

/// Compute the key and wait for any identical launch that is still starting its job.
pub(super) async fn prepare(c: &Client<'_>, plan: &Plan) -> Result<Option<Shared>> {
    if !c.a.get_flag("join") || c.a.get_flag("dry-run") {
        return Ok(None);
    }
    let content = match &plan.copy {
        None => Err("the launch has no --sync"),
        Some(copy) => copy.fingerprint().await?,
    };
    let content = match content {
        Ok(content) => content,
        Err(why) => {
            eprintln!("fleet: --join ignored: {why}");
            return Ok(None);
        }
    };
    let key = key(plan, c.a, &content);
    let dir = jobs::join_dir(c)?;
    std::fs::create_dir_all(&dir)?;
    ensure!(!dir.is_symlink(), "Refusing a linked join directory");
    // Lock files are empty. Drop the ones that no launch has touched for a day.
    for entry in std::fs::read_dir(&dir)?.flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|at| at.elapsed().ok())
            .is_some_and(|age| age.as_secs() > STALE_LOCK_S);
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    let file = File::create(dir.join(format!("{key}.lock")))?;
    // The holder releases the lock when it has indexed its job, or when it exits.
    loop {
        match file.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) => sleep(Duration::from_millis(200)).await,
            Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
        }
    }
    Ok(Some(Shared {
        key,
        lock: Some(file),
    }))
}

/// Find the indexed job with this key and confirm that its worker still runs it.
/// The record of a job outlives a restart of the worker, so only a live runner counts.
/// A runner publishes its record before it removes the marker. Read them in the other order.
pub(super) async fn running(
    c: &Client<'_>,
    key: &str,
    req: &Requirements,
) -> Option<(HostConfig, String, String)> {
    let (h, id) = jobs::joinable(c, key, MAX_AGE_S).ok()??;
    if !req.allows_project(&h) || !req.allows_group(&h.capabilities) {
        return None;
    }
    let script = format!(
        r#"J="$HOME/.local/state/fleet/jobs/{id}"
T="$(cat "$J.starting" 2>/dev/null)"
P="$(sed -n 's/.*"pid"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p' "$J.json" 2>/dev/null | head -n 1)"
if [ $(($(date +%s) - ${{T:-0}})) -lt 30 ] || {{ [ -n "$P" ] && kill -0 "$P" 2>/dev/null; }}; then
  printf 'ACTIVE %s\n' "$HOME"
fi"#
    );
    let out = c.remote(&h, &script, 6).await.ok()?;
    let home = text(&out.stdout).strip_prefix("ACTIVE ")?.to_owned();
    Some((h, id, home))
}
