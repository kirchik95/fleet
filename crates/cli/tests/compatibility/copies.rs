//! A copy holds exactly the files of its source, also after a lost connection.
use super::{CLI, Pool, SyncRepo, executable};
use serde_json::Value;
use std::fs;
use std::path::PathBuf;

/// The connection breaks off while the worker reads the list of the script with `marker`: the
/// script gets the first `bytes` of it and goes on, and the client sees the code of a lost SSH.
fn cut_list(pool: &Pool, marker: &str, bytes: usize) {
    let ssh = include_str!("../fixtures/ssh.sh");
    let cut = format!(
        "case \"$*\" in *'{marker}'*)\n  head -c {bytes} | /bin/sh -c \"$*\"\n  touch \"$FLEET_FAKE_ROOT/cut\"\n  exit 255 ;;\nesac\nexec /bin/sh"
    );
    executable(&pool.root().join("ssh"), &ssh.replace("exec /bin/sh", &cut));
}

/// Restores the connection. Fails if the script never ran.
fn reconnect(pool: &Pool) {
    fs::remove_file(pool.root().join("workers/cut")).expect("the list was never sent");
    executable(&pool.root().join("ssh"), include_str!("../fixtures/ssh.sh"));
}

fn isolated(r: &SyncRepo) -> (PathBuf, bool) {
    let result = r
        .pool
        .isolated_sync(&r.repo, "w1:~/fleet-work/repo", &r.rsync);
    let remote = PathBuf::from(result["remote"].as_str().unwrap());
    (remote, result["base_hit"] == true)
}

#[test]
fn a_cut_list_of_local_files_never_becomes_a_base() {
    // Nothing, a part of a line, one of two lines, and everything but the last line end.
    for bytes in [0, 5, 10, 19] {
        let r = SyncRepo::new();
        for file in ["secret1", "secret2"] {
            fs::write(r.repo.join(file), "not committed").unwrap();
        }
        cut_list(&r.pool, "mv -f \"$META\"", bytes);
        assert!(isolated(&r).0.join("secret2").is_file());
        reconnect(&r.pool);
        for file in ["secret1", "secret2"] {
            fs::remove_file(r.repo.join(file)).unwrap();
        }
        let (copy, _) = isolated(&r);
        for file in ["secret1", "secret2"] {
            assert!(!copy.join(file).exists(), "{file} after {bytes} bytes");
        }
        assert!(isolated(&r).1, "a complete list still gives a base");
    }
}

#[test]
fn a_cut_list_of_removed_files_leaves_none_of_them_in_the_copy() {
    for bytes in [0, 5, 11] {
        let r = SyncRepo::new();
        isolated(&r);
        r.git(&["rm", "-q", "one/active", "two/active"]);
        r.git(&["commit", "-qm", "remove both"]);
        // The first line has 11 bytes: `one/active` and the line end.
        cut_list(&r.pool, "rmdir \"$RDIR\"", bytes);
        let (copy, _) = isolated(&r);
        reconnect(&r.pool);
        for file in ["one/active", "two/active"] {
            assert!(!copy.join(file).exists(), "{file} after {bytes} bytes");
        }
        assert!(copy.join("root255").is_file());
        let (copy, base) = isolated(&r);
        assert!(base && !copy.join("one/active").exists());
    }
}

/// Two launches in one second can choose the same name. The directory belongs to the first one.
#[test]
fn an_isolated_copy_takes_another_name_if_somebody_has_the_directory() {
    for (reference, names, ok) in [
        (false, 1, true),
        (true, 1, true),
        (true, 3, true),
        (false, 99, false),
    ] {
        let r = SyncRepo::new();
        let ssh = include_str!("../fixtures/ssh.sh");
        let take = format!(
            r#"name=$(printf %s "$*" | grep -o 'fleet-work/repo-[0-9]*-[0-9a-f]*' | head -n 1)
case "$*" in *ISOLATED=1*)
  echo x >> "$FLEET_FAKE_ROOT/asked"
  if [ $(wc -l < "$FLEET_FAKE_ROOT/asked") -le {names} ]; then
    mkdir -p "$HOME/$name"; echo mine > "$HOME/$name/keep"
  fi ;;
esac
exec /bin/sh"#
        );
        executable(
            &r.pool.root().join("ssh"),
            &ssh.replace("exec /bin/sh", &take),
        );
        let mut cmd = r.pool.cmd(CLI);
        cmd.env("FLEET_RSYNC", &r.rsync)
            .args(["--json", "sync", r.repo.to_str().unwrap()])
            .args(["w1:~/fleet-work/repo", "--isolated"])
            .args(if reference {
                ["--ref", "HEAD"].as_slice()
            } else {
                &["--git"]
            });
        let out = cmd.output().unwrap();
        let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(reply["ok"], ok, "{reply}");
        let work = r.pool.root().join("workers/w1/fleet-work");
        let dirs: Vec<_> = fs::read_dir(work)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        let (taken, copies): (Vec<_>, Vec<_>) = dirs.iter().partition(|d| d.join("keep").exists());
        for dir in &taken {
            assert_eq!(fs::read_dir(dir).unwrap().count(), 1, "{dir:?}");
        }
        if ok {
            assert_eq!((taken.len(), copies.len()), (names, 1), "{dirs:?}");
            assert_eq!(reply["remote"], copies[0].to_str().unwrap());
            assert!(copies[0].join("root255").is_file());
        } else {
            assert!(copies.is_empty() && taken.len() < 10, "{dirs:?}");
            let error = reply["error"].as_str().unwrap();
            assert!(error.starts_with("Directory already exists"), "{error}");
        }
    }
}

#[test]
fn a_cut_list_of_files_removes_nothing_from_a_shared_copy() {
    let r = SyncRepo::new();
    let sync = |code: i32| {
        let out = r
            .pool
            .cmd(CLI)
            .env("FLEET_RSYNC", &r.rsync)
            .args(["--json", "sync", "repo", "w1:~/fleet-work/shared", "--git"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code), "{out:?}");
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    sync(0);
    let copy = r.pool.worker().join("fleet-work/shared");
    fs::remove_file(r.repo.join("two/active")).unwrap();
    fs::write(r.repo.join("new"), "new").unwrap();
    for bytes in [0, 100] {
        cut_list(&r.pool, "PRUNED=", bytes);
        sync(1);
        reconnect(&r.pool);
        for file in ["one/active", "root0", "root255", "new"] {
            assert!(copy.join(file).is_file(), "{file} after {bytes} bytes");
        }
    }
    sync(0);
    assert!(!copy.join("two/active").exists());
    assert!(copy.join("one/active").is_file());
}

#[test]
fn a_ref_sync_replaces_files_of_another_commit_of_the_same_second() {
    let r = SyncRepo::new();
    let commit = |text: &str| {
        fs::write(r.repo.join("one/active"), text).unwrap();
        let out = r
            .pool
            .cmd("git")
            .current_dir(&r.repo)
            .env("GIT_COMMITTER_DATE", "1700000000 +0000")
            .args(["commit", "-qam", text])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    };
    let sync = |extra: &[&str]| {
        let target = "w1:~/fleet-work/shared";
        let out = r
            .pool
            .cmd(CLI)
            .env("FLEET_RSYNC", &r.rsync)
            .args(["--json", "sync", "repo", target, "--ref", "HEAD"])
            .args(extra)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let file = r.pool.worker().join("fleet-work/shared/one/active");
    commit("ONE");
    sync(&[]);
    assert_eq!(fs::read_to_string(&file).unwrap(), "ONE");
    commit("TWO");
    // The preview names the file, too.
    let preview = sync(&["--dry-run"]);
    assert!(preview.to_string().contains("one/active"), "{preview}");
    assert_eq!(fs::read_to_string(&file).unwrap(), "ONE");
    sync(&[]);
    assert_eq!(fs::read_to_string(&file).unwrap(), "TWO");
    commit("SIX");
    sync(&["--delete"]);
    assert_eq!(fs::read_to_string(&file).unwrap(), "SIX");
}
