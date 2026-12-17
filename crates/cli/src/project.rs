//! Project detection and typed .fleet.json settings.
use crate::client::{capture, checked};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use tokio::process::Command;

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct SyncProfile {
    pub exclude: Vec<String>,
    pub isolated: bool,
    pub include_env: bool,
}
/// A Docker image that the worker builds from the synced project before the command.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Image {
    pub name: String,
    #[serde(default = "default_dockerfile")]
    pub dockerfile: String,
    #[serde(default)]
    pub inputs: Vec<String>,
}
fn default_dockerfile() -> String {
    "Dockerfile".into()
}
impl Image {
    /// The command reads the built tag from this variable.
    pub fn env(&self) -> String {
        let name = self.name.to_ascii_uppercase();
        format!(
            "FLEET_IMAGE_{}",
            name.replace(|c: char| !c.is_ascii_alphanumeric(), "_")
        )
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub env: BTreeMap<String, String>,
    pub resource_env: Vec<String>,
    pub locks: Vec<String>,
    pub setup: String,
    pub need: Vec<String>,
    pub cache: bool,
    pub min_ram_gb: f64,
    pub fast_single: bool,
    pub cwd: String,
    pub timeout: u64,
    pub sync: SyncProfile,
    pub images: Vec<Image>,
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
                    if !v.is_string() {
                        *v = v.to_string().into();
                    }
                    crate::stage::validate_env(key, v.as_str().unwrap())?;
                }
            }
            let mut profile: Self = serde_json::from_value(raw)
                .with_context(|| format!("Invalid profile {}", file.display()))?;
            profile.validate_images()?;
            if !profile.resource_env.is_empty() {
                profile.validate_resource_env()?;
                profile.resource_env.push("FLEET_RESOURCE_ID".into());
            }
            return Ok(profile);
        }
        Ok(Self::default())
    }

    fn validate_images(&self) -> Result<()> {
        // These values become shell words, a Docker tag and paths inside the synced copy.
        let plain = |s: &str, extra: &str| {
            s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || extra.as_bytes().contains(&c))
        };
        let path = |p: &str| {
            !p.is_empty()
                && p.len() <= 255
                && plain(p, "._-/")
                && p.split('/')
                    .all(|part| !part.is_empty() && part != ".." && !part.starts_with('-'))
        };
        ensure!(self.images.len() <= 8, "Use up to 8 images");
        let mut names = HashSet::new();
        for image in &self.images {
            let name = &image.name;
            ensure!(
                (1..=63).contains(&name.len())
                    && name.as_bytes()[0].is_ascii_alphanumeric()
                    && !name.bytes().any(|c| c.is_ascii_uppercase())
                    && plain(name, "._-"),
                "Image name must match [a-z0-9][a-z0-9._-]{{0,62}}: {name}"
            );
            ensure!(names.insert(image.env()), "Duplicate image name: {name}");
            ensure!(
                !self.env.contains_key(&image.env()) && !self.resource_env.contains(&image.env()),
                "{} is set by images",
                image.env()
            );
            ensure!(image.inputs.len() <= 64, "Use up to 64 inputs for {name}");
            for file in std::iter::once(&image.dockerfile).chain(&image.inputs) {
                ensure!(
                    path(file),
                    "Image paths must be relative and use only letters, digits, '.', '_', '-' and '/': {file}"
                );
            }
        }
        Ok(())
    }

    fn validate_resource_env(&self) -> Result<()> {
        // Stage.env is exported in the runner shell, including on older workers.
        // Keep job identity, supervision and cleanup independent of resource names.
        const RESERVED: &[&str] = &[
            "HOME",
            "PATH",
            "IFS",
            "PWD",
            "TMPDIR",
            "STATE",
            "JDIR",
            "LDIR",
            "RES_DIR",
            "EXCL",
            "HIST",
            "JOB_ID",
            "OUT_DIR",
            "LOG_FILE",
            "RES_FILE",
            "JOB_FILE",
            "PGID_FILE",
            "START_MARKER",
            "CLAIM",
            "RC_FILE",
            "RUNNER_FILE",
            "SETUP_MARK",
            "SETUP_DONE",
            "EXCL_REQ",
            "FORCE",
            "TARGET_CWD",
            "BASE_META",
            "LOCK_OWNED",
            "TIMEOUT_S",
            "WORK_DIR",
            "RM_WORK",
            "START_TS",
            "PREFIX",
            "CLEANED",
        ];
        ensure!(
            !self.env.contains_key("FLEET_RESOURCE_ID"),
            "env.FLEET_RESOURCE_ID conflicts with resource_env"
        );
        let mut names = HashSet::new();
        for key in &self.resource_env {
            crate::stage::validate_env(key, "").context("Invalid resource_env name")?;
            ensure!(
                !key.starts_with("FLEET_") && !RESERVED.contains(&key.as_str()),
                "Reserved resource_env name: {key}"
            );
            ensure!(names.insert(key), "Duplicate resource_env name: {key}");
            ensure!(
                !self.env.contains_key(key),
                "resource_env conflicts with env.{key}"
            );
        }
        Ok(())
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
        let (project, worktree, branch) = if root.join(".git").is_file() {
            let (common, branch) = tokio::join!(
                git(
                    dir,
                    &["rev-parse", "--path-format=absolute", "--git-common-dir"],
                ),
                git(dir, &["branch", "--show-current"]),
            );
            let common = common?;
            let parent = Path::new(&common)
                .parent()
                .and_then(Path::file_name)
                .context("Invalid git common directory")?;
            (
                parent.to_string_lossy().into_owned(),
                base,
                branch.unwrap_or_default(),
            )
        } else {
            let branch = git(dir, &["branch", "--show-current"])
                .await
                .unwrap_or_default();
            (base, String::new(), branch)
        };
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
