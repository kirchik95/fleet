//! Project detection and typed .fleet.json settings.
use crate::client::{capture, checked};
use crate::stage::hex;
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
    /// Match the regular files seen by find in worker/image.sh. For a Git
    /// copy enumerate the selected paths directly, never the ignored subtrees.
    fn files(&self, dir: &Path, selected: Option<&[String]>) -> Option<Vec<PathBuf>> {
        use std::os::unix::ffi::OsStrExt;
        const MAX_FILES: usize = 4096;
        let mut files = Vec::new();
        let mut pending: Vec<PathBuf> = std::iter::once(&self.dockerfile)
            .chain(&self.inputs)
            .map(PathBuf::from)
            .collect();
        while let Some(path) = pending.pop() {
            let kind = std::fs::symlink_metadata(dir.join(&path)).ok()?.file_type();
            if let Some(selected) = selected {
                if kind.is_symlink() || (path == Path::new(&self.dockerfile) && !kind.is_file()) {
                    return None;
                }
                let root = path.strip_prefix(".").unwrap_or(&path);
                let mut present = false;
                for file in selected {
                    let Ok(relative) = Path::new(file).strip_prefix(root) else {
                        continue;
                    };
                    let input = if relative.as_os_str().is_empty() {
                        path.clone()
                    } else {
                        path.join(relative)
                    };
                    present = true;
                    if dir.join(&input).symlink_metadata().ok()?.is_file() {
                        files.push(input);
                        if files.len() > MAX_FILES {
                            return None;
                        }
                    }
                }
                if !present {
                    return None;
                }
            } else if kind.is_file() {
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
        Some(files)
    }

    /// Hash each input once and reuse the digest for all worker architectures.
    fn stamps(
        &self,
        dir: &Path,
        selected: Option<&[String]>,
        architectures: &[&str],
    ) -> Option<Vec<String>> {
        use sha2::{Digest, Sha256};
        use std::os::unix::ffi::OsStrExt;
        let files = self.files(dir, selected)?;
        let mut hashes: Vec<_> = architectures
            .iter()
            .map(|arch| Sha256::new().chain_update(format!("{arch}\n")))
            .collect();
        for path in files {
            if selected.is_some()
                && (path.as_os_str().as_bytes().contains(&b'\n')
                    || path.ancestors().skip(1).any(|p| dir.join(p).is_symlink()))
            {
                return None;
            }
            let body = std::fs::read(dir.join(&path)).ok()?;
            let checksum = format!("{}  -\n", hex(Sha256::digest(&body)));
            for hash in &mut hashes {
                hash.update(path.as_os_str().as_bytes());
                hash.update(b"\n");
                hash.update(checksum.as_bytes());
            }
        }
        Some(
            hashes
                .into_iter()
                .map(|hash| format!("{}_fleet-{}", self.name, &hex(hash.finalize())[..16]))
                .collect(),
        )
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

/// The keys of `.fleet.json` and of its `sync` object, for hints about misspelled ones.
const PROFILE_KEYS: &[&str] = &[
    "env",
    "resource_env",
    "locks",
    "setup",
    "need",
    "cache",
    "min_ram_gb",
    "fast_single",
    "cwd",
    "timeout",
    "cpus",
    "sync",
    "images",
];
const SYNC_KEYS: &[&str] = &["exclude", "isolated", "include_env"];

/// Fleet ignores an unknown key, so that a newer profile works with an older client.
/// A key that is one slip away from a known one is more likely a mistake. Names inside
/// `env` belong to the project and are not checked.
fn key_hints(raw: &serde_json::Value) -> Vec<String> {
    let hints = |object: &serde_json::Value, known: &[&str], prefix: &str| -> Vec<String> {
        // The order of keys in a JSON object depends on how the binary was built.
        let mut keys: Vec<_> = object
            .as_object()
            .into_iter()
            .flat_map(|o| o.keys())
            .collect();
        keys.sort();
        keys.into_iter()
            .filter_map(|key| {
                let known = fleet_core::hosts_config::misspelled(key, known)?;
                Some(format!(
                    "unknown key \"{prefix}{key}\". Did you mean \"{prefix}{known}\"?"
                ))
            })
            .collect()
    };
    let mut all = hints(raw, PROFILE_KEYS, "");
    all.extend(hints(&raw["sync"], SYNC_KEYS, "sync."));
    all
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
    pub sync: SyncProfile,
    pub images: Vec<Image>,
}
impl Profile {
    pub fn load(dir: &Path, project: &Project, show_hints: bool) -> Result<Self> {
        for root in std::iter::once(dir).chain(project.root.as_deref()) {
            let file = root.join(".fleet.json");
            if !file.try_exists()? {
                continue;
            }
            ensure!(!file.is_symlink(), "Refusing a linked project profile");
            let mut raw: serde_json::Value = serde_json::from_slice(&std::fs::read(&file)?)?;
            ensure!(raw.is_object(), "Expected an object in .fleet.json");
            if show_hints {
                for hint in key_hints(&raw) {
                    eprintln!("fleet: {}: {hint}", file.display());
                }
            }
            if let Some(v) = raw["sync"].get("include_env") {
                ensure!(v.is_boolean(), "sync.include_env must be boolean");
            }
            if let Some(limit) = raw.get("timeout") {
                ensure!(limit.is_u64(), "timeout must be a nonnegative integer");
            }
            if let Some(cpus) = raw.get("cpus") {
                ensure!(
                    cpus.as_u64().is_some_and(|n| (1..=MAX_CPUS).contains(&n)),
                    "cpus must be an integer from 1 to {MAX_CPUS}"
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
    pub fn image_sets(&self, dir: &Path, selected: Option<&[String]>) -> Vec<Vec<String>> {
        if self.images.is_empty() {
            return Vec::new();
        }
        let arches = ["x86_64", "arm64", "aarch64"];
        let mut sets = vec![vec![]; arches.len()];
        for image in &self.images {
            let Some(stamps) = image.stamps(dir, selected, &arches) else {
                return Vec::new();
            };
            for (set, stamp) in sets.iter_mut().zip(stamps) {
                set.push(stamp);
            }
        }
        sets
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
        // The shell and most tools read these. A resource name would break them.
        const RESERVED: &[&str] = &["HOME", "PATH", "IFS", "PWD", "TMPDIR"];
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

pub use fleet_core::workers::{expand_local_path as expand, project_source as source};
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
/// Unpack the files of a commit, all of them without `paths`.
pub async fn unpack(dir: &Path, commit: &str, paths: &[&str], dest: &Path) -> Result<()> {
    let file = tempfile::NamedTempFile::new()?;
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir);
    if !paths.is_empty() {
        cmd.arg("--literal-pathspecs");
        for kind in ["GLOB", "NOGLOB", "ICASE"] {
            cmd.env_remove(format!("GIT_{kind}_PATHSPECS"));
        }
    }
    cmd.args(["archive", "--format=tar", "--output"])
        .arg(file.path())
        .args([commit, "--"])
        .args(if paths.is_empty() { &["."] } else { paths });
    checked(capture(cmd, None, 180).await?).context("git archive failed")?;
    let mut tar = Command::new("tar");
    tar.arg("-xf").arg(file.path()).arg("-C").arg(dest);
    if let Err(e) = checked(capture(tar, None, 180).await?) {
        bail!("Cannot unpack git archive: {e}")
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command as Shell;

    #[test]
    fn hints_name_misspelled_profile_keys_and_leave_custom_ones() {
        let raw = serde_json::json!({
            "timout": 600, "resourceEnv": [], "cache": true, "notes": "custom", "owner": "me",
            "env": {"timout": "a variable of the project"},
            "sync": {"isolted": true, "includeEnv": true, "exclude": [], "mine": 1},
        });
        assert_eq!(
            key_hints(&raw),
            [
                r#"unknown key "resourceEnv". Did you mean "resource_env"?"#,
                r#"unknown key "timout". Did you mean "timeout"?"#,
                r#"unknown key "sync.includeEnv". Did you mean "sync.include_env"?"#,
                r#"unknown key "sync.isolted". Did you mean "sync.isolated"?"#,
            ]
        );
        assert!(key_hints(&serde_json::json!({"sync": true, "images": []})).is_empty());
        // Every listed key is a real field: a profile with all of them loads without a hint.
        let full = serde_json::json!({
            "env": {}, "resource_env": [], "locks": [], "setup": "", "need": [], "cache": true,
            "min_ram_gb": 1.0, "fast_single": true, "cwd": "", "timeout": 1, "cpus": 1,
            "sync": {"exclude": [], "isolated": true, "include_env": true}, "images": [],
        });
        assert_eq!(full.as_object().unwrap().len(), PROFILE_KEYS.len());
        assert_eq!(full["sync"].as_object().unwrap().len(), SYNC_KEYS.len());
        assert!(key_hints(&full).is_empty());
        serde_json::from_value::<Profile>(full).unwrap();
    }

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
            .env("FLEET_OUT", home.path().join(".local/state/fleet/out/job"))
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
        let stamps = image
            .stamps(work.path(), None, &[arch.trim(), "other-arch"])
            .unwrap();
        let stamp = &stamps[0];
        assert_eq!(stamp, &tag.trim().replace(':', "_"));
        // The worker leaves exactly this file for the probe to find.
        assert!(
            home.path()
                .join(".local/state/fleet/images")
                .join(stamp)
                .is_file()
        );
        assert_ne!(stamp, &stamps[1]);
        let missing = Image {
            inputs: vec!["absent".into()],
            ..image
        };
        assert!(missing.stamps(work.path(), None, &[arch.trim()]).is_none());
    }

    /// A worker that finds only these programs. The checksum program writes down how many
    /// arguments it got. Docker writes down its calls and has every image.
    struct ImageWorker(tempfile::TempDir);
    impl ImageWorker {
        fn new(sum: &str) -> Self {
            let worker = Self(tempfile::tempdir().unwrap());
            std::fs::create_dir(worker.0.path().join("bin")).unwrap();
            std::fs::create_dir_all(worker.work().join("src/deep")).unwrap();
            for tool in [
                "sh", "uname", "find", "sort", "tr", "xargs", "awk", "cut", "mkdir", "rm",
            ] {
                let real = ["/usr/bin", "/bin"].map(|dir| Path::new(dir).join(tool));
                let real = real.iter().find(|file| file.exists()).unwrap();
                std::os::unix::fs::symlink(real, worker.0.path().join("bin").join(tool)).unwrap();
            }
            worker.program("docker", "echo \"$*\" >> \"$HOME/docker\"");
            // Either program stands in for the other one. Names come only after `--`.
            worker.program(
                sum,
                if sum == "shasum" {
                    "echo $(($# - 2)) >> \"$HOME/calls\"\n\
                     [ $# = 2 ] || [ \"$3\" = -- ] || exit 9\n\
                     [ ! -x /usr/bin/shasum ] || exec /usr/bin/shasum \"$@\"\n\
                     shift 2\nexec /usr/bin/sha256sum \"$@\""
                } else {
                    "echo $# >> \"$HOME/calls\"\n\
                     [ $# = 0 ] || [ \"$1\" = -- ] || exit 9\n\
                     [ ! -x /usr/bin/sha256sum ] || exec /usr/bin/sha256sum \"$@\"\n\
                     exec /usr/bin/shasum -a 256 \"$@\""
                },
            );
            worker
        }
        fn work(&self) -> std::path::PathBuf {
            self.0.path().join("work")
        }
        fn program(&self, name: &str, script: &str) {
            let file = self.0.path().join("bin").join(name);
            let _ = std::fs::remove_file(&file);
            std::fs::write(&file, format!("#!/bin/sh\n{script}\n")).unwrap();
            let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
            std::fs::set_permissions(&file, mode).unwrap();
        }
        fn write(&self, name: &str) {
            std::fs::write(self.work().join(name), name).unwrap();
        }
        fn run(&self, script: &str) -> std::process::Output {
            let home = self.0.path();
            Shell::new("/bin/sh")
                .env_clear()
                .env("HOME", home)
                .env("FLEET_OUT", home.join("state/out/job"))
                .env("PATH", home.join("bin"))
                .current_dir(self.work())
                .args(["-c", script])
                .output()
                .unwrap()
        }
        fn image(&self, inputs: &str) -> std::process::Output {
            let script = include_str!("worker/image.sh");
            // A profile can export any name that the script uses.
            self.run(&format!(
                "export list=1 sums=1 hash=1 arch=1 path=1\n{script}\n__fleet_image app {inputs}"
            ))
        }
        /// The job must stop before it asks Docker for an image.
        fn refuses(&self, inputs: &str, why: &str) {
            let _ = std::fs::remove_file(self.0.path().join("docker"));
            let out = self.image(inputs);
            assert_eq!(out.status.code(), Some(2), "{why}: {out:?}");
            assert!(out.stdout.is_empty() && !out.stderr.is_empty(), "{out:?}");
            assert!(!self.0.path().join("docker").exists(), "{why}");
        }
    }

    #[test]
    fn one_process_hashes_a_directory_of_image_inputs() {
        for sum in ["sha256sum", "shasum"] {
            let worker = ImageWorker::new(sum);
            worker.write("Dockerfile");
            for i in 0..30 {
                worker.write(&format!("src/file {i}"));
            }
            for name in [
                "-",
                "--check",
                " a ",
                "back\\slash",
                "\\n",
                "tab\t",
                "cr\r",
                "bytes\u{1}\u{7f}",
                "\"'$HOME`%s",
                "данные",
            ] {
                worker.write(&format!("src/deep/{name}"));
            }
            std::os::unix::fs::symlink("file 1", worker.work().join("src/link")).unwrap();
            // The tag of this loop must never change: another tag means another build.
            let options = if sum == "shasum" { "-a 256" } else { "" };
            let reference = worker.run(&format!(
                "h() {{ {sum} {options}; }}
                {{ uname -m; find Dockerfile src src/deep -type f -print | LC_ALL=C sort -u |
                  while IFS= read -r p; do printf '%s\\n' \"$p\"; h < \"$p\"; done
                }} | h | cut -c1-16"
            ));
            let hash = String::from_utf8(reference.stdout).unwrap();
            std::fs::remove_file(worker.0.path().join("calls")).unwrap();
            let out = worker.image("Dockerfile src src/deep");
            assert!(out.status.success(), "{out:?}");
            let tag = String::from_utf8(out.stdout).unwrap();
            assert_eq!(tag, format!("app:fleet-{hash}"), "{sum}");
            // One process for the names and one for the tag.
            let calls = std::fs::read_to_string(worker.0.path().join("calls")).unwrap();
            let mut calls: Vec<_> = calls.lines().map(str::trim).collect();
            calls.sort_unstable();
            assert_eq!(calls, ["0", "42"], "{sum}");
        }
    }

    /// The list does not fit into the environment of a process, and the profile exports its name.
    #[test]
    fn a_long_list_of_image_inputs_gives_the_right_tag() {
        let worker = ImageWorker::new("sha256sum");
        worker.write("Dockerfile");
        let dir = format!("src{}", format!("/{}", "d".repeat(200)).repeat(4));
        std::fs::create_dir_all(worker.work().join(&dir)).unwrap();
        for i in 0..1400 {
            worker.write(&format!("{dir}/{i}"));
        }
        let image = Image {
            name: "app".into(),
            dockerfile: "Dockerfile".into(),
            inputs: vec!["src".into()],
        };
        let arch = Shell::new("uname").arg("-m").output().unwrap().stdout;
        let arch = String::from_utf8(arch).unwrap();
        let mut tags = HashSet::new();
        for text in ["FROM one", "FROM two"] {
            std::fs::write(worker.work().join("Dockerfile"), text).unwrap();
            let out = worker.image("Dockerfile src");
            assert!(out.status.success(), "{out:?}");
            let tag = String::from_utf8(out.stdout).unwrap();
            let stamps = image.stamps(&worker.work(), None, &[arch.trim()]).unwrap();
            assert_eq!(tag.trim().replace(':', "_"), stamps[0]);
            tags.insert(tag);
        }
        assert_eq!(tags.len(), 2);
    }

    /// The tag of a part of the inputs can name another image.
    #[test]
    fn an_image_without_all_its_inputs_is_never_looked_up() {
        let inputs = "Dockerfile must.lock src";
        let worker = || {
            let worker = ImageWorker::new("sha256sum");
            for file in ["Dockerfile", "must.lock", "src/a", "src/deep/b"] {
                worker.write(file);
            }
            worker
        };
        let good = worker();
        assert!(good.image(inputs).status.success());
        for name in ["src/a\n-", "src/note\n-c", "src/end\n", "src/a\nDockerfile"] {
            good.write(name);
            good.refuses(inputs, name);
            std::fs::remove_file(good.work().join(name)).unwrap();
        }
        let mode = |name: &str, bits| {
            let mode = std::os::unix::fs::PermissionsExt::from_mode(bits);
            std::fs::set_permissions(good.work().join(name), mode).unwrap();
        };
        for (name, bits) in [("src/a", 0o644), ("src/deep", 0o755)] {
            mode(name, 0);
            good.refuses(inputs, name);
            mode(name, bits);
        }
        assert!(good.image(inputs).status.success());
        // A file goes before or after the search for files.
        for (before, after) in [
            ("rm must.lock", ":"),
            (":", "rm must.lock"),
            (":", "rm src/a"),
        ] {
            let worker = worker();
            worker.program(
                "find",
                &format!(
                    "case \"$*\" in *-path*) exec /usr/bin/find \"$@\" ;; esac\n\
                     {before}\n/usr/bin/find \"$@\"\ncode=$?\n{after}\nexit $code"
                ),
            );
            worker.refuses(inputs, &format!("{before} {after}"));
        }
        // Each program fails at once or after a part of its output.
        for tool in ["find", "sort", "tr", "xargs", "awk", "uname", "sha256sum"] {
            let worker = worker();
            let real = worker.0.path().join("real");
            std::fs::create_dir(&real).unwrap();
            std::fs::rename(worker.0.path().join("bin").join(tool), real.join(tool)).unwrap();
            let part = format!("\"$HOME/real/{tool}\" \"$@\" | /usr/bin/head -n 2");
            for script in ["", &part] {
                worker.program(tool, &format!("{script}\nexit 2"));
                worker.refuses(inputs, &format!("{tool} {script}"));
            }
        }
    }
}
