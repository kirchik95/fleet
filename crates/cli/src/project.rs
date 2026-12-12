//! Project detection and typed .fleet.json settings.
use crate::client::{capture, checked};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use tokio::process::Command;

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct SyncProfile {
    pub exclude: Vec<String>,
    pub isolated: bool,
    pub include_env: bool,
}
#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub env: BTreeMap<String, String>,
    pub setup: String,
    pub need: Vec<String>,
    pub cache: bool,
    pub min_ram_gb: f64,
    pub fast_single: bool,
    pub cwd: String,
    pub timeout: u64,
    pub sync: SyncProfile,
}
impl Profile {
    pub fn load(dir: &Path, project: &Project) -> Result<Self> {
        for root in std::iter::once(dir).chain(project.root.as_deref()) {
            let file = root.join(".fleet.json");
            if !file.try_exists()? {
                continue;
            }
            ensure!(!file.is_symlink(), "Refusing a linked project profile");
            let mut raw: serde_json::Value = serde_json::from_slice(&std::fs::read(&file)?)?;
            ensure!(raw.is_object(), "Expected an object in .fleet.json");
            if let Some(v) = raw["sync"].get("include_env") {
                ensure!(v.is_boolean(), "sync.include_env must be boolean");
            }
            if let Some(limit) = raw.get("timeout") {
                ensure!(limit.is_u64(), "timeout must be a nonnegative integer");
            }
            if let Some(env) = raw.get_mut("env").and_then(|v| v.as_object_mut()) {
                for (key, v) in env {
                    ensure!(
                        key.as_bytes()
                            .first()
                            .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
                            && key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'),
                        "Invalid env key"
                    );
                    if !v.is_string() {
                        *v = v.to_string().into();
                    }
                    ensure!(!v.as_str().unwrap().contains('\0'), "NUL in env");
                }
            }
            return serde_json::from_value(raw)
                .with_context(|| format!("Invalid profile {}", file.display()));
        }
        Ok(Self::default())
    }
}

pub fn expand(path: &str) -> Result<PathBuf> {
    if path == "~" || path.starts_with("~/") {
        Ok(
            PathBuf::from(std::env::var_os("HOME").context("Missing HOME")?)
                .join(path.get(2..).unwrap_or("")),
        )
    } else {
        Ok(PathBuf::from(path))
    }
}
pub fn source(path: &str) -> Result<PathBuf> {
    let dir = expand(path)?
        .canonicalize()
        .context("Missing local directory")?;
    ensure!(
        dir.is_dir() && dir.file_name().is_some(),
        "Invalid source directory"
    );
    Ok(dir)
}
pub async fn git_output(dir: &Path, args: &[&str]) -> Result<std::process::Output> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir).args(args);
    capture(cmd, None, 60).await
}
pub async fn git(dir: &Path, args: &[&str]) -> Result<String> {
    checked(git_output(dir, args).await?)
}

#[derive(Default)]
pub struct Project {
    pub root: Option<PathBuf>,
    pub project: String,
    pub worktree: String,
    pub branch: String,
}
impl Project {
    pub async fn detect(dir: &Path) -> Result<Self> {
        let Ok(raw) = git(dir, &["rev-parse", "--show-toplevel"]).await else {
            return Ok(Project::default());
        };
        let root = PathBuf::from(raw);
        let base = root
            .file_name()
            .context("Missing repository name")?
            .to_string_lossy()
            .to_string();
        let mut project = base.clone();
        let mut worktree = String::new();
        if root.join(".git").is_file() {
            let common = git(
                dir,
                &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            )
            .await?;
            let parent = Path::new(&common)
                .parent()
                .and_then(Path::file_name)
                .context("Invalid git common directory")?;
            project = parent.to_string_lossy().into_owned();
            worktree = base;
        }
        let branch = git(dir, &["branch", "--show-current"])
            .await
            .unwrap_or_default();
        Ok(Self {
            root: Some(root),
            project,
            worktree,
            branch,
        })
    }
    pub fn remote(&self, local: &Path) -> Result<String> {
        let name = local
            .file_name()
            .and_then(|n| n.to_str())
            .context("Missing project name")?;
        if self.root.as_deref() == Some(local)
            && !self.worktree.is_empty()
            && !self.worktree.starts_with(&self.project)
        {
            return Ok(format!("~/fleet-work/{}-{}", self.project, self.worktree));
        }
        Ok(format!("~/fleet-work/{name}"))
    }
}
pub async fn archive(dir: &Path, reference: &str, dest: &Path) -> Result<String> {
    let sha = git(
        dir,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{reference}^{{commit}}"),
        ],
    )
    .await?;
    ensure!(
        [40, 64].contains(&sha.len()) && sha.bytes().all(|c| c.is_ascii_hexdigit()),
        "Invalid revision"
    );
    let file = tempfile::NamedTempFile::new()?;
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(dir)
        .args(["archive", "--format=tar", "--output"])
        .arg(file.path())
        .args([&sha, "--", "."]);
    checked(capture(cmd, None, 180).await?).context("git archive failed")?;
    let mut tar = Command::new("tar");
    tar.arg("-xf").arg(file.path()).arg("-C").arg(dest);
    if let Err(e) = checked(capture(tar, None, 180).await?) {
        bail!("Cannot unpack git archive: {e}")
    }
    Ok(sha)
}
