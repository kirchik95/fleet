//! Reuse a Git base for an isolated copy of one commit (`--ref`).
//!
//! The copy must be the tree that `git archive COMMIT` gives. So this path only accepts
//! commits whose archive holds the plain bytes of the Git objects. The worker never trusts a
//! base: it compares the contents, names and permissions of every finished copy with the commit.
//! In doubt the caller sends the whole archive.
use super::*;
use std::{collections::BTreeMap, process::Output, time::Duration};

const ATTRIBUTES: &[&str] = &[
    "filter",
    "text",
    "eol",
    "crlf",
    "ident",
    "working-tree-encoding",
    "export-ignore",
    "export-subst",
];
const ENV_PATTERN: &str = ".env[!.]*";
// The worker gets these names in one environment variable.
const MAX_HOLLOW_BYTES: usize = 16 * 1024;
// `git archive` has no list file. Longer lists go in several calls.
const MAX_PATHSPEC_BYTES: usize = 64 * 1024;

// A copy from a base of another commit needs two more SSH calls than the whole archive.
const EXTRA_CALLS: u32 = 2;
// A good local connection. A slower one only makes the base more useful.
const BYTES_PER_MS: u128 = 20_000;
// This many processes on the worker read the files of a copy.
const READERS: usize = 8;

/// rsync decides which files the whole archive sends. Know its rules for simple patterns only.
pub(super) struct Filter(Vec<Pattern>);

struct Pattern {
    parts: Vec<String>,
    anchored: bool,
    directory: bool,
}

impl Filter {
    pub(super) fn new(excludes: &[String]) -> Option<Self> {
        excludes
            .iter()
            .map(|s| Pattern::new(s))
            .collect::<Option<_>>()
            .map(Self)
    }

    /// The caller has already checked the parents of `path`.
    fn excludes(&self, path: &str, directory: bool) -> bool {
        let parts: Vec<_> = path.split('/').collect();
        self.0.iter().any(|p| {
            let n = p.parts.len();
            (directory || !p.directory)
                && (parts.len() == n || parts.len() > n && !p.anchored)
                && p.parts
                    .iter()
                    .zip(&parts[parts.len() - n..])
                    .all(|(pattern, name)| part_matches(pattern, name))
        })
    }
}

impl Pattern {
    fn new(s: &str) -> Option<Self> {
        let anchored = s.starts_with('/');
        let directory = s.ends_with('/');
        let body = s.strip_prefix('/').unwrap_or(s);
        let body = body.strip_suffix('/').unwrap_or(body);
        // rsync reads "- x", "+ x" and "!" as rules. `?`, `[`, `\` and `**` have their own.
        let plain = body == ENV_PATTERN
            || (!body.contains("**")
                && !body.starts_with(['-', '+', '!', '#', ';', ' '])
                && body
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b" ._-/*@%=,~+".contains(&b)));
        let parts: Vec<_> = body.split('/').map(str::to_owned).collect();
        (plain && parts.iter().all(|p| !matches!(p.as_str(), "" | "." | ".."))).then_some(Self {
            parts,
            anchored,
            directory,
        })
    }
}

fn part_matches(pattern: &str, name: &str) -> bool {
    if pattern == ENV_PATTERN {
        return name
            .strip_prefix(".env")
            .is_some_and(|rest| !rest.is_empty() && !rest.starts_with('.'));
    }
    let Some((first, rest)) = pattern.split_once('*') else {
        return pattern == name;
    };
    let Some(mut name) = name.strip_prefix(first) else {
        return false;
    };
    let mut parts: Vec<_> = rest.split('*').collect();
    let last = parts.pop().unwrap_or_default();
    for part in parts {
        let Some(at) = name.find(part) else {
            return false;
        };
        name = &name[at + part.len()..];
    }
    name.ends_with(last)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    File,
    Executable,
    Link,
}

#[derive(PartialEq, Eq)]
struct Entry {
    kind: Kind,
    oid: String,
}

/// The files of one commit that a copy holds, without the excluded ones.
pub(super) struct Tree {
    commit: String,
    time: i64,
    files: BTreeMap<String, Entry>,
    dirs: Vec<String>,
    /// Directories whose files are all excluded. rsync creates them.
    hollow: Vec<String>,
    /// Every `.gitattributes`, also an excluded one.
    attributes: BTreeMap<String, String>,
}

/// Any warning counts as a failure: the answer may be incomplete.
async fn plumbing(
    dir: &Path,
    index: Option<&Path>,
    args: &[&str],
    input: Option<&[u8]>,
) -> Option<Vec<u8>> {
    let mut cmd = Command::new("git");
    // The archive fetches the missing objects of a partial clone in one step.
    cmd.arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_NO_LAZY_FETCH", "1");
    if let Some(index) = index {
        cmd.env("GIT_INDEX_FILE", index);
    }
    let out = capture(cmd, input, 60).await.ok()?;
    (out.status.success() && out.stderr.is_empty()).then_some(out.stdout)
}

async fn hash(dir: &Path, bytes: &[u8]) -> Option<String> {
    let out = plumbing(dir, None, &["hash-object", "--stdin"], Some(bytes)).await?;
    let id = text(&out);
    (id.len() == 40 && valid_commit(&id)).then_some(id)
}

/// The settings of this repository keep the bytes and the modes of an archive as they are.
async fn plain_settings(dir: &Path) -> Option<()> {
    let (names, crlf, umask, replaced) = tokio::join!(
        plumbing(dir, None, &["config", "--list", "--name-only", "-z"], None),
        plumbing(
            dir,
            None,
            &["config", "--default", "false", "--get", "core.autocrlf"],
            None
        ),
        plumbing(
            dir,
            None,
            &["config", "--default", "unset", "--get", "tar.umask"],
            None
        ),
        plumbing(dir, None, &["replace", "-l"], None),
    );
    // `git check-attr` prints the same word for a filter with this name and for no filter.
    let ambiguous = names?
        .split(|&b| b == 0)
        .any(|name| name.starts_with(b"filter.unset.") || name.starts_with(b"filter.unspecified."));
    (!ambiguous
        && text(&crlf?).eq_ignore_ascii_case("false")
        && text(&umask?) == "unset"
        && replaced?.is_empty())
    .then_some(())
}

/// A Mac also merges names that differ only by the composition of a letter, and it has its own
/// table of cases. So this disk compares the names of each directory that has such a letter.
fn disk_keeps_names<'a>(paths: impl Iterator<Item = &'a str>) -> Option<()> {
    let mut dirs: HashMap<&str, BTreeSet<&str>> = HashMap::new();
    for path in paths {
        let mut start = 0;
        for end in path
            .match_indices('/')
            .map(|(at, _)| at)
            .chain([path.len()])
        {
            let parent = &path[..start.max(1) - 1];
            dirs.entry(parent).or_default().insert(&path[start..end]);
            start = end + 1;
        }
    }
    dirs.retain(|_, names| names.iter().any(|name| !name.is_ascii()));
    for names in dirs.values() {
        let work = tempfile::tempdir().ok()?;
        for name in names.iter().filter(|name| !name.is_ascii()) {
            std::fs::File::create_new(work.path().join(name)).ok()?;
        }
        for name in names.iter().filter(|name| name.is_ascii()) {
            let found = work.path().join(name).symlink_metadata();
            found
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
                .then_some(())?;
        }
    }
    Some(())
}

impl Tree {
    pub(super) async fn read(dir: &Path, commit: &str, filter: &Filter) -> Option<Self> {
        let files = ["ls-tree", "-r", "-z", "--full-tree", commit];
        let time = ["rev-list", "--max-count=1", "--timestamp", commit];
        let (raw, time) = tokio::join!(
            plumbing(dir, None, &files, None),
            plumbing(dir, None, &time, None),
        );
        let time = text(&time?).strip_suffix(commit)?.trim().parse().ok()?;
        let raw = raw?;
        let raw = std::str::from_utf8(&raw).ok()?;
        let tree = Self::parse(commit, time, raw, filter)?;
        if !raw.is_ascii() {
            // The excluded names too: unpacking the archive merges them with the others.
            let rows = raw.split_terminator('\0');
            disk_keeps_names(rows.filter_map(|row| Some(row.split_once('\t')?.1)))?;
        }
        Some(tree)
    }

    fn parse(commit: &str, time: i64, raw: &str, filter: &Filter) -> Option<Self> {
        let mut files = BTreeMap::new();
        let mut attributes = BTreeMap::new();
        let mut dirs: BTreeMap<&str, bool> = BTreeMap::new();
        let mut hollow = BTreeSet::new();
        // A Mac merges names that differ only by case. The archive then loses a file, or an
        // excluded file moves to a directory that is not excluded.
        let (mut parents, mut folded) = (HashSet::new(), HashSet::new());
        for row in raw.split_terminator('\0') {
            let (entry, path) = row.split_once('\t')?;
            let (mode, oid) = entry.split_once(" blob ")?;
            let kind = match mode {
                "100644" => Kind::File,
                "100755" => Kind::Executable,
                "120000" => Kind::Link,
                _ => return None,
            };
            // The worker scripts read names by line. A tar on macOS reads `._x` as metadata of `x`.
            if oid.len() != 40
                || !valid_commit(oid)
                || path.contains(|c: char| c.is_control())
                || path
                    .split('/')
                    .any(|p| matches!(p, "" | "." | "..") || p.starts_with("._"))
            {
                return None;
            }
            if path == ".gitattributes" || path.ends_with("/.gitattributes") {
                attributes.insert(path.to_owned(), oid.to_owned());
            }
            for (at, _) in path.match_indices('/') {
                if parents.insert(&path[..at]) {
                    folded.insert(path[..at].to_lowercase()).then_some(())?;
                }
            }
            folded.insert(path.to_lowercase()).then_some(())?;
            let mut kept = true;
            for (at, _) in path.match_indices('/') {
                let parent = &path[..at];
                let known = dirs.get(parent).copied();
                kept = known.unwrap_or_else(|| kept && !filter.excludes(parent, true));
                if known.is_none() {
                    dirs.insert(parent, kept);
                    if kept {
                        hollow.insert(parent);
                    }
                }
                if !kept {
                    break;
                }
            }
            if !kept || filter.excludes(path, false) {
                continue;
            }
            for (at, _) in path.match_indices('/') {
                hollow.remove(&path[..at]);
            }
            let oid = oid.to_owned();
            files.insert(path.to_owned(), Entry { kind, oid });
        }
        let dirs = dirs.into_iter().filter(|(_, kept)| *kept);
        Some(Self {
            commit: commit.to_owned(),
            time,
            files,
            dirs: dirs.map(|(dir, _)| dir.to_owned()).collect(),
            hollow: hollow.into_iter().map(str::to_owned).collect(),
            attributes,
        })
    }

    /// `git archive` writes the plain bytes of every file and leaves none out. It reads
    /// the attributes from the commit, `.git/info/attributes` and the global files.
    async fn has_plain_attributes(&self, dir: &Path) -> Option<()> {
        let work = tempfile::tempdir().ok()?;
        let index = work.path().join("index");
        let args = [
            "-c",
            "core.splitIndex=false",
            "-c",
            "index.sparse=false",
            "-c",
            "core.fsmonitor=false",
            "read-tree",
            "--no-sparse-checkout",
            &self.commit,
        ];
        plumbing(dir, Some(&index), &args, None).await?;
        let mut paths: Vec<_> = self.files.keys().cloned().collect();
        // A directory can have `export-ignore` too.
        paths.extend(self.dirs.iter().map(|dir| format!("{dir}/")));
        let mut cmd = Command::new("git");
        cmd.arg("-C")
            .arg(dir)
            .args(["check-attr", "--cached"])
            .env("GIT_INDEX_FILE", &index);
        attributes_unset(cmd, &paths, ATTRIBUTES)
            .await
            .then_some(())
    }

    /// What `fl_contents` in worker/base_commit.sh reads from a copy with these files.
    async fn contents(&self, dir: &Path) -> Option<String> {
        let ids = |link: bool| {
            let files = self.files.values();
            files
                .filter(move |e| (e.kind == Kind::Link) == link)
                .map(|e| e.oid.as_str())
        };
        let mut groups = vec![String::new(); READERS];
        // awk counts lines from 1.
        for (n, id) in ids(false).enumerate() {
            groups[(n + 1) % READERS].push_str(&format!("{id}\n"));
        }
        let work = tempfile::tempdir().ok()?;
        let mut names = String::new();
        for (n, group) in groups.iter().enumerate() {
            let file = work.path().join(n.to_string());
            std::fs::write(&file, group).ok()?;
            names.push_str(&format!("{}\n", file.to_str()?));
        }
        let args = ["hash-object", "--no-filters", "--stdin-paths"];
        let hashes = plumbing(dir, None, &args, Some(names.as_bytes()));
        let wanted: Vec<_> = ids(true).collect::<BTreeSet<_>>().into_iter().collect();
        let links = async {
            if wanted.is_empty() {
                return Some(HashMap::new());
            }
            let input = format!("{}\n", wanted.join("\n"));
            let args = ["cat-file", "--batch"];
            parse_blobs(
                &plumbing(dir, None, &args, Some(input.as_bytes())).await?,
                &wanted,
            )
        };
        let (hashes, links) = tokio::join!(hashes, links);
        let mut out = String::new();
        for (n, hash) in text(&hashes?).lines().enumerate() {
            out.push_str(&format!("{n} {hash}\n"));
        }
        let links = links?;
        for id in ids(true) {
            // One line of `readlink`.
            out.push_str(std::str::from_utf8(links.get(id)?).ok()?);
        }
        Some(out)
    }

    /// The paths to send and the paths to remove from a copy of `base`.
    fn changes(&self, base: &Tree, omits: &[String]) -> Option<(Vec<String>, Vec<String>)> {
        let omits: HashSet<_> = omits.iter().map(String::as_str).collect();
        let (mut send, mut delete) = (Vec::new(), Vec::new());
        for (path, new) in &self.files {
            let old = base
                .files
                .get(path)
                .filter(|_| !omits.contains(path.as_str()));
            if old == Some(new) {
                continue;
            }
            if old.is_some_and(|old| (old.kind == Kind::Link) != (new.kind == Kind::Link)) {
                delete.push(path.clone());
            }
            send.push(path.clone());
        }
        delete.extend(
            base.files
                .keys()
                .filter(|p| !self.files.contains_key(*p) && !omits.contains(p.as_str()))
                .cloned(),
        );
        // rsync also created the directories that held only excluded files.
        let dirs: HashSet<_> = self.dirs.iter().collect();
        delete.extend(base.hollow.iter().filter(|d| !dirs.contains(d)).cloned());
        (send.len() * 2 <= self.files.len() && delete.len() * 2 <= self.files.len())
            .then_some((send, delete))
    }

    /// Does it take longer to send the files that a base already has than to make more SSH
    /// calls? `send` lists the other files, `call` is the time of one call.
    async fn outweighs(&self, dir: &Path, send: &[String], call: Duration) -> bool {
        let limit = (call * EXTRA_CALLS).as_millis() * BYTES_PER_MS;
        if limit == 0 {
            return true;
        }
        let send: HashSet<_> = send.iter().collect();
        let kept = self.files.iter().filter(|(path, _)| !send.contains(path));
        let ids: String = kept.map(|(_, e)| format!("{}\n", e.oid)).collect();
        let args = ["cat-file", "--batch-check=%(objectsize)"];
        let Some(sizes) = plumbing(dir, None, &args, Some(ids.as_bytes())).await else {
            return false;
        };
        // A partial clone does not know the size of a missing file.
        let sizes = text(&sizes);
        let sizes = sizes.lines().filter_map(|s| s.parse::<u128>().ok());
        sizes.sum::<u128>() > limit
    }
}

/// The answer of `git cat-file --batch`, each link target with the newline of `readlink`.
fn parse_blobs(mut raw: &[u8], wanted: &[&str]) -> Option<HashMap<String, Vec<u8>>> {
    let mut blobs = HashMap::new();
    for oid in wanted {
        let end = raw.iter().position(|&b| b == b'\n')?;
        let size = std::str::from_utf8(&raw[..end]).ok()?;
        let size: usize = size
            .strip_prefix(oid)?
            .strip_prefix(" blob ")?
            .parse()
            .ok()?;
        let body = raw.get(end + 1..end + 2 + size)?;
        if body.last() != Some(&b'\n') || body[..size].iter().any(u8::is_ascii_control) {
            return None;
        }
        blobs.insert((*oid).to_owned(), body.to_vec());
        raw = &raw[end + 2 + size..];
    }
    raw.is_empty().then_some(blobs)
}

/// Unpacking an archive here gives these permissions to files, programs and directories.
fn archive_modes() -> Option<[u32; 3]> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
    let dir = tempfile::tempdir().ok()?;
    let probe = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o777)
        .open(dir.path().join("probe"))
        .ok()?;
    let meta = probe.metadata().ok()?;
    // Git leaves the write bit of others out. Only root keeps the modes of the archive.
    let mask = match meta.uid() {
        0 => 0o775,
        _ => 0o775 & meta.permissions().mode(),
    };
    (mask & 0o700 == 0o700).then_some([0o664 & mask, mask, mask])
}

/// Tests set the time of a call: it must not depend on the load of the computer.
fn call_time(measured: Duration) -> Duration {
    std::env::var("FLEET_REF_CALL_MS")
        .ok()
        .and_then(|s| s.parse().ok())
        .map_or(measured, Duration::from_millis)
}

/// Every name in `dir` except directories. A Mac can merge two names of the archive.
fn unpacked(dir: &Path, prefix: &str, found: &mut Vec<String>) -> Option<()> {
    for entry in std::fs::read_dir(dir).ok()? {
        let entry = entry.ok()?;
        let path = format!("{prefix}{}", entry.file_name().to_str()?);
        if entry.file_type().ok()?.is_dir() {
            unpacked(&entry.path(), &format!("{path}/"), found)?;
        } else {
            found.push(path);
        }
    }
    Some(())
}

/// Values that worker/base_commit.sh compares the copy with.
struct Check {
    own: String,
    shared: String,
    settings: String,
}

pub(super) struct Reuse<'a> {
    filter: Filter,
    excludes: &'a [String],
    tree: Tree,
    check: Check,
}

impl<'a> Reuse<'a> {
    /// `None` when only a whole archive is known to be right.
    pub(super) async fn new(dir: &Path, commit: &str, excludes: &'a [String]) -> Option<Self> {
        // An archive of a subdirectory reads other attributes and names.
        if commit.len() != 40 || !dir.join(".git").exists() {
            return None;
        }
        let filter = Filter::new(excludes)?;
        let (meta, settings, tree) = tokio::join!(
            read_git_meta(dir),
            plain_settings(dir),
            Tree::read(dir, commit, &filter),
        );
        settings?;
        let tree = tree?;
        let (Some(""), Some(scope)) = (meta.0.as_deref(), meta.1) else {
            return None;
        };
        let hollow = tree.hollow.join("\n");
        if tree.files.len() < BASE_MIN_FILES || hollow.len() > MAX_HOLLOW_BYTES {
            return None;
        }
        let time = chrono::DateTime::from_timestamp(tree.time, 0)
            .filter(|_| (1..253_402_300_800).contains(&tree.time))?
            .format("%Y%m%d%H%M.%S");
        let [file, program, directory] = archive_modes()?;
        let mut names: Vec<_> = tree
            .files
            .iter()
            .map(|(path, e)| match e.kind {
                Kind::File => format!("{:x} ./{path}\n", 0o100000 | file),
                Kind::Executable => format!("{:x} ./{path}\n", 0o100000 | program),
                Kind::Link => format!("a1ff ./{path}\n"),
            })
            .chain(
                tree.dirs
                    .iter()
                    .map(|dir| format!("{:x} ./{dir}\n", 0o040000 | directory)),
            )
            .collect();
        names.sort_unstable();
        let names = names.concat();
        let contents = async { hash(dir, tree.contents(dir).await?.as_bytes()).await };
        let (names, contents, plain) = tokio::join!(
            hash(dir, names.as_bytes()),
            contents,
            tree.has_plain_attributes(dir),
        );
        plain?;
        let own = base_key("base-v4-ref", &scope, excludes);
        let settings = format!(
            "export BOWN={own} BNAMES={} BPROOF={} BREADERS={READERS} BFILE={file:o} BEXEC={program:o} BDIR={directory:o} BTIME={time} BHOLLOW={}\n",
            names?,
            contents?,
            quote(&hollow),
        );
        Some(Self {
            check: Check {
                own,
                shared: base_key("base-v4", &scope, excludes),
                settings,
            },
            filter,
            excludes,
            tree,
        })
    }

    fn request(&self, apply: bool) -> BaseRequest<'_> {
        BaseRequest {
            key: &self.check.own,
            inline: apply.then_some(InlineBaseApply {
                commit: &self.tree.commit,
                max_omits: 0,
                delete: &[],
                clean: false,
            }),
            reference: Some(self),
        }
    }

    /// The additions to directory.sh: choose a base before it, check the copy after it.
    pub(super) fn directory_script(&self) -> (String, String) {
        let header = format!("{}export BALT={}\n", self.check.settings, self.check.shared);
        let body = format!(
            "{}{}{}{}",
            include_str!("../worker/base_commit.sh"),
            r#"if fl_ready; then fl_choose; else BKEY=; echo FLEET_REF=unsupported; fi
printf 'FLEET_BASE_KEY=%s\nFLEET_BASE_SEEN=%s\n' "$BKEY" "$(fl_current "$BOWN")"
"#,
            include_str!("../worker/directory.sh"),
            r#"
if [ "$bapplied" = 1 ]; then
  if fl_finish; then echo FLEET_REF=exact; else echo FLEET_REF=differs; fi
elif [ -L "$RDIR" ] || [ -n "$(ls -A "$RDIR")" ]; then
  # Somebody else uses the directory, so the base could not take its place.
  echo FLEET_REF=differs
fi
"#,
        );
        (header, body)
    }

    fn header(&self, remote: &str, key: &str, generation: &str) -> String {
        format!(
            "{}RDIR={} BKEY={key} BGEN={generation} BCOMMIT={}\n{}",
            self.check.settings,
            quote(remote),
            self.tree.commit,
            include_str!("../worker/base_commit.sh")
        )
    }

    /// Save the finished copy as the next own base.
    fn seed(&self, seen: &str) -> Result<String> {
        Ok(format!(
            "BKEY={} BSEEN={} BGEN=g-{}-{}\nif fl_claim; then\nprintf %s {} | (\n{}\n)\nfl_release\nfi\n",
            self.check.own,
            quote(seen),
            &self.tree.commit[..12],
            nonce(2)?,
            // A copy of a commit has no local files to leave out.
            quote(LIST_END),
            include_str!("../worker/base_seed.sh"),
        ))
    }
}

enum Applied {
    Yes(Option<String>),
    /// The base does not fit. The directory is as it was.
    No,
    /// The same, but the base must stay: it holds a newer commit, or the project is so small
    /// that the archive is faster.
    Keep,
    /// Another launch replaced the base after this one read its commit.
    Moved,
    /// The copy is wrong. Something else can still write to it, or the directory belongs to
    /// somebody else now. So Fleet starts over in a new one and leaves this one to `fleet gc`.
    Wrong,
    /// The state of the directory is unknown.
    Broken,
}

/// What the worker says about the directory of the job.
enum Answer {
    Exact,
    /// The copy is wrong, or the directory was not empty.
    Differs,
    /// The files of the base are there.
    Ready,
    /// The base is no longer the current one. The directory is as it was.
    Moved,
    /// The worker may still be working in this directory.
    Unknown,
}

impl CopyPlan {
    async fn push_commit(
        &self,
        c: &mut Client<'_>,
        h: &HostConfig,
        source: &Path,
        remote: &str,
        reuse: &Reuse<'_>,
        flags: &[&str],
    ) -> Result<Output> {
        let mut cmd = rsync(c, h, Direction::Push).await?;
        cmd.args(flags);
        for exclude in reuse.excludes {
            cmd.arg("--exclude").arg(exclude);
        }
        cmd.arg(format!("{}/", source.display())).arg(format!(
            "{}:{}/",
            h.ssh,
            remote.strip_prefix("~/").unwrap_or(remote)
        ));
        self.check_destination(c, h)?;
        copy(c, h, cmd, None).await
    }

    /// Clone a base of another commit and send only the files that differ.
    async fn apply_commit(
        &self,
        c: &mut Client<'_>,
        h: &HostConfig,
        reuse: &Reuse<'_>,
        remote: &str,
        prepared: &Prepared,
        seen: &str,
    ) -> Result<Applied> {
        let tree = &reuse.tree;
        let (absolute, key) = (&prepared.absolute, &prepared.reference.key);
        let Some(base) = &prepared.base else {
            return Ok(Applied::No);
        };
        let Some(old) = Tree::read(&self.local, &base.commit, &reuse.filter).await else {
            return Ok(Applied::No);
        };
        if old.attributes != tree.attributes
            && old.has_plain_attributes(&self.local).await.is_none()
        {
            return Ok(Applied::No);
        }
        let own = *key == reuse.check.own;
        let Some((send, delete)) = tree.changes(&old, &base.omits) else {
            // Do not let one launch of an old commit take the base from the current ones.
            return Ok(if own && tree.time < old.time {
                Applied::Keep
            } else {
                Applied::No
            });
        };
        if !tree
            .outweighs(&self.local, &send, prepared.reference.call)
            .await
        {
            return Ok(Applied::Keep);
        }
        let unpack = async {
            let staging = tempfile::tempdir().ok()?;
            for paths in chunks(&send) {
                project::unpack(&self.local, &tree.commit, &paths, staging.path())
                    .await
                    .ok()?;
            }
            let mut found = Vec::new();
            unpacked(staging.path(), "", &mut found)?;
            found.sort_unstable();
            (found == send).then_some(staging)
        };
        let Some(staging) = unpack.await else {
            return Ok(Applied::No);
        };
        let newer = tree.time > old.time || (!own && tree.time == old.time);
        // The answer comes last. A client that loses the connection earlier starts over in a new
        // directory, so no job can change these files while the next base takes them.
        let seed = match newer && send.len() + delete.len() >= BASE_REFRESH_DELTA {
            true => reuse.seed(seen)?,
            false => String::new(),
        };
        let finish = format!(
            "if fl_finish; then\n{seed}echo FLEET_REF=exact\nelse echo FLEET_REF=differs; fi\n"
        );
        let header = reuse.header(absolute, key, &base.generation);
        // base_apply.sh exits with 2 before it touches the directory of the job. Remove the
        // directory only if it is still empty.
        let mut script = format!(
            "{header}(\n{}\n)\n{}",
            include_str!("../worker/base_apply.sh"),
            r#"code=$?
if [ "$code" != 0 ]; then
  cat >/dev/null
  rmdir "$RDIR" 2>/dev/null
  [ "$code" = 2 ] || echo FLEET_REF=differs
  exit "$code"
fi
"#,
        );
        if send.is_empty() {
            script.push_str(&finish);
        }
        let mut input = newline_list(&delete);
        input.extend(LIST_END.as_bytes());
        match self.ask(c, h, &script, Some(&input), 120).await? {
            Answer::Ready if !send.is_empty() => {}
            Answer::Exact => return Ok(Applied::Yes(None)),
            Answer::Differs => return Ok(Applied::Wrong),
            Answer::Moved => return Ok(Applied::Moved),
            Answer::Ready | Answer::Unknown => return Ok(Applied::Broken),
        }
        // The files in the base can have the size and the time of the new ones.
        let sent = self
            .push_commit(c, h, staging.path(), remote, reuse, &["--stats", "-I"])
            .await?;
        // Some files did not fit into the copy of a damaged base. The worker decides.
        let stdout = match sent.status.code() {
            Some(23) => String::new(),
            _ => rsync_output(c, sent)?,
        };
        let script = format!("{header}{finish}");
        Ok(match self.ask(c, h, &script, None, 240).await? {
            Answer::Exact => Applied::Yes(Some(stdout)),
            Answer::Differs => Applied::Wrong,
            _ => Applied::Broken,
        })
    }

    async fn ask(
        &self,
        c: &mut Client<'_>,
        h: &HostConfig,
        script: &str,
        input: Option<&[u8]>,
        seconds: u64,
    ) -> Result<Answer> {
        self.check_destination(c, h)?;
        let out = match capture(c.ssh(h, script)?, input, seconds).await {
            Ok(out) => out,
            Err(err) if is_timeout(&err) => return Ok(Answer::Unknown),
            Err(err) => return Err(err),
        };
        let answer = text(&out.stdout);
        let says = |line| answer.lines().any(|s| s == line);
        Ok(match out.status.code() {
            _ if says("FLEET_REF=exact") => Answer::Exact,
            _ if says("FLEET_REF=differs") => Answer::Differs,
            Some(0) => Answer::Ready,
            Some(2) => Answer::Moved,
            _ => Answer::Unknown,
        })
    }

    pub(super) async fn send_commit(
        &self,
        c: &mut Client<'_>,
        h: &HostConfig,
        start: Instant,
        remote: String,
        reuse: &Reuse<'_>,
        mode: BaseMode,
    ) -> Result<SendAttempt> {
        let apply = mode == BaseMode::Inline;
        let retry = |mode| {
            Ok(SendAttempt::Retry {
                mode,
                previous_remote: remote.clone(),
            })
        };
        let started = Instant::now();
        let mut prepared = match self
            .prepare(c, h, &remote, false, None, Some(reuse.request(apply)))
            .await
        {
            Ok(prepared) => prepared,
            Err(err) if apply && is_timeout(&err) => return retry(BaseMode::Disabled),
            Err(err) => return Err(err),
        };
        prepared.reference.call = call_time(started.elapsed());
        let absolute = &prepared.absolute;
        let verdict = prepared.reference.verdict.as_deref();
        let seen = &prepared.reference.seen;
        let inline = verdict == Some("exact");
        let mut stdout = None;
        let mut used_base = inline;
        let mut seed = verdict != Some("unsupported");
        if verdict == Some("differs") {
            ensure!(apply, "Another program uses the new directory {absolute}");
            return retry(BaseMode::Replace);
        }
        if apply && !inline {
            match self
                .apply_commit(c, h, reuse, &remote, &prepared, seen)
                .await?
            {
                Applied::Yes(output) => {
                    stdout = output;
                    used_base = true;
                }
                Applied::No => {}
                Applied::Keep => seed = false,
                Applied::Wrong => return retry(BaseMode::Replace),
                Applied::Moved => return retry(BaseMode::Inline),
                Applied::Broken => return retry(BaseMode::Disabled),
            }
        }
        if !used_base {
            let staging = tempfile::tempdir()?;
            project::unpack(&self.local, &reuse.tree.commit, &[], staging.path()).await?;
            let out = self
                .push_commit(c, h, staging.path(), &remote, reuse, &["--stats"])
                .await?;
            stdout = Some(rsync_output(c, out)?);
            if seed {
                let script = format!(
                    "{}fl_same || exit 0\n{}",
                    reuse.header(absolute, &reuse.check.own, "g-"),
                    reuse.seed(seen)?
                );
                self.check_destination(c, h)?;
                let _ = capture(c.ssh(h, &script)?, None, 120).await;
            }
        }
        let (transferred_bytes, stats) = transfer_stats(stdout.as_deref());
        let mut data = json!({"ok":true,"host":h.name,"local":self.local,"remote":absolute,
            "mode":"ref","isolated":true,"duration_s":start.elapsed().as_secs_f64(),"dry_run":false,
            "stats":stats,"pruned":0,"commit":reuse.tree.commit,"dirty":false,
            "ref_sha":reuse.tree.commit});
        if used_base {
            data["base_hit"] = true.into();
        }
        if inline {
            data["base_applied_in_prepare"] = true.into();
        }
        Ok(SendAttempt::Done(SentCopy {
            data,
            unverified_paths: false,
            transferred_bytes,
        }))
    }
}

fn chunks(paths: &[String]) -> Vec<Vec<&str>> {
    let mut out: Vec<Vec<&str>> = Vec::new();
    let mut size = MAX_PATHSPEC_BYTES;
    for path in paths {
        size += path.len() + 1;
        if size > MAX_PATHSPEC_BYTES {
            out.push(Vec::new());
            size = path.len() + 1;
        }
        out.last_mut()
            .expect("the first path opens a group")
            .push(path);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_time_limit_ends_the_ssh_of_a_ref_copy() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let project = root.join("project");
        std::fs::create_dir(&project).unwrap();
        let program = |name: &str, script: &str| {
            let path = root.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
            path
        };
        let ssh = program(
            "ssh",
            "echo 'No ControlPath specified for \"-O\"' >&2; exit 255",
        );
        let rsync = program(
            "rsync",
            "[ \"$1\" = --version ] && exit; sleep 300 & echo $! > \"$(dirname \"$0\")/pid\"; wait",
        );
        let catalog = root.join("hosts.json");
        std::fs::write(&catalog, r#"[{"name":"w1","ssh":"w1"}]"#).unwrap();
        let monitor = fleet_core::monitor::Monitor::read_only(catalog, ssh.clone(), None);
        let mut words = vec!["fleet".to_owned()];
        for (option, path) in [("--ssh", &ssh), ("--rsync-bin", &rsync)] {
            words.extend([option.to_owned(), path.to_str().unwrap().to_owned()]);
        }
        words.extend(["sync", ".", "w1"].map(str::to_owned));
        let words = crate::args::command().try_get_matches_from(words).unwrap();
        let mut c = Client {
            mode: crate::Mode::Fleet,
            monitor: &monitor,
            a: words.subcommand().unwrap().1,
            json: true,
            stage: "validate",
            code: 1,
            extra: json!({}),
        };
        let host = c.host("w1").unwrap();
        let plan = CopyPlan {
            pinned: Default::default(),
            tracked: false,
            local: project.clone(),
            remote: String::new(),
            git: false,
            reference: "HEAD".into(),
            isolated: true,
            include_env: false,
            excludes: vec![],
            delete: false,
            no_defaults: false,
            cache: true,
        };
        let filter = Filter::new(&[]).unwrap();
        let reuse = Reuse {
            tree: Tree::parse(&"0".repeat(40), 1, "", &filter).unwrap(),
            filter,
            excludes: &[],
            check: Check {
                own: String::new(),
                shared: String::new(),
                settings: String::new(),
            },
        };
        let copy = plan.push_commit(&mut c, &host, &project, "~/x", &reuse, &[]);
        let done = tokio::time::timeout(Duration::from_secs(12), copy).await;
        let pid = std::fs::read_to_string(root.join("pid")).unwrap();
        let pid = pid.trim().parse::<i32>().unwrap();
        // SAFETY: the fake rsync started this process.
        let alive = || unsafe { libc::kill(pid, 0) } == 0;
        // The system needs a moment to reap a process that has ended.
        for _ in 0..30 {
            if alive() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
        let alive = alive();
        if alive {
            // SAFETY: as above.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        assert!(is_timeout(&done.expect("no time limit").unwrap_err()));
        assert!(!alive);
    }

    /// Fleet must know which files the rsync of this computer sends.
    #[test]
    fn filter_matches_rsync() {
        const PATHS: &[&str] = &[
            ".env",
            ".env.local",
            ".envrc",
            ".env-x/file",
            "a.pem",
            "a/b.pem",
            "a/b",
            "a/b/no",
            "a/bc/d",
            "b/a/b",
            "b/a/c",
            "build/x",
            "x/build/y",
            "x/build.txt",
            "docs/a.md",
            "docs/deep/b.md",
            "deep/docs/c.md",
            "a b/c d",
            "x.key/inside",
            "keys/only.key",
            "-n/x",
            "é/ü.txt",
            "a/x-y-z",
            "a/xyz",
            "log",
            "x/log/y",
            "x/log",
            "node_modules/m/a",
            "x/node_modules/m/a",
            "node_modules.txt",
            "a/a/a/a",
            "a/a/b/a",
            "star*x",
            "starx",
            ".hidden/x",
            "x/.hidden",
        ];
        const EXCLUDES: &[&str] = &[
            "build/",
            "/build",
            "/build/",
            "log",
            "log/",
            "/log",
            "docs/*.md",
            "/docs/*.md",
            "docs/deep",
            "*.md",
            "a/b",
            "/a/b",
            "a/b/",
            "a/*/a",
            "*/b",
            "a/x*z",
            "x*",
            "*x",
            "*",
            "/*/a",
            ".hidden",
            "node_modules/",
            "node_modules",
            "a b/",
            "a b/c d",
            "*.txt",
            "/a/a/",
            "a/a",
            "é",
            "star*x",
            "**/a",
            "a/**",
            "?og",
            "[ab]",
            "- a",
            "+ a",
            "!",
            "",
            "/",
            "a//b",
            "./a",
            "a/***",
            "\\a",
        ];
        let always = [
            ".git",
            ".env",
            ".env.*",
            ENV_PATTERN,
            "*.pem",
            "*.key",
            "*.p12",
        ];
        let work = tempfile::tempdir().unwrap();
        let source = work.path().join("source");
        let mut raw = String::new();
        // `a/b` and `log` are files in some projects and directories in others.
        for (n, group) in [0, 1].into_iter().enumerate() {
            let root = source.join(n.to_string());
            for path in PATHS {
                let taken = PATHS.iter().any(|p| p.starts_with(&format!("{path}/")));
                if taken && group == 0
                    || !taken && group == 1 && matches!(*path, "a/b/no" | "x/log/y")
                {
                    continue;
                }
                let file = root.join(path);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(&file, "").unwrap();
            }
        }
        let zero = "0".repeat(40);
        let mut checked = 0;
        for root in [source.join("0"), source.join("1")] {
            let mut paths = Vec::new();
            unpacked(&root, "", &mut paths).unwrap();
            paths.sort();
            raw.clear();
            for path in &paths {
                raw.push_str(&format!("100644 blob {zero}\t{path}\0"));
            }
            for (i, first) in EXCLUDES.iter().enumerate() {
                for second in EXCLUDES.iter().skip(i).step_by(17) {
                    let excludes: Vec<_> = always
                        .iter()
                        .chain([first, second])
                        .map(|s| (*s).to_owned())
                        .collect();
                    let Some(filter) = Filter::new(&excludes) else {
                        continue;
                    };
                    let dest = work.path().join("dest");
                    let _ = std::fs::remove_dir_all(&dest);
                    let mut cmd = std::process::Command::new("rsync");
                    cmd.arg("-a");
                    for exclude in &excludes {
                        cmd.arg("--exclude").arg(exclude);
                    }
                    cmd.arg(format!("{}/", root.display()))
                        .arg(format!("{}/", dest.display()));
                    assert!(cmd.status().unwrap().success());
                    let mut sent = Vec::new();
                    unpacked(&dest, "", &mut sent).unwrap();
                    sent.sort();
                    let tree = Tree::parse(&zero, 1, &raw, &filter).unwrap();
                    let kept: Vec<_> = tree.files.keys().cloned().collect();
                    assert_eq!(kept, sent, "{first:?} {second:?}");
                    for dir in tree.dirs.iter() {
                        assert!(dest.join(dir).is_dir(), "{first:?} {second:?} {dir}");
                        let empty = std::fs::read_dir(dest.join(dir)).unwrap().next().is_none();
                        assert!(!empty || tree.hollow.contains(dir), "{first:?} {dir}");
                    }
                    checked += 1;
                }
            }
        }
        assert!(checked > 80, "{checked}");
    }
}
