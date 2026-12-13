//! Use one transfer plan for previews, standalone sync and tracked commands.
mod artifacts;
use crate::{
    args,
    client::*,
    project::{self, git, git_output},
};
use anyhow::{Context, Result, bail, ensure};
pub use artifacts::pull;
use fleet_core::{HostConfig, HostState, hosts_config::validate_ssh_target, monitor::Query};
use globset::{Glob, GlobSet, GlobSetBuilder};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::Instant;
use tokio::process::Command;

pub(crate) fn hex(bytes: impl AsRef<[u8]>) -> String {
    bytes.as_ref().iter().map(|b| format!("{b:02x}")).collect()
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
fn rsync(c: &Client<'_>, h: &HostConfig) -> Result<Command> {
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
    let mut cmd = Command::new(c.rsync());
    cmd.args([
        "-az",
        "-e",
        &format!("{ssh} -o BatchMode=yes -o ConnectTimeout=5"),
    ]);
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

fn patterns(list: &[String]) -> Result<GlobSet> {
    let mut builder = GlobSetBuilder::new();
    for s in list {
        let pat = s.trim_end_matches('/');
        if pat.is_empty() {
            continue;
        }
        let clean = pat.trim_start_matches('/');
        builder.add(Glob::new(clean)?);
        if !pat.starts_with('/') {
            builder.add(Glob::new(&format!("**/{clean}"))?);
        }
    }
    Ok(builder.build()?)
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

struct Prepared {
    absolute: String,
    exists: bool,
    index_sha: Option<String>,
}

async fn files(dir: &Path, exclude: &GlobSet) -> Result<(Vec<String>, bool)> {
    let raw = git_output(
        dir,
        &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ],
    )
    .await?;
    ensure!(raw.status.success(), "--git requires a repository");
    let mut files = vec![];
    for s in std::str::from_utf8(&raw.stdout)?
        .split('\0')
        .filter(|s| !s.is_empty())
    {
        let path = Path::new(s);
        if excluded(path, exclude) {
            continue;
        }
        ensure!(
            path.components()
                .all(|p| matches!(p, std::path::Component::Normal(_))),
            "Unsafe git path"
        );
        if let Ok(meta) = dir.join(path).symlink_metadata()
            && (meta.is_file() || meta.is_symlink())
        {
            files.push(s.into())
        }
    }
    let status = git_output(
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
    )
    .await?;
    ensure!(status.status.success(), "Cannot read repository status");
    let dirty = std::str::from_utf8(&status.stdout)?
        .split('\0')
        .filter_map(|line| line.get(3..))
        .any(|p| !excluded(Path::new(p), exclude));
    Ok((files, dirty))
}

impl CopyPlan {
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
    async fn prepare(
        &self,
        c: &Client<'_>,
        h: &HostConfig,
        remote: &str,
        dry: bool,
        index: Option<&PathIndex>,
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
        let script = format!(
            "RDIR={}\nISOLATED={}\nDRY={}\nCACHE={}\nMKEY={}\n{}",
            quote(remote),
            u8::from(self.isolated),
            u8::from(dry),
            u8::from(self.cache),
            index.map_or("", |i| i.key.as_str()),
            include_str!("worker/directory.sh")
        );
        let response = checked(c.remote(h, &script, 10).await?)?;
        let exists = response.lines().any(|s| s == "EXISTS");
        let absolute = response
            .lines()
            .find_map(|s| s.strip_prefix("FLEET_RDIR="))
            .context("Missing worker path")?;
        ensure!(
            absolute.starts_with('/'),
            "Expected an absolute worker directory"
        );
        let index_sha = response
            .lines()
            .find_map(|s| s.strip_prefix("FLEET_INDEX="))
            .map(str::to_owned);
        Ok(Prepared {
            absolute: absolute.into(),
            exists,
            index_sha,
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

    pub async fn send(&self, c: &mut Client<'_>, h: &HostConfig) -> Result<Value> {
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
        let staging = tempfile::tempdir()?;
        let mut commit = String::new();
        let mut dirty = false;
        let mut paths = Vec::new();
        let (source, mode) = if !self.reference.is_empty() {
            commit = project::archive(&self.local, &self.reference, staging.path()).await?;
            (staging.path(), "ref")
        } else if self.git {
            (paths, dirty) = files(&self.local, &patterns(&excludes)?).await?;
            commit = git(&self.local, &["rev-parse", "--verify", "HEAD"])
                .await
                .unwrap_or_default();
            (self.local.as_path(), "git")
        } else {
            (self.local.as_path(), "rsync")
        };
        let mut cmd = rsync(c, h)?;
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
            cmd.args(["--dry-run", "--out-format=%n"]);
        }
        let index = (!dry && self.git && !self.isolated)
            .then(|| PathIndex::new(&self.local, &remote, &paths));
        let Prepared {
            absolute,
            exists,
            index_sha,
        } = self.prepare(c, h, &remote, dry, index.as_ref()).await?;
        let empty = tempfile::tempdir()?;
        let dest = if dry && !exists {
            format!("{}/", empty.path().display())
        } else {
            format!(
                "{}:{}/",
                h.ssh,
                remote.strip_prefix("~/").unwrap_or(&remote)
            )
        };
        cmd.arg(format!("{}/", source.display())).arg(dest);
        let r = capture(cmd, input.as_deref(), 3600).await?;
        if !r.status.success() {
            c.extra["rsync_exit"] = r.status.code().into();
            bail!("rsync failed: {}", text(&r.stderr));
        }
        // A matching list skips the prune call. Rsync still runs its normal file checks.
        let pruned =
            if let Some(index) = index.as_ref().filter(|i| !i.matches(index_sha.as_deref())) {
                self.prune(c, h, &remote, index).await?
            } else {
                0
            };
        let stdout = String::from_utf8_lossy(&r.stdout);
        let stats = stdout
            .lines()
            .filter(|s| {
                s.contains("files transferred:") || s.contains("Total transferred file size:")
            })
            .collect::<Vec<_>>()
            .join("; ");
        let mut data = json!({"ok":true,"host":h.name,"local":self.local,"remote":if dry && !exists {remote}else{absolute},
            "mode":mode,"isolated":self.isolated,"duration_s":start.elapsed().as_secs_f64(),"dry_run":dry,
            "stats":stats,"pruned":pruned});
        if !commit.is_empty() {
            data["commit"] = json!(commit);
            data["dirty"] = dirty.into();
        }
        if !self.reference.is_empty() {
            data["ref_sha"] = commit.into();
        }
        if dry {
            let files: Vec<_> = stdout
                .lines()
                .take_while(|line| !line.starts_with("Number of files"))
                .filter(|s| {
                    !s.trim().is_empty()
                        && !s.ends_with('/')
                        && !["sending ", "building ", "created "]
                            .iter()
                            .any(|p| s.starts_with(p))
                })
                .collect();
            data["remote_exists"] = exists.into();
            data["files_count"] = files.len().into();
            data["files"] = json!(&files[..files.len().min(200)]);
        }
        Ok(data)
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
    if let Some(files) = data["files"].as_array() {
        writeln!(out, "  to copy:  {} file(s)", data["files_count"])?;
        for f in files {
            writeln!(out, "    {}", f.as_str().unwrap_or(""))?;
        }
    }
    Ok(())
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
    let h = c.host(name)?;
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
    };
    c.stage = "sync";
    let data = plan.send(c, &h).await?;
    if c.json {
        writeln!(out, "{data}")?;
    } else {
        show(out, &data)?;
    }
    Ok(0)
}
