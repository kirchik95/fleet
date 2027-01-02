//! Capture an isolated copy around the existing supervisor. Keep the baseline in memory.
//! No checkout, Git metadata or local patch application is involved.
use super::{exclusions, runtime};
use anyhow::{Context, Result, ensure};
use globset::GlobSet;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CString;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

const MIB: usize = 1024 * 1024;
const MAX_FILE: usize = 2 * MIB;
const MAX_SNAPSHOT: usize = 64 * MIB;
const MAX_ENTRIES: usize = 50_000;
const MAX_CHANGES: usize = 256;
const MAX_OUTPUT: usize = 16 * MIB;
const MAX_DIFF: usize = 256 * 1024;

pub(super) async fn run(
    work: &Path,
    out: &Path,
    excludes: &str,
    seconds: u64,
    pgid: &str,
    command: &str,
) -> Result<ExitCode> {
    ensure!(
        std::env::current_dir()?.starts_with(work),
        "--capture-changes requires a working directory inside the copy"
    );
    let filters = exclusions::patterns(&serde_json::from_str::<Vec<String>>(excludes)?)?;
    let source = Directory::open(work)?;
    let dest = Directory::open(out)?;
    let before = source
        .snapshot(&filters)
        .context("Cannot start --capture-changes")?;
    let code = runtime::supervise(seconds, pgid, command).await?;
    let saved = source
        .snapshot(&filters)
        .and_then(|after| dest.publish(&before, &after));
    if let Err(error) = saved {
        eprintln!("[fleet] Could not capture changes: {error:#}");
        // Preserve a nonzero command exit. A failed capture must also keep the copy for inspection.
        if code == ExitCode::SUCCESS {
            return Ok(ExitCode::FAILURE);
        }
    }
    Ok(code)
}

pub(super) struct Directory<'a> {
    path: &'a Path,
    fd: File,
}

impl<'a> Directory<'a> {
    pub(super) fn open(path: &'a Path) -> Result<Self> {
        let fd = File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(path)?;
        let dir = Self { path, fd };
        dir.check()?;
        Ok(dir)
    }

    fn check(&self) -> Result<()> {
        let current = self.path.symlink_metadata()?;
        let original = self.fd.metadata()?;
        ensure!(
            current.is_dir()
                && current.dev() == original.dev()
                && current.ino() == original.ino()
                && self.path.canonicalize()? == self.path,
            "Linked or replaced capture directory"
        );
        Ok(())
    }

    fn snapshot(&self, filters: &GlobSet) -> Result<Snapshot> {
        self.check()?;
        let mut tree = Snapshot::default();
        tree.scan(self, filters, Path::new(""), 0)?;
        self.check()?;
        Ok(tree)
    }

    fn publish(&self, before: &Snapshot, after: &Snapshot) -> Result<()> {
        self.check()?;
        let target = self.path.join("changes");
        ensure!(
            !target.is_symlink() && !target.try_exists()?,
            "$FLEET_OUT/changes is reserved"
        );
        let staging = tempfile::tempdir_in(self.path)?;
        write_changes(staging.path(), before, after)?;
        self.check()?;
        fs::rename(staging.path(), target)?;
        Ok(())
    }

    // Open only one component relative to a pinned directory. A link substituted for
    // a file or one of its parents cannot redirect a read outside the copy.
    pub(super) fn child(&self, name: &str, directory: bool) -> Result<File> {
        ensure!(
            !name.contains('/') && !matches!(name, "" | "." | ".."),
            "Unsafe file name"
        );
        let name = CString::new(name)?;
        let mut flags = libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK;
        if directory {
            flags |= libc::O_DIRECTORY;
        }
        // SAFETY: the directory and nul-terminated name live through openat. No O_CREAT.
        let fd = unsafe { libc::openat(self.fd.as_raw_fd(), name.as_ptr(), flags) };
        if fd < 0 {
            return Err(io::Error::last_os_error().into());
        }
        // SAFETY: openat returned a new descriptor, owned only by this File.
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}

fn source_stem(name: &str) -> Option<&str> {
    const EXTENSIONS: &[&str] = &[
        "rs", "go", "py", "rb", "js", "jsx", "ts", "tsx", "vue", "svelte", "css", "scss", "sass",
        "less", "c", "cpp", "h", "hpp", "cs", "java", "kt", "swift", "php", "dart",
    ];
    let (stem, ext) = name.rsplit_once('.')?;
    EXTENSIONS.contains(&ext).then_some(stem)
}

fn excluded(base: &Path, name: &str, directory: bool) -> bool {
    let name = name.to_ascii_lowercase();
    let source = if directory { None } else { source_stem(&name) };
    let parents = || base.iter().filter_map(|part| part.to_str());
    // A logs folder under src can contain modules. Still omit runtime logs
    // and other non-source files there, and prune log folders elsewhere.
    if matches!(name.as_str(), "log" | "logs") {
        return !directory || !parents().any(|part| part.eq_ignore_ascii_case("src"));
    }
    if !directory
        && source.is_none()
        && parents()
            .any(|part| part.eq_ignore_ascii_case("log") || part.eq_ignore_ascii_case("logs"))
    {
        return true;
    }
    // Allow specific module names only. A source extension alone must never
    // exempt names such as api_token.py or password.rs.
    if name.contains("password") || name.contains("token") {
        let Some(stem) = source else { return true };
        if !matches!(
            stem.replace('-', "_").as_str(),
            "tokenize"
                | "tokenizer"
                | "tokenization"
                | "design_tokens"
                | "reset_password"
                | "password_reset"
                | "change_password"
                | "password_change"
        ) {
            return true;
        }
    }
    name.starts_with(['.', '~'])
        || name.contains('\\')
        || name.chars().any(char::is_control)
        || matches!(
            name.as_str(),
            "target"
                | "build"
                | "dist"
                | "out"
                | "tmp"
                | "coverage"
                | "cache"
                | "node_modules"
                | "vendor"
                | "venv"
                | "__pycache__"
                | "fleet-out"
                | "id_rsa"
                | "id_dsa"
                | "id_ecdsa"
                | "id_ed25519"
                | "kubeconfig"
                | "keystore"
                | "auth.json"
                | "passwd"
                | "netrc"
        )
        || [
            "secret",
            "credential",
            "private_key",
            "private-key",
            "api_key",
            "api-key",
            "apikey",
        ]
        .iter()
        .any(|key| name.contains(key))
        || [
            "pem", "p12", "pfx", "key", "der", "crt", "jks", "env", "log", "pyc",
        ]
        .iter()
        .any(|suffix| name.rsplit_once('.').is_some_and(|(_, ext)| ext == *suffix))
}

#[derive(Default)]
struct Snapshot {
    files: BTreeMap<PathBuf, String>,
    // A replacement by a link, oversized file or binary is not a deletion.
    skipped: BTreeSet<PathBuf>,
    entries: usize,
    bytes: usize,
}

impl Snapshot {
    fn scan(
        &mut self,
        dir: &Directory<'_>,
        filters: &GlobSet,
        base: &Path,
        depth: usize,
    ) -> Result<()> {
        ensure!(depth <= 32, "Capture directory depth exceeds 32");
        let device = dir.fd.metadata()?.dev();
        for entry in fs::read_dir(dir.path)? {
            let entry = entry?;
            self.entries += 1;
            ensure!(
                self.entries <= MAX_ENTRIES,
                "Capture exceeds {MAX_ENTRIES} entries"
            );
            let name = entry.file_name();
            let relative = base.join(&name);
            let Some(name) = name.to_str() else {
                self.skipped.insert(relative);
                continue;
            };
            let ty = entry.file_type()?;
            if filters.is_match(&relative)
                || excluded(base, name, ty.is_dir())
                || (!ty.is_file() && !ty.is_dir())
            {
                self.skipped.insert(relative);
                continue;
            }
            ensure!(
                relative.as_os_str().len() <= 1024,
                "Capture path exceeds 1024 bytes"
            );
            let fd = dir.child(name, ty.is_dir())?;
            let metadata = fd.metadata()?;
            ensure!(
                metadata.dev() == device,
                "Nested mount in capture directory"
            );
            if ty.is_dir() {
                let path = entry.path();
                let child = Directory { path: &path, fd };
                child.check()?;
                self.scan(&child, filters, &relative, depth + 1)?;
                continue;
            }
            if !metadata.is_file() || metadata.nlink() != 1 || metadata.len() > MAX_FILE as u64 {
                self.skipped.insert(relative);
                continue;
            }
            let mut bytes = Vec::new();
            fd.take(MAX_FILE as u64 + 1).read_to_end(&mut bytes)?;
            self.bytes += bytes.len();
            ensure!(
                self.bytes <= MAX_SNAPSHOT,
                "Capture snapshot exceeds 64 MiB"
            );
            let Ok(text) = String::from_utf8(bytes) else {
                self.skipped.insert(relative);
                continue;
            };
            if text.len() > MAX_FILE
                || text
                    .bytes()
                    .any(|b| b.is_ascii_control() && !matches!(b, b'\n' | b'\r' | b'\t'))
                || text.lines().any(|line| {
                    let line = line.trim();
                    (line.starts_with("-----BEGIN ") && line.ends_with("PRIVATE KEY-----"))
                        || line.starts_with("AWS_SECRET_ACCESS_KEY=")
                        || line.starts_with("GITHUB_TOKEN=")
                })
            {
                self.skipped.insert(relative);
                continue;
            }
            self.files.insert(relative, text);
        }
        Ok(())
    }
}

#[derive(Default, Serialize)]
struct Manifest<'a> {
    added: Vec<&'a Path>,
    modified: Vec<&'a Path>,
    deleted: Vec<&'a Path>,
    // Count each omitted path once across both scans. Never publish its name.
    skipped: usize,
    preview_truncated: bool,
}

fn write_changes(dir: &Path, before: &Snapshot, after: &Snapshot) -> Result<()> {
    let mut list = Manifest {
        skipped: before.skipped.union(&after.skipped).count(),
        ..Default::default()
    };
    let mut preview = String::new();
    if list.skipped != 0 {
        let paths = if list.skipped == 1 { "path" } else { "paths" };
        preview = format!(
            "[fleet] Skipped {} {paths}. Changes there are unknown.\n",
            list.skipped
        );
    }
    let mut bytes = 0;
    let mut count = 0;
    let paths = before
        .files
        .keys()
        .chain(after.files.keys())
        .collect::<BTreeSet<_>>();
    for path in paths {
        ensure!(
            !path.as_os_str().is_empty()
                && path.components().all(|c| matches!(c, Component::Normal(_))),
            "Unsafe change path"
        );
        let old = before.files.get(path);
        let new = after.files.get(path);
        if old == new
            || path
                .ancestors()
                .any(|p| before.skipped.contains(p) || after.skipped.contains(p))
        {
            continue;
        }
        count += 1;
        bytes += new.map_or(0, String::len);
        ensure!(
            count <= MAX_CHANGES && bytes <= MAX_OUTPUT,
            "Capture exceeds 256 changes or 16 MiB"
        );
        if let Some(text) = new {
            let file = dir.join("files").join(path);
            fs::create_dir_all(file.parent().unwrap())?;
            File::create_new(file)?.write_all(text.as_bytes())?;
            if old.is_none() {
                list.added.push(path);
            } else {
                list.modified.push(path);
            }
        } else {
            list.deleted.push(path);
        }
        if !list.preview_truncated {
            let hunk = diff(path, old.map(String::as_str), new.map(String::as_str));
            if preview.len() + hunk.len() <= MAX_DIFF - 100 {
                preview.push_str(&hunk);
            } else {
                preview.push_str("[fleet] Preview truncated. See manifest.json and files/.\n");
                list.preview_truncated = true;
            }
        }
    }
    if count == 0 && list.skipped == 0 {
        preview.push_str("[fleet] No source changes captured.\n");
    }
    File::create_new(dir.join("preview.diff"))?.write_all(preview.as_bytes())?;
    serde_json::to_writer_pretty(File::create_new(dir.join("manifest.json"))?, &list)?;
    Ok(())
}

// A single replacement hunk between the common prefix and suffix. Linear time even
// when a formatter has changed every line. This is a preview, never an apply step.
fn diff(path: &Path, old: Option<&str>, new: Option<&str>) -> String {
    let label = |side: &str, text: Option<&str>| {
        if text.is_some() {
            format!("{side}/{}", path.display())
        } else {
            "/dev/null".to_owned()
        }
    };
    let mut body = format!("--- {}\n+++ {}\n", label("a", old), label("b", new));
    fn lines(s: &str) -> impl DoubleEndedIterator<Item = &str> {
        s.split_inclusive('\n')
    }
    let (a, b) = (old.unwrap_or_default(), new.unwrap_or_default());
    let prefix = lines(a).zip(lines(b)).take_while(|(l, r)| l == r).count();
    let (left, right) = (lines(a).count() - prefix, lines(b).count() - prefix);
    let suffix = lines(a)
        .rev()
        .zip(lines(b).rev())
        .take(left.min(right))
        .take_while(|(l, r)| l == r)
        .count();
    let range = |n: usize| format!("{},{}", prefix + usize::from(n != 0), n);
    body.push_str(&format!(
        "@@ -{} +{} @@\n",
        range(left - suffix),
        range(right - suffix)
    ));
    for (marker, text, n) in [('-', a, left), ('+', b, right)] {
        for line in lines(text).skip(prefix).take(n - suffix) {
            body.push(marker);
            body.push_str(line);
            if !line.ends_with('\n') {
                body.push_str("\n\\ No newline at end of file\n");
            }
        }
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn skips_links_secrets_binaries_and_project_exclusions_without_false_deletions() {
        let home = tempfile::tempdir().unwrap();
        let base = home.path().canonicalize().unwrap();
        let root = base.join("project");
        fs::create_dir_all(root.join("src")).unwrap();
        let filters = exclusions::patterns(&["ignore*.txt".into()]).unwrap();
        let source = Directory::open(&root).unwrap();
        for path in ["linked", "binary", "large"] {
            fs::write(root.join(path), "original").unwrap();
        }
        let before = source.snapshot(&filters).unwrap();
        let outside = base.join("outside");
        fs::write(&outside, "private data").unwrap();
        fs::remove_file(root.join("linked")).unwrap();
        symlink(&outside, root.join("linked")).unwrap();
        symlink(&base, root.join("tree")).unwrap();
        fs::hard_link(&outside, root.join("another")).unwrap();
        fs::write(root.join("binary"), [0xff]).unwrap();
        File::create(root.join("large"))
            .unwrap()
            .set_len(MAX_FILE as u64 + 1)
            .unwrap();
        for path in [
            ".env.local",
            "src/ignore-1.txt",
            "credentials.yml",
            "src/api_token.rs",
            "src/tokenizer.json",
            "src/password.py",
            "src/reset_password.txt",
            "src/design-tokens.env",
            "config.KEY",
            ".npmrc",
            "id_ed25519",
            "backup.pem",
            "private.p12",
        ] {
            fs::write(root.join(path), "private data").unwrap();
        }
        fs::write(root.join("notes"), "-----BEGIN PRIVATE KEY-----").unwrap();
        for dir in [
            "target",
            "node_modules",
            ".git",
            "build",
            "src/__pycache__",
            "logs",
        ] {
            fs::create_dir_all(root.join(dir)).unwrap();
            fs::write(root.join(dir).join("artifact"), "unused").unwrap();
        }
        let after = source.snapshot(&filters).unwrap();
        assert!(after.files.is_empty());
        write_changes(&base, &before, &after).unwrap();
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(base.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(manifest["deleted"], serde_json::json!([]));
        assert_eq!(manifest["skipped"], after.entries - 1); // Only src/ was scanned.
        let preview = fs::read_to_string(base.join("preview.diff")).unwrap();
        assert_eq!(
            preview,
            format!(
                "[fleet] Skipped {} paths. Changes there are unknown.\n",
                after.entries - 1
            )
        );
        assert!(!base.join("files").exists());
        for name in [".", "..", "../outside", "/absolute", "sub/file", "linked"] {
            assert!(source.child(name, false).is_err());
        }
    }

    #[test]
    fn skips_are_unique_across_scans_and_do_not_imply_a_change() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let root = base.join("project");
        fs::create_dir_all(root.join("src/logs")).unwrap();
        let source = Directory::open(&root).unwrap();
        let filters = exclusions::patterns(&["src/logs/ignored.rs".into()]).unwrap();
        let report = |name: &str, before: &Snapshot, after: &Snapshot, skipped: usize| {
            let out = base.join(name);
            fs::create_dir(&out).unwrap();
            write_changes(&out, before, after).unwrap();
            let list: serde_json::Value =
                serde_json::from_slice(&fs::read(out.join("manifest.json")).unwrap()).unwrap();
            assert_eq!(
                list,
                serde_json::json!({
                    "added": [], "modified": [], "deleted": [], "skipped": skipped,
                    "preview_truncated": false,
                })
            );
            assert!(!out.join("files").exists());
            fs::read_to_string(out.join("preview.diff")).unwrap()
        };
        let empty = source.snapshot(&filters).unwrap();
        assert_eq!(
            report("empty", &empty, &empty, 0),
            "[fleet] No source changes captured.\n"
        );
        fs::write(root.join(".env.secret"), "sensitive").unwrap();
        let before = source.snapshot(&filters).unwrap();
        assert_eq!(
            report("unchanged", &before, &before, 1),
            "[fleet] Skipped 1 path. Changes there are unknown.\n"
        );
        fs::remove_file(root.join(".env.secret")).unwrap();
        fs::write(root.join("src/logs/server.txt"), "sensitive").unwrap();
        fs::write(root.join("src/logs/ignored.rs"), "sensitive").unwrap();
        fs::write(root.join("src/tokenizer.rs"), "GITHUB_TOKEN=sensitive").unwrap();
        let after = source.snapshot(&filters).unwrap();
        assert_eq!(
            report("omitted", &before, &after, 4),
            "[fleet] Skipped 4 paths. Changes there are unknown.\n"
        );
    }

    #[test]
    fn output_is_bounded_and_never_uses_an_existing_link_or_replaced_directory() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let out = base.join("out");
        fs::create_dir(&out).unwrap();
        let dest = Directory::open(&out).unwrap();
        let before = Snapshot::default();
        let mut after = Snapshot::default();
        after.files.insert("../outside".into(), "escape".into());
        assert!(dest.publish(&before, &after).is_err());
        assert!(!out.join("outside").exists());
        after.files.clear();
        for i in 0..=MAX_CHANGES {
            after
                .files
                .insert(format!("file{i}").into(), format!("change {i}"));
        }
        assert!(dest.publish(&before, &after).is_err());
        assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
        after.files.clear();
        after.files.insert("one".into(), "x".repeat(MAX_DIFF));
        after.skipped.insert("private.key".into());
        let target = out.join("changes");
        symlink(&base, &target).unwrap();
        assert!(dest.publish(&before, &after).is_err());
        assert!(!base.join("manifest.json").exists());
        fs::remove_file(&target).unwrap();
        dest.publish(&before, &after).unwrap();
        let preview = fs::read_to_string(target.join("preview.diff")).unwrap();
        assert!(preview.len() <= MAX_DIFF && preview.contains("truncated"));
        assert!(preview.starts_with("[fleet] Skipped 1 path."));
        assert!(!preview.contains("private.key"));
        assert_eq!(
            fs::metadata(target.join("files/one")).unwrap().len(),
            MAX_DIFF as u64
        );
        assert!(dest.publish(&before, &after).is_err());
        fs::rename(&out, base.join("old")).unwrap();
        fs::create_dir(&out).unwrap();
        assert!(dest.publish(&before, &after).is_err());
    }

    #[test]
    fn preview_shows_changed_lines_and_preserves_a_missing_final_newline() {
        let path = Path::new("source.rs");
        assert_eq!(
            diff(path, Some("same\nold\nend\n"), Some("same\nnew\nend\n")),
            "--- a/source.rs\n+++ b/source.rs\n@@ -2,1 +2,1 @@\n-old\n+new\n"
        );
        assert!(diff(path, None, Some("new")).contains("+new\n\\ No newline"));
        assert!(
            diff(path, Some("removed\n"), None)
                .contains("+++ /dev/null\n@@ -1,1 +0,0 @@\n-removed\n")
        );
    }
}
