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
    /// The file name the worker writes after it builds or reuses this image on `arch`.
    /// Mirrors the hash in `worker/image.sh`. `None` means the inputs cannot be read here.
    fn stamp(&self, dir: &Path, arch: &str) -> Option<String> {
        use sha2::{Digest, Sha256};
        use std::os::unix::ffi::OsStrExt;
        const MAX_FILES: usize = 4096;
        let mut files = Vec::new();
        let mut pending: Vec<PathBuf> = std::iter::once(&self.dockerfile)
            .chain(&self.inputs)
            .map(PathBuf::from)
            .collect();
        while let Some(path) = pending.pop() {
            let kind = std::fs::symlink_metadata(dir.join(&path)).ok()?.file_type();
            if kind.is_file() {
                files.push(path);
            } else if kind.is_dir() {
                for entry in std::fs::read_dir(dir.join(&path)).ok()? {
                    pending.push(path.join(entry.ok()?.file_name()));
                }
            }
            if files.len() + pending.len() > MAX_FILES {
                return None;
            }
        }
        files.sort_by(|a, b| a.as_os_str().as_bytes().cmp(b.as_os_str().as_bytes()));
        files.dedup();
        let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let mut all = Sha256::new();
        all.update(format!("{arch}\n"));
        for path in files {
            all.update(path.as_os_str().as_bytes());
            all.update(b"\n");
            let body = std::fs::read(dir.join(&path)).ok()?;
            all.update(format!("{}  -\n", hex(&Sha256::digest(&body))));
        }
        let hash = hex(&all.finalize());
        Some(format!("{}_fleet-{}", self.name, &hash[..16]))
    }

    /// The command reads the built tag from this variable.
    pub fn env(&self) -> String {
        let name = self.name.to_ascii_uppercase();
        format!(
            "FLEET_IMAGE_{}",
            name.replace(|c: char| !c.is_ascii_alphanumeric(), "_")
        )
    }
}

pub const MAX_CPUS: u64 = 1024;

/// Variables that build and test tools read to choose their number of parallel workers.
/// Tools without such a variable can read `FLEET_CPUS` in the command.
pub fn cpu_env(cpus: u64) -> Vec<(String, String)> {
    let n = cpus.to_string();
    [
        ("FLEET_CPUS", n.clone()),
        ("CARGO_BUILD_JOBS", n.clone()),
        ("RUST_TEST_THREADS", n.clone()),
        ("NEXTEST_TEST_THREADS", n.clone()),
        ("RAYON_NUM_THREADS", n.clone()),
        ("MAKEFLAGS", format!("-j{n}")),
        ("CMAKE_BUILD_PARALLEL_LEVEL", n.clone()),
        ("GOMAXPROCS", n.clone()),
        ("PYTEST_XDIST_AUTO_NUM_WORKERS", n),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_owned(), value))
    .collect()
}

/// Shell text for `cpus: auto`. The worker counts its cores and takes its share for one
/// of `max_jobs` slots, at least a quarter of the machine and at least two.
/// A variable that the job or the worker already has keeps its value.
pub fn cpu_auto_script(max_jobs: u32) -> String {
    let mut script = format!(
        "__fleet_n=$( (nproc || sysctl -n hw.ncpu) 2>/dev/null | head -n 1)\n\
         case \"$__fleet_n\" in ''|*[!0-9]*) __fleet_n=0 ;; esac\n\
         if [ \"$__fleet_n\" -gt 0 ]; then\n\
         __fleet_c=$((__fleet_n / {}))\n\
         __fleet_q=$(((__fleet_n + 3) / 4))\n\
         [ \"$__fleet_c\" -ge \"$__fleet_q\" ] || __fleet_c=$__fleet_q\n\
         [ \"$__fleet_c\" -ge 2 ] || __fleet_c=2\n\
         [ \"$__fleet_c\" -le \"$__fleet_n\" ] || __fleet_c=$__fleet_n\n",
        max_jobs.max(1)
    );
    for (key, value) in cpu_env(0) {
        let value = value.replace('0', "$__fleet_c");
        script.push_str(&format!(
            "[ -n \"${{{key}+x}}\" ] || export {key}=\"{value}\"\n"
        ));
    }
    script.push_str("fi\n");
    script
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
    pub cpus: u64,
    /// `"cpus": "auto"`: the worker derives the number from its cores.
    #[serde(skip)]
    pub cpus_auto: bool,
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
            let cpus_auto = raw.get("cpus").is_some_and(|v| v == "auto");
            if cpus_auto {
                raw.as_object_mut().unwrap().remove("cpus");
            } else if let Some(cpus) = raw.get("cpus") {
                ensure!(
                    cpus.as_u64().is_some_and(|n| (1..=MAX_CPUS).contains(&n)),
                    "cpus must be \"auto\" or an integer from 1 to {MAX_CPUS}"
                );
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
            profile.cpus_auto = cpus_auto;
            profile.validate_images()?;
            if !profile.resource_env.is_empty() {
                profile.validate_resource_env()?;
                profile.resource_env.push("FLEET_RESOURCE_ID".into());
            }
            return Ok(profile);
        }
        Ok(Self::default())
    }

    /// Stamp names of every image, one set per CPU architecture a worker can report.
    /// Empty when the profile has no images or the inputs differ from a plain local copy.
    pub fn image_sets(&self, dir: &Path) -> Vec<Vec<String>> {
        if self.images.is_empty() {
            return Vec::new();
        }
        ["x86_64", "arm64", "aarch64"]
            .iter()
            .filter_map(|arch| self.images.iter().map(|i| i.stamp(dir, arch)).collect())
            .collect()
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
/// The commit that a branch, tag or revision names now.
pub async fn resolve(dir: &Path, reference: &str) -> Result<String> {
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
    Ok(sha)
}
pub async fn archive(dir: &Path, reference: &str, dest: &Path) -> Result<String> {
    let sha = resolve(dir, reference).await?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command as Shell;

    #[test]
    fn image_stamp_matches_the_worker_script() {
        let work = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(work.path().join("docker/deps/nested")).unwrap();
        for (file, body) in [
            ("docker/Dockerfile", "FROM scratch\n"),
            ("docker/deps/b.lock", "b"),
            ("docker/deps/a b.txt", ""),
            ("docker/deps/nested/z", "z\n"),
            ("package.json", "{}\n"),
        ] {
            std::fs::write(work.path().join(file), body).unwrap();
        }
        std::os::unix::fs::symlink("b.lock", work.path().join("docker/deps/link")).unwrap();
        // The image already exists, so the script only prints its tag.
        let docker = bin.path().join("docker");
        std::fs::write(&docker, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&docker, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let image = Image {
            name: "app.test".into(),
            dockerfile: "docker/Dockerfile".into(),
            inputs: vec!["package.json".into(), "docker/deps".into(), "docker".into()],
        };
        let script = format!(
            "{}\n__fleet_image app.test docker/Dockerfile package.json docker/deps docker",
            include_str!("worker/image.sh")
        );
        let out = Shell::new("/bin/sh")
            .arg("-c")
            .arg(script)
            .env("HOME", home.path())
            .env("FLEET_WORK_DIR", work.path())
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", bin.path().to_string_lossy()),
            )
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let tag = String::from_utf8(out.stdout).unwrap();
        let arch = Shell::new("uname").arg("-m").output().unwrap().stdout;
        let arch = String::from_utf8(arch).unwrap();
        let stamp = image.stamp(work.path(), arch.trim()).unwrap();
        assert_eq!(stamp, tag.trim().replace(':', "_"));
        // The worker leaves exactly this file for the probe to find.
        assert!(
            home.path()
                .join(".local/state/fleet/images")
                .join(&stamp)
                .is_file()
        );
        assert_ne!(stamp, image.stamp(work.path(), "other-arch").unwrap());
        let missing = Image {
            inputs: vec!["absent".into()],
            ..image
        };
        assert!(missing.stamp(work.path(), arch.trim()).is_none());
    }

    #[test]
    fn cpu_hints_cover_the_common_tools() {
        let env = cpu_env(6);
        let get = |key: &str| env.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
        assert_eq!(get("FLEET_CPUS"), Some("6"));
        assert_eq!(get("CARGO_BUILD_JOBS"), Some("6"));
        assert_eq!(get("MAKEFLAGS"), Some("-j6"));
        for (key, value) in &env {
            crate::stage::validate_env(key, value).unwrap();
        }
    }
}
