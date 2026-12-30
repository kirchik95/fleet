//! Use one transfer plan for previews, standalone sync and tracked commands.
mod artifacts;
mod reference;
use crate::exclusions::patterns;
pub(crate) use crate::stage::hex;
use crate::{
    args,
    client::*,
    project::{self, git_output},
};
use anyhow::{Context, Result, bail, ensure};
pub use artifacts::pull;
use base64::Engine;
use flate2::{Compression, write::GzEncoder};
use fleet_core::{
    HostConfig, HostState,
    hosts_config::{PROJECT_DENIED, validate_ssh_target},
    monitor::Query,
};
use globset::GlobSet;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::{LazyLock, Mutex};
use std::time::Instant;
use tokio::process::Command;

const BASE_MIN_FILES: usize = 256;
// The worker removes these paths from the base one by one. A tree with a few hundred
// scratch files must still get a base, or every launch copies the whole project.
const BASE_MAX_SEED_DIRTY: usize = 4096;
const BASE_REFRESH_DELTA: usize = 32;
// Keep the optional supplement small. Larger deltas still use ordinary rsync.
const BASE_MAX_RESTORED_FILES: usize = 16;
const BASE_INLINE_PREPARE_TIMEOUT_S: u64 = 120;
const DIRECTORY_NO_PACK_MARKER: &str = "FLEET_NO_PACK";
const GNU_SKIP_COMPRESS: &str =
    "gz/tgz/bz2/xz/zst/zip/png/jpg/jpeg/webp/mp4/woff2/icns/dylib/so/jar/whl/parquet/pdf";

fn pack(script: &str) -> String {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(script.as_bytes())
        .expect("compressing a script into Vec cannot fail");
    let compressed = encoder
        .finish()
        .expect("finishing the gzip stream of a script cannot fail");
    base64::engine::general_purpose::STANDARD.encode(compressed)
}

fn packed_directory_script() -> &'static str {
    static PACKED: LazyLock<String> = LazyLock::new(|| pack(include_str!("worker/directory.sh")));
    PACKED.as_str()
}

fn unpacking_script(header: &str, blob: &str) -> String {
    format!(
        "{header}body=$(printf '%s' '{blob}' | base64 -d 2>/dev/null | gzip -dc 2>/dev/null) && [ -n \"$body\" ] || {{ cat >/dev/null 2>&1 || true; printf '{DIRECTORY_NO_PACK_MARKER}\\n'; exit 0; }}\nexport RDIR ISOLATED DRY CACHE MKEY BKEY BCOMMIT BMAX_OMITS\nexec sh -c \"$body\"\n"
    )
}

fn directory_prepare_script(header: &str, packed: bool) -> String {
    if packed {
        unpacking_script(header, packed_directory_script())
    } else {
        format!("{header}{}", include_str!("worker/directory.sh"))
    }
}

fn inline_prepare_timeout_secs() -> u64 {
    std::env::var("FLEET_INLINE_BASE_TIMEOUT_S")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|&secs| (1..=BASE_INLINE_PREPARE_TIMEOUT_S).contains(&secs))
        .unwrap_or(BASE_INLINE_PREPARE_TIMEOUT_S)
}

fn is_timeout(err: &anyhow::Error) -> bool {
    err.chain()
        .any(|cause| cause.is::<tokio::time::error::Elapsed>())
}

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

pub(crate) fn destination(s: &str) -> Result<()> {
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
    // The same options as in `Client::ssh`. Without the interval a silent link holds the copy
    // until COPY_LIMIT_S. ServerAliveCountMax stays with the user's SSH config.
    cmd.args([
        "-e",
        &format!("{ssh} -o BatchMode=yes -o ConnectTimeout=5 -o ServerAliveInterval=15"),
    ]);
    Ok(cmd)
}

const COPY_LIMIT_S: u64 = if cfg!(test) { 3 } else { 3600 };

/// Runs a command from `rsync`. At the time limit the SSH process of rsync ends as well.
async fn copy(
    c: &Client<'_>,
    h: &HostConfig,
    cmd: Command,
    input: Option<&[u8]>,
) -> Result<Output> {
    let ssh = c.path("ssh").context("Missing SSH executable")?;
    capture_or(cmd, input, COPY_LIMIT_S, async |rsync| {
        end_ssh(ssh, &h.ssh, rsync).await;
    })
    .await
}

/// Without ControlPersist the SSH process of rsync can be the connection that other sessions of
/// the user share. Then it stays: it ends after them, or when its keepalive fails. It also stays
/// if SSH does not clearly say who holds the shared connection.
async fn end_ssh(ssh: &Path, host: &str, rsync: u32) {
    let mut check = Command::new(ssh);
    check.args(["-O", "check", "-o", "BatchMode=yes", host]);
    let Ok(answer) = capture(check, None, 5).await else {
        return;
    };
    if let Some(shared) = shared_connection(&answer) {
        end_children(rsync, shared).await;
    }
}

/// `Some(None)`: SSH shares no connections. `Some(Some(pid))`: this process holds the shared one.
/// `None`: the answer is not clear. A wrapper can refuse `-O` or hide the message.
fn shared_connection(answer: &Output) -> Option<Option<u32>> {
    let report = text(&answer.stdout) + "\n" + &text(&answer.stderr);
    if answer.status.success() {
        // Master running (pid=123)
        let (_, rest) = report.split_once("Master running (pid=")?;
        return rest.split_once(')')?.0.parse().ok().map(Some);
    }
    report
        .contains("No ControlPath specified for")
        .then_some(None)
}

fn signal(pid: u32, signal: i32) {
    if let Ok(pid @ 2..) = i32::try_from(pid) {
        // SAFETY: a positive ID above 1 names one process. See `hold` for whose ID it is.
        unsafe {
            libc::kill(pid, signal);
        }
    }
}

/// Ends the processes below `parent`, except `keep` and the processes below that one. `parent` is
/// a child of Fleet that nobody has reaped. It stays stopped, the caller ends it.
async fn end_children(parent: u32, keep: Option<u32>) {
    for end in [libc::SIGTERM, libc::SIGKILL] {
        let below = hold(parent, keep).await;
        if below.is_empty() {
            return;
        }
        // The lowest first: a process that continues can reap the ones below it.
        for &pid in below.iter().rev() {
            signal(pid, end);
            signal(pid, libc::SIGCONT);
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

/// Stops `parent` and then the processes below it, level by level, and returns the latter. A
/// stopped process cannot reap its children, so their IDs cannot go to other processes.
async fn hold(parent: u32, keep: Option<u32>) -> Vec<u32> {
    let mut held = vec![parent];
    signal(parent, libc::SIGSTOP);
    // A process that waits for a disk stops later. Do not wait for it without a limit.
    for _ in 0..50 {
        let mut ps = Command::new("ps");
        ps.args(["-A", "-o", "pid=", "-o", "ppid=", "-o", "stat="]);
        let Ok(out) = capture(ps, None, 5).await else {
            break;
        };
        let (next, settled) = next_level(&String::from_utf8_lossy(&out.stdout), &held, keep);
        if next.is_empty() {
            if settled {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        for pid in next {
            signal(pid, libc::SIGSTOP);
            held.push(pid);
        }
    }
    held.split_off(1)
}

/// The children of stopped processes in `held`, and whether every process in `held` has stopped.
fn next_level(ps: &str, held: &[u32], keep: Option<u32>) -> (Vec<u32>, bool) {
    let rows: Vec<(u32, u32, char)> = ps
        .lines()
        .filter_map(|line| {
            let mut row = line.split_ascii_whitespace();
            let (pid, ppid) = (row.next()?.parse().ok()?, row.next()?.parse().ok()?);
            Some((pid, ppid, row.next()?.chars().next()?))
        })
        .collect();
    // A process that has ended (Z) reaps nobody either.
    let stopped = |id: u32| {
        let row = rows.iter().find(|row| row.0 == id);
        row.is_none_or(|row| matches!(row.2, 'T' | 'Z'))
    };
    let next = rows
        .iter()
        .filter(|(pid, ppid, state)| {
            *state != 'Z'
                && *pid > 1
                && Some(*pid) != keep
                && !held.contains(pid)
                && held.contains(ppid)
                && stopped(*ppid)
        })
        .map(|row| row.0)
        .collect();
    (next, held.iter().all(|&id| stopped(id)))
}

pub(super) fn nul_list(files: &[String]) -> Vec<u8> {
    let mut input = Vec::new();
    for file in files {
        input.extend(file.as_bytes());
        input.push(0);
    }
    input
}

/// The last line of a list for base_apply.sh and base_seed.sh. No path in a list is absolute.
/// Without this line the worker knows that the connection broke off.
const LIST_END: &str = "/\n";

fn newline_list(files: &[String]) -> Vec<u8> {
    let mut input = Vec::new();
    for file in files {
        input.extend(file.as_bytes());
        input.push(b'\n');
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
    pub transferred_bytes: Option<u64>,
}

// Logical file bytes, not the size of the whole tree or SSH traffic.
// An unrecognised rsync report must not look like a measured cache hit.
fn rsync_payload_bytes(output: &str) -> Option<u64> {
    let mut size = None;
    let mut no_files = false;
    for line in output.lines() {
        if let Some(count) = line
            .strip_prefix("Number of regular files transferred:")
            .or_else(|| line.strip_prefix("Number of files transferred:"))
        {
            no_files = count.trim() == "0";
        }
        if let Some(value) = line.strip_prefix("Total transferred file size:") {
            let mut fields = value.split_ascii_whitespace();
            let number = fields.next()?;
            if size.is_some()
                || !matches!(fields.next(), Some("bytes" | "B"))
                || fields.next().is_some()
                || !number.bytes().all(|b| b.is_ascii_digit() || b == b',')
            {
                return None;
            }
            if number.contains(',') {
                let mut groups = number.split(',');
                if !(1..=3).contains(&groups.next()?.len()) || groups.any(|s| s.len() != 3) {
                    return None;
                }
            }
            size = Some(number.replace(',', "").parse().ok()?);
        }
    }
    match (size, no_files) {
        (Some(1..), true) => None,
        (None, true) => Some(0),
        _ => size,
    }
}

fn rsync_output(c: &mut Client<'_>, r: std::process::Output) -> Result<String> {
    if !r.status.success() {
        c.extra["rsync_exit"] = r.status.code().into();
        bail!("rsync failed: {}", text(&r.stderr));
    }
    Ok(String::from_utf8_lossy(&r.stdout).into_owned())
}

/// `None` means that no rsync was necessary.
fn transfer_stats(output: Option<&str>) -> (Option<u64>, String) {
    let Some(output) = output else {
        return (Some(0), "0 files transferred (warm base)".into());
    };
    let stats = output
        .lines()
        .filter(|s| s.contains("files transferred:") || s.contains("Total transferred file size:"))
        .collect::<Vec<_>>()
        .join("; ");
    (rsync_payload_bytes(output), stats)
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
    restored: Option<String>,
    can_restore: bool,
}

impl RemoteBase {
    // Compare the files in the newly built copy to current local bytes, not just
    // to the worker's cached metadata or Git's path, size and timestamp checks.
    async fn matches_restored_files(&self, dir: &Path) -> bool {
        use std::os::unix::fs::PermissionsExt;
        let Some(expected) = &self.restored else {
            return false;
        };
        let mut args = vec!["hash-object", "--no-filters", "--"];
        let mut modes = String::new();
        for path in &self.omits {
            let file = dir.join(path);
            for parent in file.ancestors().skip(1).take_while(|p| *p != dir) {
                let Ok(meta) = parent.symlink_metadata() else {
                    return false;
                };
                if !meta.is_dir() {
                    return false;
                }
                modes.push_str(&format!("{:o}/", meta.permissions().mode() & 0o7777));
            }
            let Ok(meta) = file.symlink_metadata() else {
                return false;
            };
            if !meta.is_file() {
                return false;
            }
            modes.push_str(&format!("{:o}:", meta.permissions().mode() & 0o7777));
            args.push(path.as_str());
        }
        let Ok(out) = git_output(dir, &args).await else {
            return false;
        };
        out.status.success()
            && out.stderr.is_empty()
            && std::str::from_utf8(&out.stdout).is_ok_and(|s| {
                let ids: Vec<_> = s.lines().collect();
                ids.len() == self.omits.len()
                    && ids.iter().all(|oid| valid_commit(oid))
                    && *expected == format!("{modes} {}", ids.join(" "))
            })
    }
}

struct InlineBaseApply<'a> {
    commit: &'a str,
    max_omits: usize,
    delete: &'a [String],
    clean: bool,
}

struct BaseRequest<'a> {
    key: &'a str,
    inline: Option<InlineBaseApply<'a>>,
    reference: Option<&'a reference::Reuse<'a>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BaseMode {
    Inline,
    Deferred,
    /// Only for `--ref`: use no base, but save the copy as the next one.
    Replace,
    Disabled,
}

enum SendAttempt {
    Done(SentCopy),
    Retry {
        mode: BaseMode,
        previous_remote: String,
    },
}

/// What worker/base_commit.sh says about the base of a `--ref` copy.
#[derive(Default)]
struct ReferenceReply {
    key: String,
    /// The generation of the base that only `--ref` copies use.
    seen: String,
    verdict: Option<String>,
    /// How long the first SSH call took.
    call: std::time::Duration,
}

struct Prepared {
    absolute: String,
    exists: bool,
    index_sha: Option<String>,
    base: Option<RemoteBase>,
    base_applied: bool,
    reference: ReferenceReply,
}

struct GitSnapshot {
    files: Vec<String>,
    dirty: bool,
    dirty_tracked: Vec<String>,
    /// Tracked paths whose index or worktree status includes deletion, typechange, or conflict.
    dirty_removed_or_replaced: Vec<String>,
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

fn can_cleanup_isolated(remote: &str) -> bool {
    let trimmed = remote.trim_end_matches('/');
    let rel = trimmed.strip_prefix("~/").unwrap_or(trimmed);
    rel.strip_prefix("fleet-work/")
        .is_some_and(|name| !name.is_empty() && !name.contains('/'))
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

fn base_key(kind: &str, scope: &Path, excludes: &[String]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(kind);
    hasher.update(b"\0");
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
    const ATTRS: &[&str] = &[
        "filter",
        "text",
        "eol",
        "crlf",
        "ident",
        "working-tree-encoding",
    ];
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir).arg("check-attr");
    let (config, plain) = tokio::join!(
        git_output(
            dir,
            &["config", "--default", "false", "--get", "core.autocrlf"],
        ),
        attributes_unset(cmd, paths, ATTRS),
    );
    let Ok(config) = config else {
        return false;
    };
    plain && config.status.success() && config.stdout.trim_ascii().eq_ignore_ascii_case(b"false")
}

/// `cmd` is `git check-attr` with its source of attributes.
async fn attributes_unset(mut cmd: Command, paths: &[String], attrs: &[&str]) -> bool {
    cmd.args(["--stdin", "-z"]).args(attrs);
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
            attrs.iter().all(|&attr| {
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

async fn read_git_meta(dir: &Path) -> (Option<String>, Option<PathBuf>, String) {
    match git_output(
        dir,
        &[
            "rev-parse",
            "--show-prefix",
            "--path-format=absolute",
            "--git-common-dir",
            "HEAD",
        ],
    )
    .await
    {
        Ok(out) if out.status.success() => {
            let Ok(text) = std::str::from_utf8(&out.stdout) else {
                return (None, None, String::new());
            };
            let mut lines = text.lines();
            let (Some(prefix), Some(common), Some(sha), None) =
                (lines.next(), lines.next(), lines.next(), lines.next())
            else {
                return (None, None, String::new());
            };
            let common = common.trim();
            let sha = sha.trim();
            if !common.is_empty() && valid_commit(sha) {
                (
                    Some(prefix.to_owned()),
                    Some(PathBuf::from(common)),
                    sha.to_owned(),
                )
            } else {
                (None, None, String::new())
            }
        }
        _ => (None, None, String::new()),
    }
}

async fn read_head_commit(dir: &Path) -> String {
    match git_output(dir, &["rev-parse", "HEAD"]).await {
        Ok(out) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout);
            let sha = text.trim();
            if valid_commit(sha) {
                sha.to_owned()
            } else {
                String::new()
            }
        }
        _ => String::new(),
    }
}

const GIT_COPY_LIST: &[&str] = &[
    "ls-files",
    "-v",
    "-z",
    "--cached",
    "--others",
    "--exclude-standard",
];

#[derive(Default)]
struct GitFiles {
    files: Vec<String>,
    unwatched: Vec<String>,
    skipped: Vec<String>,
    partial_index: bool,
    uncertain: bool,
}

// Both rsync's --files-from and the cache probe must see the same exclusions,
// index tags, file types and paths relative to the selected source directory.
fn git_files(dir: &Path, exclude: &GlobSet, raw: &[u8]) -> Result<GitFiles> {
    let mut list = GitFiles::default();
    for entry in std::str::from_utf8(raw)?
        .split_terminator('\0')
        .filter(|s| !s.is_empty())
    {
        let (tag, s) = entry.split_once(' ').context("Missing git index tag")?;
        // Git diff omits skip-worktree and assume-unchanged paths. Only ordinary
        // tracked (H) and untracked (?) entries can safely seed or reuse a base.
        let hidden = !matches!(tag, "H" | "?");
        list.partial_index |= hidden;
        let path = Path::new(s);
        if excluded(path, exclude) {
            continue;
        }
        ensure!(
            path.components()
                .all(|p| matches!(p, std::path::Component::Normal(_))),
            "Unsafe git path"
        );
        let copied = match dir.join(path).symlink_metadata() {
            Ok(meta) if meta.is_file() || meta.is_symlink() => true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            _ => {
                // A submodule, nested repository or unreadable path cannot
                // establish a cache marker. Preserve the normal sync policy.
                list.uncertain = true;
                false
            }
        };
        if copied {
            list.files.push(s.to_owned());
        }
        if hidden {
            let paths = if copied {
                &mut list.unwatched
            } else {
                &mut list.skipped
            };
            paths.push(s.to_owned());
        }
    }
    Ok(list)
}

async fn git_scan_worktree(
    dir: &Path,
    exclude: &GlobSet,
    known_prefix: Option<String>,
    common_dir: Option<PathBuf>,
    commit_before: String,
) -> Result<GitSnapshot> {
    let prefix_fut = async {
        match known_prefix {
            Some(prefix) => Ok(prefix),
            None => git_prefix(dir).await,
        }
    };
    let (raw, status, prefix) = tokio::join!(
        git_output(dir, GIT_COPY_LIST),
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
        prefix_fut,
    );
    let raw = raw?;
    ensure!(raw.status.success(), "--git requires a repository");
    let list = git_files(dir, exclude, &raw.stdout)?;
    let status = status?;
    ensure!(status.status.success(), "Cannot read repository status");
    let prefix = prefix?;
    let mut dirty = false;
    let mut dirty_tracked = Vec::new();
    let mut dirty_removed_or_replaced = Vec::new();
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
            let xy = &entry.as_bytes()[..2];
            if matches!(xy[0], b'D' | b'T' | b'U')
                || matches!(xy[1], b'D' | b'T' | b'U')
                || xy == b"AA"
            {
                dirty_removed_or_replaced.push(p.to_owned());
            }
        }
    }
    Ok(GitSnapshot {
        files: list.files,
        dirty,
        dirty_tracked,
        dirty_removed_or_replaced,
        untracked,
        unwatched: list.unwatched,
        skipped: list.skipped,
        commit: commit_before,
        prefix,
        base_scope: common_dir.filter(|_| !list.partial_index),
    })
}

async fn git_snapshot_begin(dir: &Path, exclude: &GlobSet) -> Result<GitSnapshot> {
    let (known_prefix, common_dir, commit_before) = read_git_meta(dir).await;
    git_scan_worktree(dir, exclude, known_prefix, common_dir, commit_before).await
}

async fn git_snapshot_once(dir: &Path, exclude: &GlobSet) -> Result<(GitSnapshot, bool)> {
    // Bracket ls-files and status with HEAD reads so a commit made mid-snapshot cannot
    // pair an old HEAD with a clean status from the new commit or leave a stale file list.
    let mut snap = git_snapshot_begin(dir, exclude).await?;
    let commit_after = read_head_commit(dir).await;
    let head_stable = snap.commit == commit_after;
    if !head_stable {
        snap.commit.clear();
        snap.base_scope = None;
    }
    Ok((snap, head_stable))
}

async fn git_snapshot(dir: &Path, exclude: &GlobSet) -> Result<GitSnapshot> {
    let (snap, stable) = git_snapshot_once(dir, exclude).await?;
    if stable {
        return Ok(snap);
    }
    // HEAD moved while reading the index/status, so files and status can belong to
    // different commits. Retry once for a consistent snapshot; fail if HEAD moves again
    // instead of syncing a potentially stale file list.
    let (retry, retry_stable) = git_snapshot_once(dir, exclude).await?;
    ensure!(
        retry_stable,
        "Repository HEAD changed repeatedly during sync snapshot; retry once commits settle"
    );
    Ok(retry)
}

async fn git_snapshot_post_prepare(
    dir: &Path,
    exclude: &GlobSet,
    expected_commit: &str,
    known_prefix: &str,
    known_scope: Option<&Path>,
) -> Result<GitSnapshot> {
    // Reuse the known prefix and repository scope from the initial snapshot to avoid a
    // redundant rev-parse before scanning, while still confirming HEAD strictly after.
    let snap = git_scan_worktree(
        dir,
        exclude,
        Some(known_prefix.to_owned()),
        known_scope.map(Path::to_path_buf),
        expected_commit.to_owned(),
    )
    .await?;
    let commit_after = read_head_commit(dir).await;
    if commit_after == expected_commit {
        return Ok(snap);
    }
    // HEAD moved during prepare or mid-scan; take one fresh bracketed snapshot.
    let (retry, retry_stable) = git_snapshot_once(dir, exclude).await?;
    ensure!(
        retry_stable,
        "Repository HEAD changed repeatedly during sync snapshot; retry once commits settle"
    );
    Ok(retry)
}

struct SameCommitDelta {
    transfer: BTreeSet<String>,
    delete: Vec<String>,
    max_omits: usize,
}

impl SameCommitDelta {
    fn merge_omits(&self, base_omits: &[String], paths: &[String]) -> Vec<String> {
        let mut transfer = self.transfer.clone();
        if !base_omits.is_empty() {
            let path_set: HashSet<&str> = paths.iter().map(String::as_str).collect();
            for omit in base_omits {
                if path_set.contains(omit.as_str()) {
                    transfer.insert(omit.clone());
                }
            }
        }
        transfer.into_iter().collect()
    }

    fn finish(
        &self,
        base_omits: &[String],
        paths: &[String],
    ) -> Option<(Vec<String>, Vec<String>)> {
        let transfer = self.merge_omits(base_omits, paths);
        if transfer.len() * 2 > paths.len() || self.delete.len() * 2 > paths.len() {
            return None;
        }
        Some((transfer, self.delete.clone()))
    }
}

fn same_commit_local_delta(
    paths: &[String],
    dirty_tracked: &[String],
    dirty_removed_or_replaced: &[String],
    untracked: &[String],
) -> Option<SameCommitDelta> {
    let path_set: HashSet<&str> = paths.iter().map(String::as_str).collect();
    let mut transfer = BTreeSet::new();
    let mut delete = BTreeSet::new();
    for p in dirty_tracked {
        if path_set.contains(p.as_str()) {
            transfer.insert(p.clone());
        } else if valid_shell_rel(p) {
            delete.insert(p.clone());
        } else {
            return None;
        }
    }
    for p in dirty_removed_or_replaced {
        if !valid_shell_rel(p) {
            return None;
        }
        delete.insert(p.clone());
    }
    for p in untracked {
        if path_set.contains(p.as_str()) {
            transfer.insert(p.clone());
        }
    }
    if transfer.len() * 2 > paths.len() || delete.len() * 2 > paths.len() {
        return None;
    }
    let max_omits = (paths.len() / 2).saturating_sub(transfer.len());
    Some(SameCommitDelta {
        transfer,
        delete: delete.into_iter().collect(),
        max_omits,
    })
}

fn reconcile_inline_base_transfer(
    applied_delete: &[String],
    base_omits: &[String],
    after: &GitSnapshot,
) -> Option<Vec<String>> {
    let next = same_commit_local_delta(
        &after.files,
        &after.dirty_tracked,
        &after.dirty_removed_or_replaced,
        &after.untracked,
    )?;
    let applied_deletes: HashSet<&str> = applied_delete.iter().map(String::as_str).collect();
    if !next
        .delete
        .iter()
        .all(|path| applied_deletes.contains(path.as_str()))
    {
        return None;
    }
    let mut transfer: BTreeSet<String> = next
        .merge_omits(base_omits, &after.files)
        .into_iter()
        .collect();
    if !applied_delete.is_empty() {
        let after_paths: HashSet<&str> = after.files.iter().map(String::as_str).collect();
        for path in applied_delete {
            if after_paths.contains(path.as_str()) {
                transfer.insert(path.clone());
            }
        }
    }
    Some(transfer.into_iter().collect())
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
    let mut input = newline_list(delete);
    input.extend(LIST_END.as_bytes());
    checked(capture(c.ssh(h, &script)?, Some(&input), 120).await?)?;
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
    input.push_str(LIST_END);
    checked(capture(c.ssh(h, &script)?, Some(input.as_bytes()), 120).await?)?;
    Ok(())
}

// A base seeded from a dirty tree lacks its modified tracked files. Once the tree
// is clean, identify just those regular files by committed blob and mode. Never
// trust the bytes that happened to be on disk during rsync as a future cache key.
async fn restored_files(dir: &Path, base: &RemoteBase) -> Option<String> {
    let mut args = vec!["--literal-pathspecs", "ls-tree", "-z", &base.commit, "--"];
    args.extend(base.omits.iter().map(String::as_str));
    let out = git_output(dir, &args).await.ok()?;
    if !out.status.success() || !out.stderr.is_empty() {
        return None;
    }
    let mut entries = HashMap::new();
    for row in std::str::from_utf8(&out.stdout)
        .ok()?
        .split_terminator('\0')
    {
        let (entry, path) = row.split_once('\t')?;
        let (mode, oid) = entry.split_once(" blob ")?;
        if !matches!(mode, "100644" | "100755") || !valid_commit(oid) {
            return None;
        }
        entries.insert(path, (mode, oid));
    }
    let mut input = String::new();
    for path in &base.omits {
        let (mode, oid) = entries.remove(path.as_str())?;
        input.push_str(&format!("{mode} {oid}\t{path}\n"));
    }
    Some(input)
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
    /// Only clean cache inputs can be tied to a revision. A local edit can be
    /// reverted while waiting for a worker, leaving the same HEAD at transfer.
    pub(crate) async fn cache_revision(&self, roots: &[&str]) -> Option<String> {
        if !self.git || !self.reference.is_empty() || roots.is_empty() {
            return None;
        }
        let mut args = vec![
            "--no-optional-locks",
            "--literal-pathspecs",
            "status",
            "--porcelain=v2",
            "--branch",
            "--no-ahead-behind",
            "--untracked-files=all",
            "--no-renames",
            "-z",
            "--",
        ];
        args.extend_from_slice(roots);
        let out = git_output(&self.local, &args).await.ok()?;
        if !out.status.success() || !out.stderr.is_empty() {
            return None;
        }
        let mut head = None;
        let mut scope = None;
        for record in out.stdout.split(|&b| b == 0).filter(|r| !r.is_empty()) {
            if let Some(header) = record.strip_prefix(b"# ") {
                if let Some(oid) = header.strip_prefix(b"branch.oid ") {
                    let sha = std::str::from_utf8(oid).ok()?;
                    head = valid_commit(sha).then(|| sha.to_owned());
                }
                continue;
            }
            // Porcelain v2 reports root-relative paths. Only changes inside
            // the actual copy matter. Avoid a prefix lookup for a clean tree.
            let entry = std::str::from_utf8(record).ok()?;
            let path = if let Some(path) = entry.strip_prefix("? ") {
                path
            } else if entry.starts_with("1 ") {
                entry.splitn(9, ' ').nth(8)?
            } else {
                return None;
            };
            if scope.is_none() {
                scope = Some((
                    git_prefix(&self.local).await.ok()?,
                    patterns(&self.exclusions()).ok()?,
                ));
            }
            let (prefix, exclude) = scope.as_ref()?;
            if !excluded(Path::new(path.strip_prefix(prefix)?), exclude) {
                return None;
            }
        }
        head
    }

    /// Ask only for declared inputs. A failed probe must not block a real sync
    /// or let local files excluded by Git contribute to a worker's cache key.
    pub(crate) async fn cache_files(&self, roots: &[&str]) -> Option<Vec<String>> {
        if !self.git || !self.reference.is_empty() || roots.is_empty() {
            return None;
        }
        let exclude = patterns(&self.exclusions()).ok()?;
        let mut args = vec!["--literal-pathspecs"];
        args.extend_from_slice(GIT_COPY_LIST);
        args.push("--");
        args.extend_from_slice(roots);
        let raw = git_output(&self.local, &args).await.ok()?;
        if !raw.status.success() || !raw.stderr.is_empty() {
            return None;
        }
        let list = git_files(&self.local, &exclude, &raw.stdout).ok()?;
        (!list.uncertain && !list.partial_index).then_some(list.files)
    }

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
        base: Option<BaseRequest<'_>>,
    ) -> Result<Prepared> {
        destination(remote)?;
        let tracked = self.tracked;
        if (self.delete || (tracked && !dry)) && !self.isolated && !c.a.get_flag("force") {
            let rows = c
                .monitor
                .snapshot_for_launch(
                    Query {
                        project_dir: Some(self.local.clone()),
                        ..Default::default()
                    },
                    &[h],
                )
                .await?;
            ensure!(
                rows.iter()
                    .any(|r| r.host.reachable && r.host.state != HostState::Exclusive),
                "Refusing to change a shared copy on a locked or unreachable worker"
            );
        }
        self.check_destination(c, h)?;
        let clean = base
            .as_ref()
            .and_then(|b| b.inline.as_ref())
            .is_some_and(|i| i.clean);
        let reference = base.as_ref().and_then(|b| b.reference);
        let (bkey, bcommit, bmax_omits, input) = match base {
            Some(BaseRequest {
                key,
                inline: Some(inline),
                ..
            }) => (
                key,
                inline.commit,
                inline.max_omits.to_string(),
                (!inline.delete.is_empty()).then(|| newline_list(inline.delete)),
            ),
            Some(BaseRequest {
                key, inline: None, ..
            }) => (key, "", String::new(), None),
            None => ("", "", String::new(), None),
        };
        let mut header = format!(
            "RDIR={}\nISOLATED={}\nDRY={}\nCACHE={}\nMKEY={}\nBKEY={}\nBCOMMIT={}\nBMAX_OMITS={}\n",
            quote(remote),
            u8::from(self.isolated),
            u8::from(dry),
            u8::from(self.cache),
            index.map_or("", |i| i.key.as_str()),
            bkey,
            quote(bcommit),
            quote(&bmax_omits),
        );
        header.push_str(if clean {
            "export BCLEAN=1\n"
        } else {
            "export BCLEAN=0\n"
        });
        let timeout = if bcommit.is_empty() {
            10
        } else {
            inline_prepare_timeout_secs()
        };
        let reference = reference.map(|r| r.directory_script());
        let script = match &reference {
            Some((settings, body)) => unpacking_script(&format!("{header}{settings}"), &pack(body)),
            None => directory_prepare_script(&header, true),
        };
        let response = checked(capture(c.ssh(h, &script)?, input.as_deref(), timeout).await?)?;
        let response = if response == DIRECTORY_NO_PACK_MARKER {
            self.check_destination(c, h)?;
            let fallback = match &reference {
                Some((settings, body)) => format!("{header}{settings}{body}"),
                None => directory_prepare_script(&header, false),
            };
            checked(capture(c.ssh(h, &fallback)?, input.as_deref(), timeout).await?)?
        } else {
            response
        };
        let field = |key: &str| response.lines().find_map(|s| s.strip_prefix(key));
        let exists = response.lines().any(|s| s == "EXISTS");
        let absolute = field("FLEET_RDIR=").context("Missing worker path")?;
        ensure!(
            absolute.starts_with('/'),
            "Expected an absolute worker directory"
        );
        let index_sha = field("FLEET_INDEX=").map(str::to_owned);
        let base_applied = field("FLEET_BASE_APPLIED=") == Some("1");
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
                        restored: field("FLEET_BASE_RESTORED=").map(str::to_owned),
                        can_restore: field("FLEET_BASE_CAN_RESTORE=") == Some("1"),
                    })
            }
            _ => None,
        };
        Ok(Prepared {
            absolute: absolute.into(),
            exists,
            index_sha,
            base,
            base_applied,
            reference: ReferenceReply {
                key: field("FLEET_BASE_KEY=").unwrap_or_default().to_owned(),
                seen: field("FLEET_BASE_SEEN=")
                    .filter(|s| valid_gen(s))
                    .unwrap_or_default()
                    .to_owned(),
                verdict: field("FLEET_REF=").map(str::to_owned),
                ..Default::default()
            },
        })
    }

    async fn push_delta(
        &self,
        c: &mut Client<'_>,
        h: &HostConfig,
        source: &Path,
        dest: &str,
        delta_transfer: &[String],
    ) -> Result<String> {
        let mut cmd = rsync(c, h, Direction::Push).await?;
        cmd.args(["-I", "--stats", "--files-from=-", "--from0"])
            .arg(format!("{}/", source.display()))
            .arg(dest);
        let input = nul_list(delta_transfer);
        self.check_destination(c, h)?;
        let r = copy(c, h, cmd, Some(&input)).await?;
        rsync_output(c, r)
    }
    async fn prune(
        &self,
        c: &Client<'_>,
        h: &HostConfig,
        remote: &str,
        index: &PathIndex,
    ) -> Result<u64> {
        let script = format!(
            "RDIR={}\nMKEY={}\nMBYTES={}\n{}",
            quote(remote),
            index.key,
            index.body.len(),
            include_str!("worker/prune.sh")
        );
        let response =
            checked(capture(c.ssh(h, &script)?, Some(index.body.as_bytes()), 25).await?)?;
        Ok(response.strip_prefix("PRUNED=").unwrap_or("0").parse()?)
    }

    pub(crate) async fn send(&self, c: &mut Client<'_>, h: &HostConfig) -> Result<SentCopy> {
        let start = Instant::now();
        // Isolated copies outside ~/fleet-work cannot be removed by cleanup_isolated.sh;
        // defer base apply there so concurrent edits reuse the same remote directory.
        let initial_mode = if self.isolated && can_cleanup_isolated(&self.remote) {
            BaseMode::Inline
        } else {
            BaseMode::Deferred
        };
        let mut mode = initial_mode;
        let mut previous = None;
        // Only a `--ref` copy tries a base twice, after another launch replaced the first one.
        for last in [false, false, true] {
            if last && mode == BaseMode::Inline {
                mode = BaseMode::Disabled;
            }
            match self
                .send_attempt(c, h, start, mode, previous.as_deref())
                .await?
            {
                SendAttempt::Done(sent) => return Ok(sent),
                SendAttempt::Retry {
                    mode: next,
                    previous_remote,
                } => (mode, previous) = (next, Some(previous_remote)),
            }
        }
        unreachable!("the last attempt never uses a base")
    }

    async fn send_attempt(
        &self,
        c: &mut Client<'_>,
        h: &HostConfig,
        start: Instant,
        base_mode: BaseMode,
        avoid_remote: Option<&str>,
    ) -> Result<SendAttempt> {
        ensure!(
            !self.git || (self.reference.is_empty() && !self.delete),
            "Cannot combine --git with --ref or --delete"
        );
        let dry = c.a.get_flag("dry-run");
        let mut remote = self.remote.trim_end_matches('/').to_owned();
        destination(&remote)?;
        if self.isolated {
            let base = remote;
            loop {
                let candidate = format!(
                    "{base}-{}-{}",
                    chrono::Local::now().format("%H%M%S"),
                    nonce(2)?
                );
                if avoid_remote != Some(candidate.as_str()) {
                    remote = candidate;
                    break;
                }
            }
        }
        let excludes = self.exclusions();
        let mut _staging = None;
        let mut commit = String::new();
        let mut prefix = String::new();
        let mut dirty = false;
        let mut unverified_paths = false;
        let mut paths = Vec::new();
        let mut dirty_tracked = Vec::new();
        let mut dirty_removed_or_replaced = Vec::new();
        let mut untracked = Vec::new();
        let mut base_scope = None;
        let mut exclude_set = None;
        let mut snap1_verified = true;
        let (source, mode) = if !self.reference.is_empty() {
            let reference = self.pinned.get().unwrap_or(&self.reference);
            commit = project::resolve(&self.local, reference).await?;
            let _ = self.pinned.set(commit.clone());
            if matches!(base_mode, BaseMode::Inline | BaseMode::Replace)
                && !dry
                && !self.include_env
                && !self.delete
                && let Some(reuse) = reference::Reuse::new(&self.local, &commit, &excludes).await
            {
                return self
                    .send_commit(c, h, start, remote, &reuse, base_mode)
                    .await;
            }
            let dir = tempfile::tempdir()?;
            project::unpack(&self.local, &commit, &[], dir.path()).await?;
            let path = dir.path().to_path_buf();
            _staging = Some(dir);
            (path, "ref")
        } else if self.git {
            let set = patterns(&excludes)?;
            let snap =
                if base_mode == BaseMode::Inline && self.isolated && !dry && !self.include_env {
                    snap1_verified = false;
                    git_snapshot_begin(&self.local, &set).await?
                } else {
                    git_snapshot(&self.local, &set).await?
                };
            unverified_paths = snap.unverified_paths();
            paths = snap.files;
            dirty = snap.dirty;
            dirty_tracked = snap.dirty_tracked;
            dirty_removed_or_replaced = snap.dirty_removed_or_replaced;
            untracked = snap.untracked;
            commit = snap.commit;
            prefix = snap.prefix;
            base_scope = snap.base_scope;
            exclude_set = Some(set);
            (self.local.clone(), "git")
        } else {
            (self.local.clone(), "rsync")
        };
        let index = (!dry && self.git && !self.isolated)
            .then(|| PathIndex::new(&self.local, &remote, &paths));
        let bkey_candidate = if base_mode != BaseMode::Disabled
            && self.git
            && self.isolated
            && !dry
            && !self.include_env
            && !commit.is_empty()
            && self.local.join(".git").exists()
            && paths.len() >= BASE_MIN_FILES
            && let Some(scope) = base_scope.as_deref()
        {
            // Older generations could contain files with different worktree encodings or EOLs.
            Some(base_key("base-v4", scope, &excludes))
        } else {
            None
        };
        if !snap1_verified && bkey_candidate.is_none() {
            let commit_after = read_head_commit(&self.local).await;
            if commit_after != commit {
                let set = exclude_set
                    .as_ref()
                    .context("Missing exclusion rules for Git sync")?;
                let (retry, retry_stable) = git_snapshot_once(&self.local, set).await?;
                ensure!(
                    retry_stable,
                    "Repository HEAD changed repeatedly during sync snapshot; retry once commits settle"
                );
                unverified_paths = retry.unverified_paths();
                paths = retry.files;
                dirty = retry.dirty;
                dirty_tracked = retry.dirty_tracked;
                dirty_removed_or_replaced = retry.dirty_removed_or_replaced;
                untracked = retry.untracked;
                commit = retry.commit;
                base_scope = retry.base_scope;
            }
            snap1_verified = true;
        }
        let local_delta = bkey_candidate.as_ref().and_then(|_| {
            same_commit_local_delta(
                &paths,
                &dirty_tracked,
                &dirty_removed_or_replaced,
                &untracked,
            )
        });
        let inline = if base_mode == BaseMode::Inline {
            local_delta.as_ref().map(|delta| InlineBaseApply {
                commit: &commit,
                max_omits: delta.max_omits,
                delete: &delta.delete,
                clean: !dirty,
            })
        } else {
            None
        };
        let inline_requested = bkey_candidate.is_some() && inline.is_some();
        let base_request = bkey_candidate.as_deref().map(|key| BaseRequest {
            key,
            inline,
            reference: None,
        });
        let verify_snap1 = !snap1_verified;
        let check_cacheable = bkey_candidate.is_some();
        // Overlap the initial HEAD confirmation and attribute/config check with SSH prepare
        // so the hot path avoids two serial local git waves without weakening validation.
        let (prepared_res, snap1_commit_after, cacheable) = tokio::join!(
            self.prepare(c, h, &remote, dry, index.as_ref(), base_request),
            async {
                if verify_snap1 {
                    Some(read_head_commit(&self.local).await)
                } else {
                    None
                }
            },
            async {
                if check_cacheable {
                    cacheable_paths(&self.local, &paths).await
                } else {
                    false
                }
            },
        );
        let Prepared {
            absolute,
            exists,
            index_sha,
            base,
            base_applied,
            ..
        } = match prepared_res {
            Ok(prepared) => prepared,
            Err(err) if inline_requested && is_timeout(&err) => {
                // Never remove an unconfirmed remote path by name alone: the timed-out SSH
                // command may never have created it. Leave temp cleanup to the worker's own
                // trap (installed after mkdir) and any abandoned directory to `fleet gc`.
                return Ok(SendAttempt::Retry {
                    mode: BaseMode::Disabled,
                    previous_remote: remote,
                });
            }
            Err(err) => return Err(err),
        };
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
        let mut used_inline_base = false;
        let mut allow_seed = true;
        let mut refreshed_after_prepare = false;
        let mut bkey = bkey_candidate;
        if let Some(commit_after) = snap1_commit_after
            && commit_after != commit
        {
            let set = exclude_set
                .as_ref()
                .context("Missing exclusion rules for Git sync")?;
            let (retry, retry_stable) = match git_snapshot_once(&self.local, set).await {
                Ok(res) => res,
                Err(err) => {
                    let _ = cleanup_isolated(c, h, &absolute).await;
                    return Err(err);
                }
            };
            if !retry_stable {
                let _ = cleanup_isolated(c, h, &absolute).await;
                bail!(
                    "Repository HEAD changed repeatedly during sync snapshot; retry once commits settle"
                );
            }
            if base_applied {
                let _ = cleanup_isolated(c, h, &absolute).await;
                return Ok(SendAttempt::Retry {
                    mode: BaseMode::Deferred,
                    previous_remote: remote,
                });
            }
            // RDIR is still empty; adopt the fresh post-prepare snapshot directly.
            let scope_matches = retry.base_scope == base_scope;
            unverified_paths = retry.unverified_paths();
            paths = retry.files;
            dirty = retry.dirty;
            dirty_tracked = retry.dirty_tracked;
            dirty_removed_or_replaced = retry.dirty_removed_or_replaced;
            untracked = retry.untracked;
            commit = retry.commit;
            base_scope = retry.base_scope;
            refreshed_after_prepare = true;
            if !scope_matches
                || commit.is_empty()
                || paths.len() < BASE_MIN_FILES
                || !cacheable_paths(&self.local, &paths).await
            {
                bkey = None;
                allow_seed = false;
            }
        } else if bkey.is_some() && !cacheable {
            if base_applied {
                let _ = cleanup_isolated(c, h, &absolute).await;
                if base_mode == BaseMode::Inline {
                    return Ok(SendAttempt::Retry {
                        mode: BaseMode::Disabled,
                        previous_remote: remote,
                    });
                }
                bail!("Working tree attributes changed during sync preparation; retry sync");
            }
            bkey = None;
            allow_seed = false;
        }
        let mut delta_count = 0usize;
        let mut base_commit_matched = false;
        // None means no rsync was necessary. Some("") means it ran silently.
        let mut stdout = None;
        if base_applied {
            let base = base
                .as_ref()
                .filter(|b| b.commit == commit)
                .context("Unexpected inline base apply from worker")?;
            let local = local_delta
                .as_ref()
                .context("Unexpected inline base apply from worker")?;
            let set = exclude_set
                .as_ref()
                .context("Missing exclusion rules for Git sync")?;
            let after = match git_snapshot_post_prepare(
                &self.local,
                set,
                &commit,
                &prefix,
                base_scope.as_deref(),
            )
            .await
            {
                Ok(after) => after,
                Err(err) => {
                    let _ = cleanup_isolated(c, h, &absolute).await;
                    return Err(err);
                }
            };
            let unchanged = after.base_scope == base_scope
                && after.commit == commit
                && after.files == paths
                && after.dirty_tracked == dirty_tracked
                && after.dirty_removed_or_replaced == dirty_removed_or_replaced
                && after.untracked == untracked;
            let mut delta_transfer = if unchanged {
                local.merge_omits(&base.omits, &paths)
            } else {
                let reconciled = if after.base_scope == base_scope
                    && after.commit == commit
                    && cacheable_paths(&self.local, &after.files).await
                {
                    reconcile_inline_base_transfer(&local.delete, &base.omits, &after)
                } else {
                    None
                };
                match reconciled {
                    Some(transfer) => {
                        dirty = after.dirty;
                        unverified_paths = after.unverified_paths();
                        transfer
                    }
                    None => {
                        let _ = cleanup_isolated(c, h, &absolute).await;
                        if base_mode == BaseMode::Inline {
                            return Ok(SendAttempt::Retry {
                                mode: BaseMode::Deferred,
                                previous_remote: remote,
                            });
                        }
                        bail!("Working tree changed during sync preparation; retry sync");
                    }
                }
            };
            used_base = true;
            used_inline_base = true;
            let can_restore = unchanged
                && !dirty
                && !delta_transfer.is_empty()
                && base.omits.len() == delta_transfer.len()
                && base.omits.len() <= BASE_MAX_RESTORED_FILES;
            if can_restore && base.matches_restored_files(&self.local).await {
                delta_transfer.clear();
            }
            delta_count = delta_transfer.len() + local.delete.len();
            base_commit_matched = true;
            if !delta_transfer.is_empty() {
                stdout = Some(
                    self.push_delta(c, h, &source, &dest, &delta_transfer)
                        .await?,
                );
                // Only repair a stable, clean hit whose entire delta is the original
                // omission list. A failed repair must never fail the completed sync.
                if can_restore
                    && base.can_restore
                    && base.restored.is_none()
                    && let Some(key) = bkey.as_deref()
                    && let Ok(check) = git_snapshot(&self.local, set).await
                    && !check.dirty
                    && check.commit == commit
                    && check.base_scope == base_scope
                    && check.files == paths
                    && cacheable_paths(&self.local, &paths).await
                    && let Some(input) = restored_files(&self.local, base).await
                {
                    let script = format!(
                        "RDIR={}\nBKEY={}\nBGEN={}\nBCOMMIT={}\n{}",
                        quote(&absolute),
                        quote(key),
                        quote(&base.generation),
                        quote(&commit),
                        include_str!("worker/base_restore.sh")
                    );
                    self.check_destination(c, h)?;
                    let _ = capture(c.ssh(h, &script)?, Some(input.as_bytes()), 120).await;
                }
            }
        } else if let (Some(key), Some(base)) = (bkey.as_deref(), base.as_ref()) {
            let mut base_usable = true;
            if !refreshed_after_prepare {
                let set = exclude_set
                    .as_ref()
                    .context("Missing exclusion rules for Git sync")?;
                let after = match git_snapshot_post_prepare(
                    &self.local,
                    set,
                    &commit,
                    &prefix,
                    base_scope.as_deref(),
                )
                .await
                {
                    Ok(after) => after,
                    Err(err) => {
                        let _ = cleanup_isolated(c, h, &absolute).await;
                        return Err(err);
                    }
                };
                let unchanged = after.base_scope == base_scope
                    && after.commit == commit
                    && after.files == paths
                    && after.dirty_tracked == dirty_tracked
                    && after.dirty_removed_or_replaced == dirty_removed_or_replaced
                    && after.untracked == untracked;
                if !unchanged {
                    let scope_matches = after.base_scope == base_scope;
                    unverified_paths = after.unverified_paths();
                    paths = after.files;
                    dirty = after.dirty;
                    dirty_tracked = after.dirty_tracked;
                    dirty_removed_or_replaced = after.dirty_removed_or_replaced;
                    untracked = after.untracked;
                    commit = after.commit;
                    base_scope = after.base_scope;
                    if !scope_matches
                        || commit.is_empty()
                        || paths.len() < BASE_MIN_FILES
                        || !cacheable_paths(&self.local, &paths).await
                    {
                        base_usable = false;
                        allow_seed = false;
                    }
                }
            }
            let delta = if !base_usable {
                None
            } else if base.commit == commit {
                same_commit_local_delta(
                    &paths,
                    &dirty_tracked,
                    &dirty_removed_or_replaced,
                    &untracked,
                )
                .and_then(|local| local.finish(&base.omits, &paths))
            } else {
                compute_delta(&self.local, base, &paths, &dirty_tracked, &untracked).await
            };
            if let Some((delta_transfer, delta_delete)) = delta {
                self.check_destination(c, h)?;
                if base_apply(c, h, &absolute, key, &base.generation, &delta_delete)
                    .await
                    .is_ok()
                {
                    used_base = true;
                    delta_count = delta_transfer.len() + delta_delete.len();
                    base_commit_matched = base.commit == commit;
                    if !delta_transfer.is_empty() {
                        stdout = Some(
                            self.push_delta(c, h, &source, &dest, &delta_transfer)
                                .await?,
                        );
                    }
                }
            }
        }
        if !used_base {
            let mut cmd = rsync(c, h, Direction::Push).await?;
            cmd.arg("--stats");
            // The files of a commit get its time. Two commits of the same second can hold
            // different files of the same size, so the size and time do not tell them apart.
            if exists && !self.reference.is_empty() {
                cmd.arg("--checksum");
            }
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
            let r = copy(c, h, cmd, input.as_deref()).await?;
            stdout = Some(rsync_output(c, r)?);
        }
        if allow_seed
            && let Some(bkey) = bkey.as_deref()
            && (!used_base || (!base_commit_matched && delta_count >= BASE_REFRESH_DELTA))
            && dirty_tracked.len() + untracked.len() <= BASE_MAX_SEED_DIRTY
            && dirty_tracked
                .iter()
                .chain(&untracked)
                .all(|p| valid_shell_rel(p))
            // A file that was clean at selection time may have changed during rsync.
            // Recheck only when publishing a base, never on a regular cache hit.
            && let Some(set) = exclude_set.as_ref()
            && let Ok(after) = git_snapshot(&self.local, set).await
            && after.base_scope == base_scope
            && after.commit == commit
            && after.files == paths
            && after.dirty_tracked == dirty_tracked
            && after.dirty_removed_or_replaced == dirty_removed_or_replaced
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
        let (transferred_bytes, stats) = transfer_stats(stdout.as_deref());
        let mut data = json!({"ok":true,"host":h.name,"local":self.local,"remote":if dry && !exists {remote}else{absolute},
            "mode":mode,"isolated":self.isolated,"duration_s":start.elapsed().as_secs_f64(),"dry_run":dry,
            "stats":stats,"pruned":pruned});
        if used_base {
            data["base_hit"] = true.into();
        }
        if used_inline_base {
            data["base_applied_in_prepare"] = true.into();
        }
        if !commit.is_empty() {
            data["commit"] = json!(commit);
            data["dirty"] = dirty.into();
        }
        if !self.reference.is_empty() {
            data["ref_sha"] = commit.into();
        }
        if dry {
            let (files, extra) = planned_changes(stdout.as_deref().unwrap_or_default());
            data["remote_exists"] = exists.into();
            data["files_count"] = files.len().into();
            data["files"] = json!(&files[..files.len().min(200)]);
            if self.delete {
                data["delete_count"] = extra.len().into();
                data["delete"] = json!(&extra[..extra.len().min(200)]);
            }
        }
        Ok(SendAttempt::Done(SentCopy {
            data,
            unverified_paths,
            transferred_bytes,
        }))
    }
}
/// The files to copy and to delete in the output of a dry run, without folders.
fn planned_changes(output: &str) -> (Vec<&str>, Vec<&str>) {
    let (mut files, mut extra) = (vec![], vec![]);
    for line in output.lines().filter(|line| !line.ends_with('/')) {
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
    // The rsync of macOS 15 prints a deleted folder without the final slash. The files in it
    // show that it is a folder. An empty folder still looks like a file.
    let folders: HashSet<&str> = extra
        .iter()
        .flat_map(|name| name.match_indices('/').map(|(end, _)| &name[..end]))
        .collect();
    extra.retain(|name| !folders.contains(name));
    (files, extra)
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
    let h = c.launch_host(name)?;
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

    /// Stands in for rsync. It starts the process `ssh`, one that ignores the first signal, and
    /// `shared`, which stands for the connection that other sessions use.
    fn fake_copy(dir: &Path) -> Command {
        let mut cmd = Command::new("sh");
        cmd.current_dir(dir).args([
            "-c",
            "sleep 300 & echo $! > ssh; sleep 300 & echo $! > shared\n\
             sh -c 'trap \"\" TERM; echo $$ > stuck; while :; do sleep 1; done' & wait",
        ]);
        cmd
    }

    fn pid(dir: &Path, name: &str) -> u32 {
        let id = std::fs::read_to_string(dir.join(name)).unwrap();
        id.trim().parse().unwrap()
    }

    /// Which processes of `fake_copy` stay. Ends them, so that no test leaves one behind.
    async fn survivors(dir: &Path) -> Vec<&'static str> {
        // SAFETY: signal 0 only checks that the process exists.
        let alive = |name: &&str| unsafe { libc::kill(pid(dir, name) as i32, 0) } == 0;
        let all = ["ssh", "stuck", "shared"];
        // The system needs a moment to reap a process that has ended.
        tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
        let left: Vec<_> = all.into_iter().filter(alive).collect();
        for name in &left {
            signal(pid(dir, name), libc::SIGKILL);
        }
        left
    }

    #[tokio::test]
    async fn time_limit_ends_the_ssh_of_a_copy_but_not_a_shared_connection() {
        let dir = tempfile::tempdir().unwrap();
        let err = capture_or(fake_copy(dir.path()), None, 2, async |rsync| {
            end_children(rsync, Some(pid(dir.path(), "shared"))).await;
        })
        .await
        .unwrap_err();
        assert!(is_timeout(&err), "{err:#}");
        assert_eq!(survivors(dir.path()).await, ["shared"]);
    }

    #[tokio::test]
    async fn an_unclear_answer_about_the_shared_connection_ends_nothing() {
        use std::os::unix::fs::PermissionsExt;
        let all = &["ssh", "stuck", "shared"][..];
        let cases: [(&str, &[&str]); 6] = [
            ("echo \"Master running (pid=PID)\" >&2", &["shared"]),
            (
                "echo 'No ControlPath specified for \"-O\" command' >&2; exit 255",
                &[],
            ),
            ("echo 'unknown option -- O' >&2; exit 255", all),
            (
                "echo 'Control socket connect(/x): No such file or directory' >&2; exit 255",
                all,
            ),
            ("exit 0", all),
            ("exec sleep 20", all),
        ];
        let mut runs = tokio::task::JoinSet::new();
        for (answer, left) in cases {
            runs.spawn(async move {
                let dir = tempfile::tempdir().unwrap();
                let ssh = dir.path().join("fake-ssh");
                let script = answer.replace("PID", "$(cat \"$(dirname \"$0\")/shared\")");
                std::fs::write(&ssh, format!("#!/bin/sh\n{script}\n")).unwrap();
                std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o700)).unwrap();
                capture_or(fake_copy(dir.path()), None, 2, async |rsync| {
                    end_ssh(&ssh, "w1", rsync).await;
                })
                .await
                .unwrap_err();
                assert_eq!(survivors(dir.path()).await, left, "{answer}");
            });
        }
        while let Some(run) = runs.join_next().await {
            run.unwrap();
        }
    }

    /// The ID of a process that Fleet has reaped can belong to another process.
    #[tokio::test]
    async fn the_time_limit_does_not_use_the_id_of_a_finished_copy() {
        let dir = tempfile::tempdir().unwrap();
        let mut cmd = Command::new("sh");
        cmd.current_dir(dir.path())
            .args(["-c", "sleep 300 & echo $! > ssh"]);
        let mut seen = None;
        let err = capture_or(cmd, None, 1, async |rsync| seen = Some(rsync)).await;
        signal(pid(dir.path(), "ssh"), libc::SIGKILL);
        assert!(is_timeout(&err.unwrap_err()));
        assert_eq!(seen, None);
    }

    #[test]
    fn stops_the_processes_below_a_copy_level_by_level() {
        let ps = "  1 0 Ss\n 10 1 T\n 11 10 S+\n 12 11 S\n 13 10 T\n 14 13 S\n 15 10 Z\nbad line\n";
        assert_eq!(next_level(ps, &[10], None), (vec![11, 13], true));
        assert_eq!(next_level(ps, &[10], Some(13)), (vec![11], true));
        // 11 still runs, so the ID of its child can change.
        assert_eq!(next_level(ps, &[10, 11, 13], None), (vec![14], false));
        assert_eq!(next_level(ps, &[14], None), (vec![], false));
    }

    #[tokio::test]
    async fn cache_files_are_scoped_literal_and_match_the_git_transfer() {
        let work = tempfile::tempdir().unwrap();
        let local = work.path().join("with spaces");
        std::fs::create_dir_all(local.join("lib")).unwrap();
        project::git(work.path(), &["init", "-q"]).await.unwrap();
        for file in [
            "lib/archive",
            "lib/skip",
            "lib/.env",
            "lib/p.pem",
            "[file]",
            "f",
        ] {
            std::fs::write(local.join(file), "data").unwrap();
        }
        project::git(&local, &["add", "-f", "."]).await.unwrap();
        let mut copy = CopyPlan {
            git: true,
            local,
            excludes: vec!["lib/skip".into()],
            ..Default::default()
        };
        let selected = copy.cache_files(&["lib", "[file]"]).await.unwrap();
        assert_eq!(selected, ["[file]", "lib/archive"]);
        let exclude = patterns(&copy.exclusions()).unwrap();
        let snap = git_snapshot(&copy.local, &exclude).await.unwrap();
        assert_eq!(snap.files, ["[file]", "f", "lib/archive"]);
        project::git(
            &copy.local,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "-qm",
                "inputs",
            ],
        )
        .await
        .unwrap();
        let head = project::resolve(&copy.local, "HEAD").await.unwrap();
        for path in ["lib/.env", "lib/skip", "lib/untracked key.pem"] {
            std::fs::write(copy.local.join(path), "excluded test data").unwrap();
        }
        assert_eq!(copy.cache_revision(&["lib"]).await, Some(head));
        std::fs::write(copy.local.join("lib/archive"), "changed").unwrap();
        assert!(copy.cache_revision(&["lib"]).await.is_none());
        let nested = copy.local.join("lib/embedded");
        std::fs::create_dir(&nested).unwrap();
        project::git(&nested, &["init", "-q"]).await.unwrap();
        std::fs::write(nested.join("file"), "nested").unwrap();
        assert!(copy.cache_files(&["lib"]).await.is_none());
        assert_eq!(copy.cache_files(&["[file]"]).await.unwrap(), ["[file]"]);
        copy.reference = "HEAD".into();
        assert!(copy.cache_files(&["[file]"]).await.is_none());
    }

    #[test]
    fn sync_payload_uses_transferred_file_bytes_and_preserves_unknowns() {
        assert_eq!(
            rsync_payload_bytes(
                "Number of regular files transferred: 4\nTotal file size: 9,000,000 bytes\nTotal transferred file size: 1,234,567 bytes\nTotal bytes sent: 9,999"
            ),
            Some(1_234_567)
        );
        assert_eq!(
            rsync_payload_bytes(
                "Number of files transferred: 1\nTotal transferred file size: 512 B"
            ),
            Some(512)
        );
        assert_eq!(
            rsync_payload_bytes("Number of files transferred: 0"),
            Some(0)
        );
        assert_eq!(
            rsync_payload_bytes("Total transferred file size: 0 bytes"),
            Some(0)
        );
        for invalid in [
            "",
            "Total file size: 123 bytes",
            "Number of files transferred: 3",
            "Total transferred file size: 1,12 B",
            "Total transferred file size: 5 MB",
            "Total transferred file size: 18446744073709551616 bytes",
            "Total transferred file size: 1 B\nTotal transferred file size: 2 B",
            "Number of files transferred: 0\nTotal transferred file size: 4 B",
        ] {
            assert_eq!(rsync_payload_bytes(invalid), None);
        }
    }

    #[test]
    fn a_dry_run_shows_no_deleted_folders_for_any_rsync() {
        for output in [
            // GNU rsync, macOS 27 and macOS 15.
            "*deleting  |old/a/f\n*deleting  |old/a/\n*deleting  |old/\n*deleting  |old file\n>f+++++++++|new\n",
            "*deleting old/a/f\n*deleting old/a/\n*deleting old/\n*deleting old file\n>f+++++++|new\n",
            "*deleting old/a/f\n*deleting old/a\n*deleting old\n*deleting old file\n>f+++++++|new\n",
        ] {
            assert_eq!(
                planned_changes(output),
                (vec!["new"], vec!["old/a/f", "old file"]),
                "{output}"
            );
        }
    }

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

    #[test]
    fn same_commit_local_delta_handles_edits_deletes_typechanges_omits_and_thresholds() {
        assert_eq!(newline_list(&[]), b"");
        assert_eq!(
            newline_list(&["a.txt".into(), "dir/b.txt".into()]),
            b"a.txt\ndir/b.txt\n"
        );

        let paths: Vec<String> = (0..20).map(|i| format!("f{i}.txt")).collect();
        let clean = same_commit_local_delta(&paths, &[], &[], &[]).unwrap();
        assert!(clean.transfer.is_empty());
        assert!(clean.delete.is_empty());
        assert_eq!(clean.max_omits, 10);
        assert_eq!(
            clean.merge_omits(&["f3.txt".into(), "gone.txt".into()], &paths),
            vec!["f3.txt"]
        );

        let dirty = vec!["f1.txt".into(), "f2.txt".into(), "removed_dirty.txt".into()];
        let replaced = vec!["f2.txt".into(), "removed_dirty.txt".into()];
        let untracked = vec!["f5.txt".into(), "ignored.pem".into()];
        let local = same_commit_local_delta(&paths, &dirty, &replaced, &untracked).unwrap();
        assert_eq!(local.max_omits, 7);
        assert_eq!(local.delete, vec!["f2.txt", "removed_dirty.txt"]);
        let (transfer, delete) = local
            .finish(&["f3.txt".into(), "gone.txt".into()], &paths)
            .unwrap();
        assert_eq!(transfer, vec!["f1.txt", "f2.txt", "f3.txt", "f5.txt"]);
        assert_eq!(delete, vec!["f2.txt", "removed_dirty.txt"]);

        // Overlapping omits can exceed max_omits while staying within the 50% finish limit.
        let overlapping_omits: Vec<String> = (0..9)
            .map(|i| format!("f{i}.txt"))
            .chain(["missing_omit.txt".into()])
            .collect();
        assert!(overlapping_omits.len() > local.max_omits);
        let (merged, _) = local.finish(&overlapping_omits, &paths).unwrap();
        assert_eq!(merged.len(), 9);

        // Adding too many distinct omits exceeds half of total files.
        let too_many_omits: Vec<String> = (0..12).map(|i| format!("f{i}.txt")).collect();
        assert!(local.finish(&too_many_omits, &paths).is_none());

        // Reject unsafe delete paths.
        assert!(same_commit_local_delta(&paths, &["../escape".into()], &[], &[]).is_none());
        assert!(
            same_commit_local_delta(&paths, &["f1.txt".into()], &["bad\nname".into()], &[])
                .is_none()
        );
        assert!(
            same_commit_local_delta(&paths, &["f1.txt".into()], &["bad\tname".into()], &[])
                .is_none()
        );

        // Reject when local transfer or delete alone exceeds half of total files.
        let huge: Vec<String> = (0..11).map(|i| format!("f{i}.txt")).collect();
        assert!(same_commit_local_delta(&paths, &[], &[], &huge).is_none());
        let huge_del: Vec<String> = (0..11).map(|i| format!("gone{i}.txt")).collect();
        assert!(same_commit_local_delta(&paths, &huge_del, &[], &[]).is_none());
    }

    #[test]
    fn reconcile_inline_base_transfer_delivers_late_edits_and_rejects_unapplied_deletes() {
        let paths: Vec<String> = (0..20).map(|i| format!("f{i}.txt")).collect();
        let snapshot = |files: Vec<String>,
                        dirty_tracked: Vec<String>,
                        removed: Vec<String>,
                        untracked: Vec<String>| {
            GitSnapshot {
                files,
                dirty: !dirty_tracked.is_empty() || !untracked.is_empty(),
                dirty_tracked,
                dirty_removed_or_replaced: removed,
                untracked,
                unwatched: Vec::new(),
                skipped: Vec::new(),
                commit: "0123456789abcdef0123456789abcdef01234567".into(),
                prefix: String::new(),
                base_scope: Some(PathBuf::from("/repo/.git")),
            }
        };

        // Late edit of a previously clean tracked file and late untracked file are both delivered.
        let mut with_new = paths.clone();
        with_new.push("late.txt".into());
        let late_edit = snapshot(
            with_new,
            vec!["f1.txt".into()],
            vec![],
            vec!["late.txt".into()],
        );
        assert_eq!(
            reconcile_inline_base_transfer(&[], &["f3.txt".into()], &late_edit).unwrap(),
            vec!["f1.txt", "f3.txt", "late.txt"]
        );

        // Restoring a file that directory.sh already removed adds it back to delta_transfer.
        let restored = snapshot(paths.clone(), vec![], vec![], vec![]);
        assert_eq!(
            reconcile_inline_base_transfer(&["f2.txt".into()], &[], &restored).unwrap(),
            vec!["f2.txt"]
        );

        // A late deletion or typechange not already removed during prepare must be rejected.
        let late_delete = snapshot(
            paths.clone(),
            vec!["gone.txt".into()],
            vec!["gone.txt".into()],
            vec![],
        );
        assert!(reconcile_inline_base_transfer(&[], &[], &late_delete).is_none());
        assert_eq!(
            reconcile_inline_base_transfer(&["gone.txt".into()], &[], &late_delete).unwrap(),
            Vec::<String>::new()
        );

        let late_typechange = snapshot(paths, vec!["f2.txt".into()], vec!["f2.txt".into()], vec![]);
        assert!(reconcile_inline_base_transfer(&[], &[], &late_typechange).is_none());
    }

    #[test]
    fn packed_directory_script_round_trips_and_stays_compact() {
        use std::io::Read;

        let blob = packed_directory_script();
        assert!(blob.len() < 3000, "packed base64 length={}", blob.len());
        assert!(
            blob.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=')),
            "packed base64 must contain only standard base64 characters"
        );
        let gzipped = base64::engine::general_purpose::STANDARD
            .decode(blob)
            .unwrap();
        let mut decoded = String::new();
        flate2::read::GzDecoder::new(gzipped.as_slice())
            .read_to_string(&mut decoded)
            .unwrap();
        assert_eq!(decoded, include_str!("worker/directory.sh"));

        let header = "RDIR='~/fleet-work/app'\nISOLATED=1\nDRY=0\nCACHE=0\nMKEY=\nBKEY=\nBCOMMIT=''\nBMAX_OMITS=''\n";
        let packed = directory_prepare_script(header, true);
        assert!(packed.starts_with(header));
        assert!(packed.contains(DIRECTORY_NO_PACK_MARKER));
        assert!(packed.contains("exec sh -c \"$body\""));
        assert!(!packed.contains("eval "));
        assert_eq!(
            directory_prepare_script(header, false),
            format!("{header}{}", include_str!("worker/directory.sh"))
        );
    }

    #[test]
    fn can_cleanup_isolated_matches_cleanup_script_scope() {
        assert!(can_cleanup_isolated("~/fleet-work/app"));
        assert!(can_cleanup_isolated("~/fleet-work/app/"));
        assert!(can_cleanup_isolated("fleet-work/app"));
        assert!(!can_cleanup_isolated("~/build/app"));
        assert!(!can_cleanup_isolated("~/fleet-work/nested/app"));
        assert!(!can_cleanup_isolated("/tmp/fleet-work/app"));
        assert!(!can_cleanup_isolated("~/fleet-work"));
    }

    #[tokio::test]
    async fn is_timeout_detects_wrapped_elapsed_errors_only() {
        let elapsed = tokio::time::timeout(
            std::time::Duration::from_millis(1),
            std::future::pending::<()>(),
        )
        .await
        .context("Command timed out")
        .unwrap_err();
        assert!(is_timeout(&elapsed));
        assert!(!is_timeout(&anyhow::anyhow!("Command timed out")));
    }
}
