//! Use one transfer plan for previews, standalone sync and tracked commands.
mod artifacts;
use crate::exclusions::patterns;
pub(crate) use crate::stage::hex;
use crate::{
    args,
    client::*,
    project::{self, git_output},
};
use anyhow::{Context, Result, bail, ensure};
pub use artifacts::pull;
use fleet_core::{
    HostConfig, HostState,
    hosts_config::{PROJECT_DENIED, validate_ssh_target},
    monitor::Query,
};
use globset::GlobSet;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::Instant;
use tokio::process::Command;

const BASE_MIN_FILES: usize = 256;
// The worker removes these paths from the base one by one. A tree with a few hundred
// scratch files must still get a base, or every launch copies the whole project.
const BASE_MAX_SEED_DIRTY: usize = 4096;
const BASE_REFRESH_DELTA: usize = 32;
const GNU_SKIP_COMPRESS: &str =
    "gz/tgz/bz2/xz/zst/zip/png/jpg/jpeg/webp/mp4/woff2/icns/dylib/so/jar/whl/parquet/pdf";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RsyncFlavor {
    OpenRsync,
    /// Version 3 or later. macOS 14 ships 2.6.9, which rejects newer options.
    Gnu,
    Unknown,
}

fn parse_rsync_flavor(version_output: &str) -> RsyncFlavor {
    let lower = version_output.to_ascii_lowercase();
    if lower.contains("openrsync") {
        RsyncFlavor::OpenRsync
    } else if lower.contains("protocol version")
        && lower
            .split_once("version")
            .and_then(|(_, rest)| rest.trim_start().split('.').next()?.parse::<u32>().ok())
            .is_some_and(|major| major >= 3)
    {
        RsyncFlavor::Gnu
    } else {
        RsyncFlavor::Unknown
    }
}

async fn rsync_flavor(bin: &Path) -> RsyncFlavor {
    static CACHE: LazyLock<Mutex<HashMap<PathBuf, RsyncFlavor>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    if let Ok(cache) = CACHE.lock()
        && let Some(&flavor) = cache.get(bin)
    {
        return flavor;
    }
    let mut cmd = Command::new(bin);
    cmd.arg("--version");
    let flavor = match capture(cmd, None, 5).await {
        Ok(out) if out.status.success() => {
            parse_rsync_flavor(&String::from_utf8_lossy(&out.stdout))
        }
        _ => RsyncFlavor::Unknown,
    };
    if let Ok(mut cache) = CACHE.lock() {
        cache.insert(bin.to_path_buf(), flavor);
    }
    flavor
}

const DEFAULTS: &[&str] = &[
    "node_modules/",
    ".venv/",
    "__pycache__/",
    ".pytest_cache/",
    ".mypy_cache/",
    ".ruff_cache/",
    "/tmp/",
    "/log/",
    "/coverage/",
    "/target/",
    ".next/",
    "/dist/",
    "/build/",
    ".DS_Store",
];

fn destination(s: &str) -> Result<()> {
    let path = s
        .strip_prefix("~/")
        .or_else(|| s.strip_prefix('/'))
        .unwrap_or(s);
    ensure!(
        path.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"/._-".contains(&c))
            && !path.starts_with('-')
            && path.split('/').all(|p| !matches!(p, "" | "." | "..")),
        "Unsafe remote path: {s}"
    );
    let parts: Vec<_> = path.split('/').collect();
    ensure!(
        path != "fleet-work"
            && !(s.starts_with('/')
                && (parts.len() < 3 || (parts.len() == 3 && parts[2] == "fleet-work"))),
        "Refusing broad remote path: {s}"
    );
    Ok(())
}
#[derive(Clone, Copy, PartialEq)]
enum Direction {
    Push,
    Pull,
}

async fn rsync(c: &Client<'_>, h: &HostConfig, direction: Direction) -> Result<Command> {
    validate_ssh_target(&h.ssh)?;
    ensure!(!h.ssh.contains(['/', ':', '\'', '"']), "Invalid rsync host");
    let ssh = c
        .path("ssh")
        .and_then(Path::to_str)
        .context("Missing SSH executable")?;
    let ssh = if ssh.contains(' ') {
        quote(ssh)
    } else {
        ssh.into()
    };
    let bin = c.rsync();
    let flavor = rsync_flavor(bin).await;
    let mut cmd = Command::new(bin);
    match flavor {
        // Apple openrsync's single-threaded protocol-29 zlib slows down LAN transfers.
        RsyncFlavor::OpenRsync => {
            cmd.arg("-a");
        }
        RsyncFlavor::Gnu if direction == Direction::Push => {
            cmd.args(["-az", &format!("--skip-compress={GNU_SKIP_COMPRESS}")]);
        }
        // For a pull rsync repeats --skip-compress to the worker, and the rsync of macOS
        // rejects it there. The worker then uses the list that is built into its rsync.
        RsyncFlavor::Gnu | RsyncFlavor::Unknown => {
            cmd.arg("-az");
        }
    }
    cmd.args(["-e", &format!("{ssh} -o BatchMode=yes -o ConnectTimeout=5")]);
    Ok(cmd)
}
pub(super) fn nul_list(files: &[String]) -> Vec<u8> {
    let mut input = Vec::new();
    for file in files {
        input.extend(file.as_bytes());
        input.push(0);
    }
    input
}
#[derive(Default)]
pub struct CopyPlan {
    /// The commit that `reference` named at the first transfer. A retry on another
    /// worker must test the same code even if the branch has moved since.
    pub pinned: std::sync::OnceLock<String>,
    pub tracked: bool,
    pub local: PathBuf,
    pub remote: String,
    pub git: bool,
    pub reference: String,
    pub isolated: bool,
    pub include_env: bool,
    pub excludes: Vec<String>,
    pub delete: bool,
    pub no_defaults: bool,
    pub cache: bool,
}

/// Keep information used for scheduling separate from the public sync report.
#[derive(Default)]
pub(crate) struct SentCopy {
    pub data: Value,
    pub unverified_paths: bool,
}

fn excluded(path: &Path, set: &GlobSet) -> bool {
    path.ancestors().any(|p| set.is_match(p))
}

/// Shared Git copies remember which paths Fleet may prune on the next sync.
/// The byte order and newline rule must match the existing worker index (LC_ALL=C sort -u).
struct PathIndex {
    key: String,
    body: String,
}

impl PathIndex {
    fn new(local: &Path, remote: &str, paths: &[String]) -> Self {
        let key = hex(Sha256::digest(format!("{}\0{remote}", local.display())));
        let mut names: Vec<_> = paths.iter().filter(|s| !s.contains('\n')).collect();
        names.sort_unstable();
        names.dedup();
        let mut body = String::new();
        for name in names {
            body.push_str(name);
            body.push('\n');
        }
        Self {
            key: format!("next-{}", &key[..20]),
            body,
        }
    }

    fn matches(&self, remote_sha: Option<&str>) -> bool {
        remote_sha.is_some_and(|sha| sha == hex(Sha256::digest(self.body.as_bytes())))
    }
}

struct RemoteBase {
    generation: String,
    commit: String,
    omits: Vec<String>,
}

struct Prepared {
    absolute: String,
    exists: bool,
    index_sha: Option<String>,
    base: Option<RemoteBase>,
}

struct GitSnapshot {
    files: Vec<String>,
    dirty: bool,
    dirty_tracked: Vec<String>,
    untracked: Vec<String>,
    /// Git hides changes of assume-unchanged and skip-worktree files. These exist on disk.
    unwatched: Vec<String>,
    /// The hidden files that the copy lacks, such as the rest of a sparse checkout.
    skipped: Vec<String>,
    commit: String,
    prefix: String,
    base_scope: Option<PathBuf>,
}

impl GitSnapshot {
    fn unverified_paths(&self) -> bool {
        !self.unwatched.is_empty() || !self.skipped.is_empty()
    }
}

fn valid_commit(s: &str) -> bool {
    [40, 64].contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn valid_gen(s: &str) -> bool {
    s.starts_with("g-")
        && s.len() > 2
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn valid_shell_rel(s: &str) -> bool {
    !s.is_empty()
        && !s.contains(['\0', '\n', '\r', '\t'])
        && Path::new(s)
            .components()
            .all(|p| matches!(p, std::path::Component::Normal(_)))
}

fn base_key(scope: &Path, excludes: &[String]) -> String {
    let mut hasher = Sha256::new();
    // Older generations could contain files with different worktree encodings or EOLs.
    hasher.update(b"base-v4\0");
    hasher.update(scope.as_os_str().as_encoded_bytes());
    for ex in excludes {
        hasher.update(b"\0");
        hasher.update(ex.as_bytes());
    }
    format!("base-{}", &hex(hasher.finalize())[..20])
}

// A Git diff cannot distinguish worktree files that normalize to the same blob.
// Check the effective settings, including overrides in .git/info/attributes.
async fn cacheable_paths(dir: &Path, paths: &[String]) -> bool {
    const ATTRS: [&str; 6] = [
        "filter",
        "text",
        "eol",
        "crlf",
        "ident",
        "working-tree-encoding",
    ];
    let Ok(config) = git_output(
        dir,
        &["config", "--default", "false", "--get", "core.autocrlf"],
    )
    .await
    else {
        return false;
    };
    if !config.status.success() || !config.stdout.trim_ascii().eq_ignore_ascii_case(b"false") {
        return false;
    }
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(dir)
        .args(["check-attr", "--stdin", "-z"])
        .args(ATTRS);
    let Ok(out) = capture(cmd, Some(&nul_list(paths)), 60).await else {
        return false;
    };
    let Ok(raw) = std::str::from_utf8(&out.stdout) else {
        return false;
    };
    let mut fields = raw.split_terminator('\0');
    out.status.success()
        && out.stderr.is_empty()
        && raw.ends_with('\0')
        && paths.iter().all(|path| {
            ATTRS.iter().all(|&attr| {
                fields.next() == Some(path.as_str())
                    && fields.next() == Some(attr)
                    && matches!(fields.next(), Some("unspecified" | "unset"))
            })
        })
        && fields.next().is_none()
}

/// The path from the root of the repository to `dir`, such as `crates/cli/`. Empty at the root.
async fn git_prefix(dir: &Path) -> Result<String> {
    let out = git_output(dir, &["rev-parse", "--show-prefix"]).await?;
    ensure!(
        out.status.success(),
        "Cannot find the directory in its repository"
    );
    let text = std::str::from_utf8(&out.stdout)?;
    Ok(text.strip_suffix('\n').unwrap_or(text).to_owned())
}

async fn git_snapshot(dir: &Path, exclude: &GlobSet) -> Result<GitSnapshot> {
    let (raw, status, rev, prefix) = tokio::join!(
        git_output(
            dir,
            &[
                "ls-files",
                "-v",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
            ],
        ),
        git_output(
            dir,
            &[
                "status",
                "-z",
                "--porcelain",
                "--untracked-files=all",
                "--no-renames",
                "--",
                ".",
            ],
        ),
        git_output(
            dir,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--git-common-dir",
                "HEAD",
            ],
        ),
        git_prefix(dir),
    );
    let raw = raw?;
    ensure!(raw.status.success(), "--git requires a repository");
    let mut files = vec![];
    let (mut unwatched, mut skipped) = (vec![], vec![]);
    let mut complete_index = true;
    for entry in std::str::from_utf8(&raw.stdout)?
        .split('\0')
        .filter(|s| !s.is_empty())
    {
        let (tag, s) = entry.split_once(' ').context("Missing git index tag")?;
        // Git diff omits skip-worktree and assume-unchanged paths. Only ordinary
        // tracked (H) and untracked (?) entries can safely seed or reuse a base.
        complete_index &= matches!(tag, "H" | "?");
        let path = Path::new(s);
        if excluded(path, exclude) {
            continue;
        }
        ensure!(
            path.components()
                .all(|p| matches!(p, std::path::Component::Normal(_))),
            "Unsafe git path"
        );
        let meta = dir.join(path).symlink_metadata();
        let copied = meta.is_ok_and(|m| m.is_file() || m.is_symlink());
        if copied {
            files.push(s.to_owned());
        }
        if !matches!(tag, "H" | "?") {
            let list = if copied { &mut unwatched } else { &mut skipped };
            list.push(s.to_owned());
        }
    }
    let status = status?;
    ensure!(status.status.success(), "Cannot read repository status");
    let prefix = prefix?;
    let mut dirty = false;
    let mut dirty_tracked = Vec::new();
    let mut untracked = Vec::new();
    for entry in std::str::from_utf8(&status.stdout)?
        .split('\0')
        .filter(|s| !s.is_empty())
    {
        // `git status` prints paths from the root of the repository, `git ls-files` from `dir`.
        let Some(p) = entry.get(3..).and_then(|p| p.strip_prefix(&prefix)) else {
            continue;
        };
        if excluded(Path::new(p), exclude) {
            continue;
        }
        dirty = true;
        if entry.starts_with("?? ") {
            untracked.push(p.to_owned());
        } else {
            dirty_tracked.push(p.to_owned());
        }
    }
    let (common_dir, commit) = match rev {
        Ok(out) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout);
            let mut lines = text.lines();
            let common = lines.next().map(str::trim).filter(|s| !s.is_empty());
            let sha = lines.next().map(str::trim).unwrap_or_default();
            if valid_commit(sha) {
                (common.map(PathBuf::from), sha.to_owned())
            } else {
                (None, String::new())
            }
        }
        _ => (None, String::new()),
    };
    Ok(GitSnapshot {
        files,
        dirty,
        dirty_tracked,
        untracked,
        unwatched,
        skipped,
        commit,
        prefix,
        base_scope: common_dir.filter(|_| complete_index),
    })
}

fn parse_diff_delta(
    stdout: &[u8],
    base_omits: &[String],
    paths: &[String],
    dirty_tracked: &[String],
    untracked: &[String],
) -> Option<(Vec<String>, Vec<String>)> {
    let text = std::str::from_utf8(stdout).ok()?;
    let path_set: HashSet<&str> = paths.iter().map(String::as_str).collect();
    let mut transfer = BTreeSet::new();
    let mut delete = BTreeSet::new();
    let mut tokens = text.split('\0');
    while let Some(status) = tokens.next() {
        if status.is_empty() {
            break;
        }
        let path = tokens.next()?;
        if !valid_shell_rel(path) {
            return None;
        }
        if status.starts_with('D') {
            if path_set.contains(path) {
                transfer.insert(path.to_owned());
            } else {
                delete.insert(path.to_owned());
            }
        } else if status.starts_with('T') {
            delete.insert(path.to_owned());
            if path_set.contains(path) {
                transfer.insert(path.to_owned());
            }
        } else if path_set.contains(path) {
            transfer.insert(path.to_owned());
        }
    }
    for omit in base_omits {
        if path_set.contains(omit.as_str()) {
            transfer.insert(omit.clone());
        }
    }
    for p in dirty_tracked {
        if path_set.contains(p.as_str()) {
            transfer.insert(p.clone());
        } else if valid_shell_rel(p) {
            delete.insert(p.clone());
        } else {
            return None;
        }
    }
    for p in untracked {
        if path_set.contains(p.as_str()) {
            transfer.insert(p.clone());
        }
    }
    if transfer.len() * 2 > paths.len() || delete.len() * 2 > paths.len() {
        return None;
    }
    Some((transfer.into_iter().collect(), delete.into_iter().collect()))
}

async fn compute_delta(
    dir: &Path,
    base: &RemoteBase,
    paths: &[String],
    dirty_tracked: &[String],
    untracked: &[String],
) -> Option<(Vec<String>, Vec<String>)> {
    let out = git_output(
        dir,
        &["diff", "--name-status", "--no-renames", "-z", &base.commit],
    )
    .await
    .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_diff_delta(&out.stdout, &base.omits, paths, dirty_tracked, untracked)
}

async fn base_apply(
    c: &Client<'_>,
    h: &HostConfig,
    remote: &str,
    bkey: &str,
    bgen: &str,
    delete: &[String],
) -> Result<()> {
    let script = format!(
        "RDIR={}\nBKEY={}\nBGEN={}\n{}",
        quote(remote),
        quote(bkey),
        quote(bgen),
        include_str!("worker/base_apply.sh")
    );
    let mut input = String::new();
    for path in delete {
        input.push_str(path);
        input.push('\n');
    }
    checked(capture(c.ssh(h, &script)?, Some(input.as_bytes()), 120).await?)?;
    Ok(())
}

async fn base_seed(
    c: &Client<'_>,
    h: &HostConfig,
    remote: &str,
    bkey: &str,
    commit: &str,
    dirty_tracked: &[String],
    untracked: &[String],
) -> Result<()> {
    let bgen = format!("g-{}-{}", &commit[..12], nonce(2)?);
    let script = format!(
        "RDIR={}\nBKEY={}\nBGEN={}\nBCOMMIT={}\n{}",
        quote(remote),
        quote(bkey),
        quote(&bgen),
        quote(commit),
        include_str!("worker/base_seed.sh")
    );
    let mut input = String::new();
    for path in dirty_tracked {
        input.push_str("O\t");
        input.push_str(path);
        input.push('\n');
    }
    for path in untracked {
        input.push_str("S\t");
        input.push_str(path);
        input.push('\n');
    }
    checked(capture(c.ssh(h, &script)?, Some(input.as_bytes()), 120).await?)?;
    Ok(())
}

pub async fn cleanup_isolated(c: &Client<'_>, h: &HostConfig, remote: &str) -> Result<()> {
    destination(remote)?;
    let script = format!(
        "RDIR={}\n{}",
        quote(remote),
        include_str!("worker/cleanup_isolated.sh")
    );
    checked(c.remote(h, &script, 15).await?)?;
    Ok(())
}

// Above this size a file is identified by its size and modification time.
const FINGERPRINT_READ_MAX: u64 = 1024 * 1024;
const FINGERPRINT_MAX_PATHS: usize = 4096;

impl CopyPlan {
    /// Advisory only. A preview of the current revision must not pin a moving
    /// branch while the launch is still waiting for a worker.
    pub(crate) async fn comparison_commit(&self) -> Option<String> {
        if !self.reference.is_empty() {
            return match self.pinned.get() {
                Some(sha) => Some(sha.clone()),
                None => project::resolve(&self.local, &self.reference).await.ok(),
            };
        }
        if !self.git {
            return None;
        }
        let snap = git_snapshot(&self.local, &patterns(&self.exclusions()).ok()?)
            .await
            .ok()?;
        (!snap.dirty && !snap.unverified_paths() && !snap.commit.is_empty()).then_some(snap.commit)
    }

    /// Identify the files this plan would send, without sending them.
    /// `Err` holds the reason why two launches of this plan cannot be compared.
    pub async fn fingerprint(&self) -> Result<std::result::Result<String, &'static str>> {
        if self.include_env {
            return Ok(Err("the copy includes .env files"));
        }
        if !self.reference.is_empty() {
            let sha = project::resolve(&self.local, &self.reference).await?;
            // The transfer must send the commit that the key names.
            let _ = self.pinned.set(sha);
            let prefix = git_prefix(&self.local).await?;
            return Ok(Ok(format!("ref {} {prefix}", self.pinned.get().unwrap())));
        }
        if !self.git {
            return Ok(Err("the directory is not a Git working tree"));
        }
        let snap = git_snapshot(&self.local, &patterns(&self.exclusions())?).await?;
        if snap.commit.is_empty() {
            return Ok(Err("the repository has no commit"));
        }
        let mut changed: Vec<_> = snap
            .dirty_tracked
            .iter()
            .chain(&snap.untracked)
            .chain(&snap.unwatched)
            .collect();
        changed.sort_unstable();
        changed.dedup();
        if changed.len() > FINGERPRINT_MAX_PATHS {
            return Ok(Err("the working tree has too many changed files"));
        }
        use std::os::unix::fs::MetadataExt;
        let mut hash = Sha256::new();
        // Two directories of one repository can have the same name and no changes.
        hash.update(format!("git {} {}\0", snap.commit, snap.prefix));
        for path in &snap.skipped {
            hash.update(format!("{path}\0skipped\0"));
        }
        for path in changed {
            let file = self.local.join(path);
            let state = match file.symlink_metadata() {
                Err(_) => "deleted".to_owned(),
                Ok(meta) if meta.is_symlink() => {
                    format!("link {}", std::fs::read_link(&file)?.display())
                }
                // Git names a nested repository as one directory. The copy leaves it out.
                Ok(meta) if meta.is_dir() => "directory".to_owned(),
                Ok(meta) if meta.len() > FINGERPRINT_READ_MAX => {
                    format!(
                        "large {} {} {}",
                        meta.len(),
                        meta.mtime(),
                        meta.mtime_nsec()
                    )
                }
                Ok(meta) => format!(
                    "file {:o} {}",
                    meta.mode() & 0o111,
                    hex(Sha256::digest(std::fs::read(&file)?))
                ),
            };
            hash.update(format!("{path}\0{state}\0"));
        }
        Ok(Ok(hex(hash.finalize())))
    }

    fn exclusions(&self) -> Vec<String> {
        let mut list = vec![".git".into()];
        if !self.no_defaults && !self.git && self.reference.is_empty() {
            list.extend(DEFAULTS.iter().map(|s| s.to_string()));
        }
        if !self.include_env {
            list.extend([".env".into(), ".env.*".into()]);
        }
        list.extend([
            ".env[!.]*".into(),
            "*.pem".into(),
            "*.key".into(),
            "*.p12".into(),
        ]);
        list.extend(self.excludes.iter().cloned());
        list
    }

    /// Selection and Git preparation may both take time. Re-read the catalog before
    /// disclosing any project information, including a dry run or a cached delta.
    fn check_destination(&self, c: &Client<'_>, h: &HostConfig) -> Result<()> {
        let current = c.host(&h.name)?;
        ensure!(
            current.allows_project(&self.local),
            "{}: {PROJECT_DENIED}",
            h.name
        );
        ensure!(
            current == *h,
            "Worker settings changed during preparation. Retry selection"
        );
        Ok(())
    }

    async fn prepare(
        &self,
        c: &Client<'_>,
        h: &HostConfig,
        remote: &str,
        dry: bool,
        index: Option<&PathIndex>,
        bkey: Option<&str>,
    ) -> Result<Prepared> {
        destination(remote)?;
        let tracked = self.tracked;
        if (self.delete || (tracked && !dry)) && !self.isolated && !c.a.get_flag("force") {
            let rows = c
                .monitor
                .snapshot(Query {
                    names: vec![h.name.clone()],
                    ..Default::default()
                })
                .await?;
            ensure!(
                rows.iter()
                    .any(|r| r.host.reachable && r.host.state != HostState::Exclusive),
                "Refusing to change a shared copy on a locked or unreachable worker"
            );
        }
        self.check_destination(c, h)?;
        let script = format!(
            "RDIR={}\nISOLATED={}\nDRY={}\nCACHE={}\nMKEY={}\nBKEY={}\n{}",
            quote(remote),
            u8::from(self.isolated),
            u8::from(dry),
            u8::from(self.cache),
            index.map_or("", |i| i.key.as_str()),
            bkey.unwrap_or(""),
            include_str!("worker/directory.sh")
        );
        let response = checked(c.remote(h, &script, 10).await?)?;
        let field = |key: &str| response.lines().find_map(|s| s.strip_prefix(key));
        let exists = response.lines().any(|s| s == "EXISTS");
        let absolute = field("FLEET_RDIR=").context("Missing worker path")?;
        ensure!(
            absolute.starts_with('/'),
            "Expected an absolute worker directory"
        );
        let index_sha = field("FLEET_INDEX=").map(str::to_owned);
        let base_dir = field("FLEET_BASE_DIR=").filter(|s| valid_gen(s));
        let base_commit = field("FLEET_BASE_COMMIT=").filter(|s| valid_commit(s));
        let base = match (base_dir, base_commit) {
            (Some(generation), Some(commit)) => {
                let omits: Vec<String> = response
                    .lines()
                    .filter_map(|s| s.strip_prefix("FLEET_BASE_OMIT="))
                    .map(str::to_owned)
                    .collect();
                omits
                    .iter()
                    .all(|p| valid_shell_rel(p))
                    .then(|| RemoteBase {
                        generation: generation.into(),
                        commit: commit.into(),
                        omits,
                    })
            }
            _ => None,
        };
        Ok(Prepared {
            absolute: absolute.into(),
            exists,
            index_sha,
            base,
        })
    }
    async fn prune(
        &self,
        c: &Client<'_>,
        h: &HostConfig,
        remote: &str,
        index: &PathIndex,
    ) -> Result<u64> {
        let script = format!(
            "RDIR={}\nMKEY={}\n{}",
            quote(remote),
            index.key,
            include_str!("worker/prune.sh")
        );
        let response =
            checked(capture(c.ssh(h, &script)?, Some(index.body.as_bytes()), 25).await?)?;
        Ok(response.strip_prefix("PRUNED=").unwrap_or("0").parse()?)
    }

    pub(crate) async fn send(&self, c: &mut Client<'_>, h: &HostConfig) -> Result<SentCopy> {
        ensure!(
            !self.git || (self.reference.is_empty() && !self.delete),
            "Cannot combine --git with --ref or --delete"
        );
        let start = Instant::now();
        let dry = c.a.get_flag("dry-run");
        let mut remote = self.remote.trim_end_matches('/').to_owned();
        destination(&remote)?;
        if self.isolated {
            remote.push_str(&format!(
                "-{}-{}",
                chrono::Local::now().format("%H%M%S"),
                nonce(2)?
            ));
        }
        let excludes = self.exclusions();
        let mut _staging = None;
        let mut commit = String::new();
        let mut dirty = false;
        let mut unverified_paths = false;
        let mut paths = Vec::new();
        let mut dirty_tracked = Vec::new();
        let mut untracked = Vec::new();
        let mut base_scope = None;
        let (source, mode) = if !self.reference.is_empty() {
            let dir = tempfile::tempdir()?;
            let reference = self.pinned.get().unwrap_or(&self.reference);
            commit = project::archive(&self.local, reference, dir.path()).await?;
            let _ = self.pinned.set(commit.clone());
            let path = dir.path().to_path_buf();
            _staging = Some(dir);
            (path, "ref")
        } else if self.git {
            let snap = git_snapshot(&self.local, &patterns(&excludes)?).await?;
            unverified_paths = snap.unverified_paths();
            paths = snap.files;
            dirty = snap.dirty;
            dirty_tracked = snap.dirty_tracked;
            untracked = snap.untracked;
            commit = snap.commit;
            base_scope = snap.base_scope;
            (self.local.clone(), "git")
        } else {
            (self.local.clone(), "rsync")
        };
        let index = (!dry && self.git && !self.isolated)
            .then(|| PathIndex::new(&self.local, &remote, &paths));
        let bkey = if self.git
            && self.isolated
            && !dry
            && !self.include_env
            && !commit.is_empty()
            && self.local.join(".git").exists()
            && paths.len() >= BASE_MIN_FILES
            && let Some(scope) = base_scope.as_deref()
            && cacheable_paths(&self.local, &paths).await
        {
            Some(base_key(scope, &excludes))
        } else {
            None
        };
        let Prepared {
            absolute,
            exists,
            index_sha,
            base,
        } = self
            .prepare(c, h, &remote, dry, index.as_ref(), bkey.as_deref())
            .await?;
        let mut _empty = None;
        let dest = if dry && !exists {
            let dir = tempfile::tempdir()?;
            let dest = format!("{}/", dir.path().display());
            _empty = Some(dir);
            dest
        } else {
            format!(
                "{}:{}/",
                h.ssh,
                remote.strip_prefix("~/").unwrap_or(&remote)
            )
        };
        let mut used_base = false;
        let mut delta_count = 0usize;
        let mut base_commit_matched = false;
        let mut stdout = String::new();
        if let (Some(bkey), Some(base)) = (bkey.as_deref(), base.as_ref())
            && let Some((delta_transfer, delta_delete)) =
                compute_delta(&self.local, base, &paths, &dirty_tracked, &untracked).await
        {
            self.check_destination(c, h)?;
            if base_apply(c, h, &absolute, bkey, &base.generation, &delta_delete)
                .await
                .is_ok()
            {
                used_base = true;
                delta_count = delta_transfer.len() + delta_delete.len();
                base_commit_matched = base.commit == commit;
                if !delta_transfer.is_empty() {
                    let mut cmd = rsync(c, h, Direction::Push).await?;
                    cmd.args(["-I", "--stats", "--files-from=-", "--from0"])
                        .arg(format!("{}/", source.display()))
                        .arg(&dest);
                    let input = nul_list(&delta_transfer);
                    self.check_destination(c, h)?;
                    let r = capture(cmd, Some(&input), 3600).await?;
                    if !r.status.success() {
                        c.extra["rsync_exit"] = r.status.code().into();
                        bail!("rsync failed: {}", text(&r.stderr));
                    }
                    stdout = String::from_utf8_lossy(&r.stdout).into_owned();
                }
            }
        }
        if !used_base {
            let mut cmd = rsync(c, h, Direction::Push).await?;
            cmd.arg("--stats");
            let input = if self.git {
                cmd.args(["--files-from=-", "--from0"]);
                Some(nul_list(&paths))
            } else {
                for exclude in &excludes {
                    cmd.arg("--exclude").arg(exclude);
                }
                None
            };
            if self.delete {
                cmd.arg("--delete");
            }
            if dry {
                cmd.args(["--dry-run", "--out-format=%i|%n"]);
            }
            cmd.arg(format!("{}/", source.display())).arg(&dest);
            self.check_destination(c, h)?;
            let r = capture(cmd, input.as_deref(), 3600).await?;
            if !r.status.success() {
                c.extra["rsync_exit"] = r.status.code().into();
                bail!("rsync failed: {}", text(&r.stderr));
            }
            stdout = String::from_utf8_lossy(&r.stdout).into_owned();
        }
        if let Some(bkey) = bkey.as_deref()
            && (!used_base || (!base_commit_matched && delta_count >= BASE_REFRESH_DELTA))
            && dirty_tracked.len() + untracked.len() <= BASE_MAX_SEED_DIRTY
            && dirty_tracked
                .iter()
                .chain(&untracked)
                .all(|p| valid_shell_rel(p))
            // A file that was clean at selection time may have changed during rsync.
            // Recheck only when publishing a base, never on a regular cache hit.
            && let Ok(after) = git_snapshot(&self.local, &patterns(&excludes)?).await
            && after.base_scope == base_scope
            && after.commit == commit
            && after.files == paths
            && after.dirty_tracked == dirty_tracked
            && after.untracked == untracked
            && cacheable_paths(&self.local, &paths).await
        {
            self.check_destination(c, h)?;
            let _ = base_seed(c, h, &absolute, bkey, &commit, &dirty_tracked, &untracked).await;
        }
        // The copy took the time of its source directory. `fleet gc` needs the age of the copy.
        // Only the top directory changes: builds compare the times below it.
        let aged = |dir: &Path| {
            let changed = std::fs::metadata(dir).and_then(|m| m.modified());
            changed.is_ok_and(|t| t.elapsed().is_ok_and(|age| age.as_secs() > 3600))
        };
        if self.isolated && !dry && !self.git && aged(&source) {
            let touch = format!("touch {} 2>/dev/null || true", quote(&absolute));
            let _ = c.remote(h, &touch, 10).await;
        }
        // A matching list skips the prune call. Rsync still runs its normal file checks.
        let pruned =
            if let Some(index) = index.as_ref().filter(|i| !i.matches(index_sha.as_deref())) {
                self.check_destination(c, h)?;
                self.prune(c, h, &remote, index).await?
            } else {
                0
            };
        let stats = if used_base && stdout.is_empty() {
            "0 files transferred (warm base)".into()
        } else {
            stdout
                .lines()
                .filter(|s| {
                    s.contains("files transferred:") || s.contains("Total transferred file size:")
                })
                .collect::<Vec<_>>()
                .join("; ")
        };
        let mut data = json!({"ok":true,"host":h.name,"local":self.local,"remote":if dry && !exists {remote}else{absolute},
            "mode":mode,"isolated":self.isolated,"duration_s":start.elapsed().as_secs_f64(),"dry_run":dry,
            "stats":stats,"pruned":pruned});
        if used_base {
            data["base_hit"] = true.into();
        }
        if !commit.is_empty() {
            data["commit"] = json!(commit);
            data["dirty"] = dirty.into();
        }
        if !self.reference.is_empty() {
            data["ref_sha"] = commit.into();
        }
        if dry {
            let (mut files, mut extra) = (vec![], vec![]);
            for line in stdout.lines().filter(|line| !line.ends_with('/')) {
                if let Some(name) = line.strip_prefix("*deleting") {
                    // The rsync of macOS prints no separator here.
                    let name = name.trim_start();
                    extra.push(name.strip_prefix('|').unwrap_or(name));
                } else if let Some((change, name)) = line.split_once('|')
                    // A dot means that only attributes differ.
                    && !change.starts_with('.')
                {
                    files.push(name);
                }
            }
            data["remote_exists"] = exists.into();
            data["files_count"] = files.len().into();
            data["files"] = json!(&files[..files.len().min(200)]);
            if self.delete {
                data["delete_count"] = extra.len().into();
                data["delete"] = json!(&extra[..extra.len().min(200)]);
            }
        }
        Ok(SentCopy {
            data,
            unverified_paths,
        })
    }
}
pub fn show(out: Writer<'_>, data: &Value) -> Result<()> {
    writeln!(
        out,
        "{} -> {}:{}",
        data["local"].as_str().unwrap_or(""),
        data["host"].as_str().unwrap_or(""),
        data["remote"].as_str().unwrap_or("")
    )?;
    for (title, key) in [("to copy:  ", "files"), ("to delete:", "delete")] {
        if let Some(files) = data[key].as_array() {
            writeln!(out, "  {title} {} file(s)", data[format!("{key}_count")])?;
            for f in files {
                writeln!(out, "    {}", f.as_str().unwrap_or(""))?;
            }
        }
    }
    Ok(())
}
pub fn sync_host(c: &Client<'_>, name: &str) -> Result<HostConfig> {
    let h = c.host(name)?;
    let req = fleet_core::monitor::Requirements {
        groups: args::groups(c.a).map_err(anyhow::Error::msg)?,
        ..Default::default()
    };
    ensure!(
        req.allows_group(&h.capabilities),
        "{}: outside selected groups",
        h.name
    );
    Ok(h)
}

pub async fn sync(c: &mut Client<'_>, out: Writer<'_>) -> Result<u8> {
    let a = c.a;
    let local = project::source(value(a, "local"))?;
    let target = value(a, "target");
    let (name, remote) = if let Some((name, path)) = target.split_once(':') {
        (name, path.to_owned())
    } else {
        (target, project::Project::default().remote(&local)?)
    };
    let h = sync_host(c, name)?;
    ensure!(h.allows_project(&local), "{}: {PROJECT_DENIED}", h.name);
    crate::policy::check(c, &h).await?;
    let plan = CopyPlan {
        tracked: false,
        local,
        remote,
        git: a.get_flag("git"),
        reference: value(a, "ref").into(),
        isolated: a.get_flag("isolated"),
        include_env: a.get_flag("include-env"),
        excludes: args::strings(a, "exclude"),
        delete: a.get_flag("delete"),
        no_defaults: a.get_flag("no-default-excludes"),
        cache: a.get_flag("init-cache"),
        ..Default::default()
    };
    c.stage = "sync";
    let data = plan.send(c, &h).await?.data;
    if c.json {
        writeln!(out, "{data}")?;
    } else {
        show(out, &data)?;
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_and_rsync_flavor_detection_handle_openrsync_gnu_and_mocks() {
        assert_eq!(hex([0x00, 0x0a, 0x7f, 0xff]), "000a7fff");
        assert_eq!(
            parse_rsync_flavor("openrsync: protocol version 29\nrsync version 2.6.9 compatible\n"),
            RsyncFlavor::OpenRsync
        );
        assert_eq!(
            parse_rsync_flavor("rsync  version 3.5.2  protocol version 32\n"),
            RsyncFlavor::Gnu
        );
        assert_eq!(
            parse_rsync_flavor("rsync version 2.0.0\n"),
            RsyncFlavor::Unknown
        );
        for (version, flavor) in [
            ("2.6.9  protocol version 29", RsyncFlavor::Unknown),
            ("3.0.0  protocol version 30", RsyncFlavor::Gnu),
            ("v3.4.1  protocol version 32", RsyncFlavor::Unknown),
            ("10.0.0  protocol version 40", RsyncFlavor::Gnu),
        ] {
            let text = format!("rsync  version {version}\n");
            assert_eq!(parse_rsync_flavor(&text), flavor, "{version}");
        }
        assert_eq!(parse_rsync_flavor(""), RsyncFlavor::Unknown);
    }

    #[test]
    fn parse_diff_delta_handles_omits_deletes_typechanges_and_thresholds() {
        let paths: Vec<String> = (0..20).map(|i| format!("f{i}.txt")).collect();
        let diff = b"M\0f1.txt\0D\0old.txt\0T\0f2.txt\0A\0ignored.pem\0";
        let omits = vec!["f3.txt".into(), "gone.txt".into()];
        let dirty = vec!["f4.txt".into(), "removed_dirty.txt".into()];
        let untracked = vec!["f5.txt".into()];
        let (transfer, delete) =
            parse_diff_delta(diff, &omits, &paths, &dirty, &untracked).unwrap();
        assert_eq!(
            transfer,
            vec!["f1.txt", "f2.txt", "f3.txt", "f4.txt", "f5.txt"]
        );
        assert_eq!(delete, vec!["f2.txt", "old.txt", "removed_dirty.txt"]);
        // Reject paths with newlines/tabs or traversal.
        assert!(parse_diff_delta(b"D\0../escape\0", &[], &paths, &[], &[]).is_none());
        assert!(parse_diff_delta(b"D\0bad\nname\0", &[], &paths, &[], &[]).is_none());
        // Reject when delta exceeds half of total files.
        let huge_untracked: Vec<String> = (0..12).map(|i| format!("f{i}.txt")).collect();
        assert!(parse_diff_delta(b"", &[], &paths, &[], &huge_untracked).is_none());
    }
}
