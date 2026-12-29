use super::{SyncRepo, executable};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;

fn sync(r: &SyncRepo) -> PathBuf {
    let result = r
        .pool
        .isolated_sync(&r.repo, "w1:~/fleet-work/repo", &r.rsync);
    PathBuf::from(result["remote"].as_str().unwrap())
}

fn metadata(r: &SyncRepo) -> PathBuf {
    fs::read_dir(r.pool.state().join("sync/bases"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|ext| ext == "meta"))
        .unwrap()
}

fn generation(r: &SyncRepo) -> PathBuf {
    let meta = metadata(r);
    let contents = fs::read_to_string(&meta).unwrap();
    let generation = contents
        .lines()
        .next()
        .unwrap()
        .strip_prefix("DIR=")
        .unwrap();
    meta.with_extension("").join(generation)
}

fn supplement(r: &SyncRepo) -> PathBuf {
    let base = generation(r);
    base.with_file_name(format!(
        ".restored-{}",
        base.file_name().unwrap().to_str().unwrap()
    ))
}

fn partial_base_in_dir(keep_parent: bool) -> SyncRepo {
    let r = SyncRepo::new();
    if keep_parent {
        fs::write(r.repo.join("one/keep"), "tracked").unwrap();
        r.git(&["add", "one/keep"]);
        r.git(&["commit", "-qm", "keep parent in the base"]);
    }
    fs::write(r.repo.join("one/active"), "local").unwrap();
    assert_eq!(fs::read(sync(&r).join("one/active")).unwrap(), b"local");
    r.git(&["restore", "one/active"]);
    r
}

fn partial_base() -> SyncRepo {
    partial_base_in_dir(true)
}

fn mode(path: PathBuf) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

fn watch_uploads(r: &SyncRepo) -> PathBuf {
    executable(
        &r.rsync,
        "#!/bin/sh\nif [ \"$1\" != --version ]; then touch \"$HOME/uploaded\"; fi\nexec rsync \"$@\"\n",
    );
    r.pool.root().join("uploaded")
}

#[test]
fn restored_files_skip_rsync_without_masking_later_edits() {
    let r = SyncRepo::new();
    let file = r.repo.join("one/active");
    let script = "two/run [1] *";
    executable(&r.repo.join(script), "#!/bin/sh\nexit 0\n");
    symlink("active", r.repo.join("two/link")).unwrap();
    fs::write(r.repo.join("one/keep"), "tracked").unwrap();
    fs::set_permissions(r.repo.join("one"), fs::Permissions::from_mode(0o700)).unwrap();
    r.git(&["add", "."]);
    r.git(&["commit", "-qm", "executor and symlink"]);
    fs::write(&file, "local").unwrap();
    fs::remove_file(r.repo.join(script)).unwrap();
    fs::write(r.repo.join(".env"), "excluded").unwrap();
    let cold = sync(&r);
    assert_eq!(fs::read(cold.join("one/active")).unwrap(), b"local");
    assert!(!cold.join(script).exists());
    let meta = fs::read(metadata(&r)).unwrap();
    let fix = supplement(&r);
    r.git(&["restore", "."]);
    fs::write(r.repo.join("scratch"), "changed").unwrap();
    assert_eq!(fs::read(sync(&r).join("scratch")).unwrap(), b"changed");
    assert!(!fix.exists(), "an untracked file must prevent publication");
    fs::remove_file(r.repo.join("scratch")).unwrap();
    let first = sync(&r);
    assert!(fix.join("ready").is_file(), "{fix:?}");
    assert_eq!(fs::read(metadata(&r)).unwrap(), meta);
    // Neither the old job directory nor a new job may share files with the cache.
    fs::write(first.join("one/active"), "job changed this").unwrap();
    let spy = watch_uploads(&r);
    for _ in 0..2 {
        let warm = sync(&r);
        assert_eq!(fs::read(warm.join("one/active")).unwrap(), b"one");
        assert_eq!(mode(warm.join("one")), mode(r.repo.join("one")));
        assert_eq!(fs::read(warm.join(script)).unwrap(), b"#!/bin/sh\nexit 0\n");
        assert_ne!(
            fs::metadata(warm.join(script))
                .unwrap()
                .permissions()
                .mode()
                & 0o100,
            0
        );
        assert_eq!(
            fs::read_link(warm.join("two/link")).unwrap(),
            PathBuf::from("active")
        );
        assert!(!warm.join("scratch").exists() && !warm.join(".env").exists());
        assert!(!spy.exists(), "a clean repeat should not call rsync");
        fs::write(warm.join("one/active"), "isolated").unwrap();
    }
    let mtime = fs::metadata(&file).unwrap().modified().unwrap();
    fs::write(&file, "new").unwrap();
    fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    assert_eq!(fs::read(sync(&r).join("one/active")).unwrap(), b"new");
    assert!(spy.exists());
    fs::remove_file(&file).unwrap();
    assert!(!sync(&r).join("one/active").exists());
    symlink("../two/active", &file).unwrap();
    assert_eq!(
        fs::read_link(sync(&r).join("one/active")).unwrap(),
        PathBuf::from("../two/active")
    );
}

#[test]
fn restored_files_honor_permission_changes_without_content_or_execute_bit_changes() {
    let r = partial_base();
    let file = r.repo.join("one/active");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    let first = sync(&r);
    let fix = supplement(&r);
    assert!(fix.join("ready").is_file());
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(r.git(&["status", "--porcelain"]).is_empty());
    let warm = sync(&r);
    assert_eq!(mode(warm.join("one/active")), 0o600);
    assert_eq!(mode(first.join("one/active")), 0o644);
    assert_eq!(mode(fix.join("1")), 0o644);
}

#[test]
fn restored_files_narrow_only_private_parents_and_never_grant_cached_permissions() {
    let r = partial_base();
    let base = generation(&r).join("one");
    // Reproduce openrsync creating an implied directory with the worker's umask.
    fs::set_permissions(&base, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(r.repo.join("one"), fs::Permissions::from_mode(0o700)).unwrap();
    let first = sync(&r);
    assert_eq!(mode(first.join("one")), 0o700);
    let dirs = supplement(&r).join("dirs");
    assert_eq!(fs::read_to_string(&dirs).unwrap(), "700\n");
    let spy = watch_uploads(&r);
    let warm = sync(&r);
    assert_eq!(mode(warm.join("one")), 0o700);
    assert_eq!(mode(base.clone()), 0o755);
    assert!(!spy.exists());

    fs::set_permissions(r.repo.join("one"), fs::Permissions::from_mode(0o755)).unwrap();
    for invalid in ["777", "4755"] {
        fs::write(&dirs, format!("{invalid}\n")).unwrap();
        assert_eq!(mode(sync(&r).join("one")), 0o755);
        assert!(!spy.exists(), "an unsafe mode must be ignored");
    }
    assert_eq!(mode(base), 0o755);
    assert_eq!(mode(warm.join("one")), 0o700);
}

#[test]
fn restored_files_leave_missing_or_changed_parent_permissions_to_rsync() {
    for keep_parent in [true, false] {
        let r = partial_base_in_dir(keep_parent);
        let fix = supplement(&r);
        let expected = || {
            if keep_parent {
                return mode(r.repo.join("one"));
            }
            // Apple openrsync may use the worker's umask for a new implied
            // directory. Compare against a copy with the supplement disabled.
            fs::create_dir(&fix).unwrap();
            let control = sync(&r);
            fs::remove_dir(&fix).unwrap();
            mode(control.join("one"))
        };
        let first = sync(&r);
        assert_eq!(fix.join("ready").exists(), keep_parent);
        assert_eq!(mode(first.join("one")), expected());
        let original = mode(r.repo.join("one"));
        let changed = if original == 0o750 { 0o700 } else { 0o750 };
        fs::set_permissions(r.repo.join("one"), fs::Permissions::from_mode(changed)).unwrap();
        let warm = sync(&r);
        assert_eq!(mode(warm.join("one")), expected());
        assert_eq!(fs::read(warm.join("one/active")).unwrap(), b"one");
        assert_eq!(fix.join("ready").exists(), keep_parent);
    }
}

#[test]
fn restored_files_skip_unavailable_or_incomplete_supplements_without_extra_ssh() {
    let r = partial_base();
    let home = r.pool.root();
    let trace = home.join("attempts");
    let fix = supplement(&r);
    fs::rename(home.join("ssh"), home.join("original-ssh")).unwrap();
    executable(
        &home.join("ssh"),
        r#"#!/bin/sh
set -eu
case "$*" in
  *"rsync --server"*) ;;
  *"FLEET_NO_PACK"*) export PATH="$HOME/tools" ;;
  *) echo unexpected >> "$HOME/attempts" ;;
esac
exec "$HOME/original-ssh" "$@"
"#,
    );
    for missing in [
        "git",
        "cmp",
        "stat",
        "git-broken",
        "git-length",
        "incomplete",
    ] {
        let tools = home.join("tools");
        fs::create_dir(&tools).unwrap();
        let setup = r
            .pool
            .cmd("sh")
            .env("MISSING", missing.split('-').next().unwrap())
            .args([
                "-c",
                r#"
set -eu
for tool in sh base64 gzip mkdir cp rm rmdir mv cat touch uname stat git cmp; do
  [ "$tool" = "$MISSING" ] || ln -s "$(command -v "$tool")" "$HOME/tools/$tool"
done
"#,
            ])
            .output()
            .unwrap();
        assert!(setup.status.success(), "{setup:?}");
        match missing {
            "git-broken" => executable(&tools.join("git"), "#!/bin/sh\nexit 1\n"),
            "git-length" => executable(&tools.join("git"), "#!/bin/sh\nprintf '%064d\\n' 0\n"),
            "incomplete" => fs::create_dir(&fix).unwrap(),
            _ => {}
        }
        for _ in 0..2 {
            assert_eq!(fs::read(sync(&r).join("one/active")).unwrap(), b"one");
            assert!(!fix.join("ready").exists());
            assert!(!trace.exists(), "extra SSH with {missing}");
        }
        fs::remove_dir_all(tools).unwrap();
    }
}

#[test]
fn restored_files_recheck_contents_and_mode_and_recover_after_removal() {
    let r = partial_base();
    sync(&r);
    let fix = supplement(&r);
    fs::write(fix.join("1"), "bad").unwrap();
    assert_eq!(fs::read(sync(&r).join("one/active")).unwrap(), b"one");
    executable(&fix.join("1"), "one");
    let warm = sync(&r);
    assert_eq!(
        fs::metadata(warm.join("one/active"))
            .unwrap()
            .permissions()
            .mode()
            & 0o100,
        0
    );
    fs::remove_dir_all(&fix).unwrap();
    assert_eq!(fs::read(sync(&r).join("one/active")).unwrap(), b"one");
    assert!(fix.join("ready").exists());
}

#[test]
fn restored_files_do_not_publish_bytes_reverted_during_rsync() {
    let r = partial_base();
    executable(
        &r.rsync,
        r#"#!/bin/sh
set -eu
if [ "$1" = "--version" ]; then exec rsync "$@"; fi
printf bad > "$HOME/repo/one/active"
rsync "$@"
printf one > "$HOME/repo/one/active"
"#,
    );
    let raced = sync(&r);
    assert_eq!(fs::read(raced.join("one/active")).unwrap(), b"bad");
    assert!(r.git(&["status", "--porcelain"]).is_empty());
    assert!(!supplement(&r).exists());
    executable(&r.rsync, "#!/bin/sh\nexec rsync \"$@\"\n");
    assert_eq!(fs::read(sync(&r).join("one/active")).unwrap(), b"one");
    assert!(supplement(&r).join("ready").is_file());
}

#[test]
fn restored_files_cannot_replace_a_concurrently_published_generation() {
    let r = partial_base();
    let fix = supplement(&r);
    let meta = metadata(&r);
    let newer = format!("DIR=g-new\nCOMMIT={}\n", "a".repeat(40));
    fs::create_dir(meta.with_extension("").join("g-new")).unwrap();
    fs::write(r.pool.root().join("new-meta"), &newer).unwrap();
    executable(
        &r.rsync,
        &format!(
            r#"#!/bin/sh
set -eu
if [ "$1" = "--version" ]; then exec rsync "$@"; fi
rsync "$@"
mv "$HOME/new-meta" '{}'
"#,
            meta.display()
        ),
    );
    assert_eq!(fs::read(sync(&r).join("one/active")).unwrap(), b"one");
    assert_eq!(fs::read_to_string(meta).unwrap(), newer);
    assert!(!fix.exists(), "stale generation must not be completed");
}

#[test]
fn restored_files_do_not_cache_missing_symlinks_or_hidden_index_edits() {
    let r = SyncRepo::new();
    let link = r.repo.join("one/link");
    symlink("active", &link).unwrap();
    r.git(&["add", "."]);
    r.git(&["commit", "-qm", "link"]);
    fs::remove_file(&link).unwrap();
    sync(&r);
    let fix = supplement(&r);
    r.git(&["restore", "."]);
    assert_eq!(
        fs::read_link(sync(&r).join("one/link")).unwrap(),
        PathBuf::from("active")
    );
    assert!(!fix.exists());
    let r = partial_base();
    r.git(&["update-index", "--assume-unchanged", "one/active"]);
    fs::write(r.repo.join("one/active"), "hidden").unwrap();
    assert_eq!(fs::read(sync(&r).join("one/active")).unwrap(), b"hidden");
    assert!(!supplement(&r).exists());
}
