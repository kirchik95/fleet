//! `--ref --isolated` with a base on the worker must give the same tree as a whole archive.
use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::MetadataExt;

const EXCLUDED: [&str; 3] = [".env", ".pem", "skip"];
/// The worker finishes, but its answer is lost. Both ends of rsync talk all the time, so there
/// only the result can get lost.
const LOSE_ANSWER: &str = "case \"$*\" in *'rsync --server'*) /bin/sh -c \"$*\" ;; \
     *) /bin/sh -c \"$*\" > /dev/null ;; esac; exit 255";

#[derive(Clone, PartialEq, Debug)]
enum Node {
    File(Vec<u8>),
    Program(Vec<u8>),
    Link(String),
}
type Files = BTreeMap<String, Node>;
/// Path, kind with permissions, time, contents.
type Listing = BTreeMap<String, (String, i64, Vec<u8>)>;

struct Repo {
    pool: Pool,
    dir: PathBuf,
    commits: u32,
}

impl Repo {
    fn new() -> Self {
        let pool = Pool::new();
        let dir = pool.root().join("repo");
        fs::create_dir(&dir).unwrap();
        // Each kind of remote program leaves a line, so a test can count connections.
        let log = pool.root().join("calls");
        let ssh = include_str!("../fixtures/ssh.sh").replace(
            "exec /bin/sh",
            &format!(
                "case \"$*\" in *'rsync --server'*) echo rsync ;; *) echo ssh ;; esac >> '{}'\n\
                 [ ! -x \"$HOME/../fault\" ] || . \"$HOME/../fault\"\nexec /bin/sh",
                log.display()
            ),
        );
        executable(&pool.root().join("ssh"), &ssh);
        let repo = Self {
            pool,
            dir,
            commits: 0,
        };
        repo.git(&["init", "-q", "-b", "main"]);
        repo
    }

    fn git(&self, args: &[&str]) -> String {
        let out = self
            .pool
            .cmd("git")
            .current_dir(&self.dir)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    /// Write a commit without a working tree: it can hold names that the local disk merges.
    fn commit(&mut self, files: &Files) -> String {
        self.commits += 1;
        self.commit_at(files, 1_700_000_000 + i64::from(self.commits) * 60)
    }

    fn commit_at(&mut self, files: &Files, time: i64) -> String {
        let mut input = format!(
            "commit refs/heads/main\ncommitter T <t@example.invalid> {time} +0000\ndata 1\nc\ndeleteall\n"
        )
        .into_bytes();
        for (path, node) in files {
            let (mode, body) = match node {
                Node::File(body) => ("100644", body.as_slice()),
                Node::Program(body) => ("100755", body.as_slice()),
                Node::Link(target) => ("120000", target.as_bytes()),
            };
            let name = path
                .replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('\n', "\\n");
            input.extend(format!("M {mode} inline \"{name}\"\ndata {}\n", body.len()).bytes());
            input.extend(body);
            input.push(b'\n');
        }
        let mut child = self
            .pool
            .cmd("git")
            .current_dir(&self.dir)
            // On a Mac a new repository ignores case.
            .args(["-c", "core.ignorecase=false"])
            .args(["fast-import", "--quiet", "--force"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(&input).unwrap();
        assert!(child.wait().unwrap().success());
        self.git(&["rev-parse", "main"])
    }

    fn command(&self, args: &[&str]) -> Command {
        let _ = fs::remove_file(self.pool.root().join("calls"));
        let mut cmd = self.pool.cmd(CLI);
        cmd.env("FLEET_REF_CALL_MS", "0")
            .args(["--json", "sync", self.dir.to_str().unwrap()])
            .args(args);
        cmd
    }

    fn sync(&self, args: &[&str]) -> Value {
        let out = self.command(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn copy(&self, commit: &str) -> Value {
        self.sync(&["w1:~/fleet-work/repo", "--isolated", "--ref", commit])
    }

    /// A destination that Fleet cannot clean up never uses a base for a commit.
    fn whole(&self, commit: &str) -> Value {
        let reply = self.sync(&["w1:~/build/repo", "--isolated", "--ref", commit]);
        assert!(reply.get("base_hit").is_none(), "{reply}");
        reply
    }

    fn calls(&self) -> Vec<String> {
        let calls = fs::read_to_string(self.pool.root().join("calls")).unwrap_or_default();
        calls.lines().map(str::to_owned).collect()
    }

    fn bases(&self) -> PathBuf {
        self.pool.state().join("sync/bases")
    }

    /// Run `script` before each remote command. `$*` is the command. The programs of
    /// `programs` hide those of the worker.
    fn fault(&self, script: &str, programs: &[(&str, &str)]) {
        let workers = self.pool.root().join("workers");
        let bin = workers.join("bin");
        let _ = fs::remove_dir_all(&bin);
        fs::create_dir(&bin).unwrap();
        for (name, body) in programs {
            executable(&bin.join(name), &format!("#!/bin/sh\n{body}\n"));
        }
        let path = format!("PATH='{}':$PATH; export PATH\n", bin.display());
        executable(&workers.join("fault"), &(path + script));
    }

    fn no_fault(&self) {
        fs::remove_file(self.pool.root().join("workers/fault")).unwrap();
    }

    /// The script for `fault` that ends the remote command number `step` of a launch with `end`.
    fn cut(&self, step: usize, end: &str) -> String {
        let count = self.pool.root().join("count");
        let _ = fs::remove_file(&count);
        format!(
            "echo x >> '{0}'\nif [ $(wc -l < '{0}') = {step} ]; then {end}; fi\n",
            count.display()
        )
    }

    /// Lose the connection while the worker saves a base: the client gets what the worker said
    /// until then. The worker waits before or after the copy until `finish_save`.
    fn hold_save(&self, before: bool) {
        for name in ["held", "release", "done", "answer"] {
            let _ = fs::remove_file(self.pool.root().join(name));
        }
        let root = self.pool.root().display();
        // If the test fails before `finish_save`, these processes must not wait for ever.
        let wait = |files: &str| {
            format!(
                "n=0; while [ $n -lt 6000 ] && [ -d '{root}' ] && {files}; \
                 do sleep 0.01; n=$((n + 1)); done"
            )
        };
        let hold = format!(
            "touch '{root}/held'; {}; [ -e '{root}/release' ] || exit 1",
            wait(&format!("[ ! -e '{root}/release' ]"))
        );
        let started = wait(&format!("[ ! -e '{root}/held' ] && [ ! -e '{root}/done' ]"));
        let (first, last) = if before { (&*hold, ":") } else { (":", &*hold) };
        let cp = format!(
            r#"for a; do dst=$a; done
case "$dst" in */sync/bases/*.tmp.*) ;; *) exec /bin/cp "$@" ;; esac
{first}
/bin/cp "$@" || exit 1
{last}"#
        );
        let script = format!(
            r#"case "$*" in *'mv -f "$META"'*)
  exec 3<&0
  {{ /bin/sh -c "$*" <&3 > '{root}/answer' 2>&1; touch '{root}/done'; }} > /dev/null 2>&1 &
  {started}
  cat '{root}/answer'
  exit 255 ;;
esac
"#
        );
        self.fault(&script, &[("cp", &cp)]);
    }

    /// Did a launch start to save a base? Then the worker is ready with it now.
    fn finish_save(&self) -> bool {
        let root = self.pool.root();
        self.no_fault();
        fs::write(root.join("release"), "").unwrap();
        let held = root.join("held").exists();
        let end = Instant::now() + Duration::from_secs(60);
        while held && !root.join("done").exists() {
            assert!(Instant::now() < end);
            thread::sleep(Duration::from_millis(5));
        }
        held
    }

    /// A long series must not fill the disk. The worker keeps old bases for five minutes and
    /// the lock of a dead launch for ten.
    fn tidy(&self) {
        for name in ["fleet-work", "build"] {
            let _ = fs::remove_dir_all(self.pool.worker().join(name));
        }
        for root in fs::read_dir(self.bases()).into_iter().flatten().flatten() {
            let meta = fs::read_to_string(root.path().with_extension("meta")).unwrap_or_default();
            for entry in fs::read_dir(root.path()).into_iter().flatten().flatten() {
                let name = entry.file_name().into_string().unwrap();
                if name == ".ref.tmp.lock" || !meta.contains(&format!("DIR={name}\n")) {
                    let _ = fs::remove_dir_all(entry.path());
                }
            }
        }
    }

    /// The commit of every base on the worker.
    fn seeded(&self) -> Vec<String> {
        let mut found: Vec<_> = fs::read_dir(self.bases())
            .into_iter()
            .flatten()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "meta"))
            .map(|p| {
                let meta = fs::read_to_string(p).unwrap();
                let line = meta.lines().find_map(|s| s.strip_prefix("COMMIT="));
                line.unwrap().to_owned()
            })
            .collect();
        found.sort();
        found
    }

    /// The current generation of the only base.
    fn base(&self) -> PathBuf {
        let entries = fs::read_dir(self.bases()).unwrap();
        let metas: Vec<_> = entries
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "meta"))
            .collect();
        assert_eq!(metas.len(), 1, "{metas:?}");
        let meta = fs::read_to_string(&metas[0]).unwrap();
        metas[0]
            .with_extension("")
            .join(meta.lines().next().unwrap().strip_prefix("DIR=").unwrap())
    }
}

fn hit(reply: &Value) -> bool {
    reply["base_hit"] == true
}

fn listing(root: &Path) -> Listing {
    fn walk(root: &Path, dir: &Path, out: &mut Listing) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = path.symlink_metadata().unwrap();
            let name = path.strip_prefix(root).unwrap().to_str().unwrap();
            let mode = meta.mode() & 0o7777;
            let (kind, body) = if meta.is_symlink() {
                let target = fs::read_link(&path).unwrap();
                ("link".to_owned(), target.to_str().unwrap().into())
            } else if meta.is_dir() {
                walk(root, &path, out);
                (format!("dir {mode:o}"), Vec::new())
            } else {
                (format!("file {mode:o}"), fs::read(&path).unwrap())
            };
            out.insert(name.to_owned(), (kind, meta.mtime(), body));
        }
    }
    let mut out = Listing::new();
    walk(root, root, &mut out);
    out
}

fn remote(reply: &Value) -> Listing {
    listing(Path::new(reply["remote"].as_str().unwrap()))
}

/// The copy that the documentation promises, without any help from Git or rsync.
fn expected(files: &Files, time: i64, excluded: impl Fn(&str) -> bool) -> Listing {
    let mut out = Listing::new();
    // Fleet jobs run these tests with another umask.
    let probe = tempfile::tempdir().unwrap();
    fs::create_dir(probe.path().join("dir")).unwrap();
    let mask = fs::metadata(probe.path().join("dir")).unwrap().mode() & 0o775;
    let program = format!("file {mask:o}");
    let plain = format!("file {:o}", mask & 0o664);
    'files: for (path, node) in files {
        for (at, _) in path.match_indices('/') {
            if excluded(path[..at].rsplit('/').next().unwrap()) {
                continue 'files;
            }
            let dir = (format!("dir {mask:o}"), time, Vec::new());
            out.insert(path[..at].into(), dir);
        }
        if excluded(path.rsplit('/').next().unwrap()) {
            continue;
        }
        let (kind, body) = match node {
            Node::File(body) => (plain.as_str(), body.clone()),
            Node::Program(body) => (program.as_str(), body.clone()),
            Node::Link(target) => ("link", target.clone().into_bytes()),
        };
        out.insert(path.clone(), (kind.into(), time, body));
    }
    out
}

fn default_exclusion(name: &str) -> bool {
    name == ".env" || name.starts_with(".env.") || name.ends_with(".pem")
}

fn time_of(repo: &Repo, commit: &str) -> i64 {
    repo.git(&["show", "-s", "--format=%ct", commit])
        .parse()
        .unwrap()
}

fn plain(count: usize) -> Files {
    (0..count)
        .map(|i| {
            let node = Node::File(format!("file {i}\n").into_bytes());
            (format!("d{}/f{i:03}", i % 9), node)
        })
        .collect()
}

fn file(body: &str) -> Node {
    Node::File(body.into())
}

#[test]
fn a_ref_copy_starts_from_a_base_and_equals_the_archive() {
    let mut r = Repo::new();
    let mut files = plain(270);
    files.insert("run me.sh".into(), Node::Program(b"#!/bin/sh\n".to_vec()));
    files.insert("link".into(), Node::Link("d1/f001".into()));
    files.insert("swap".into(), Node::Link("d1".into()));
    files.insert("gone/deep/file".into(), file("x"));
    files.insert("Case/name".into(), file("case"));
    files.insert("keys/server.pem".into(), file("secret"));
    files.insert("empty".into(), file(""));
    let first = r.commit(&files);
    let check = |r: &Repo, reply: &Value, files: &Files, commit: &str| {
        let copy = remote(reply);
        assert_eq!(copy, expected(files, time_of(r, commit), default_exclusion));
        assert_eq!(copy, remote(&r.whole(commit)));
        assert_eq!(reply["commit"], commit);
        assert_eq!(reply["ref_sha"], commit);
        assert_eq!(reply["dirty"], false);
        assert_eq!(reply["mode"], "ref");
    };

    let cold = r.copy(&first);
    assert!(!hit(&cold), "{cold}");
    assert_eq!(r.calls(), ["ssh", "rsync", "ssh"]);
    check(&r, &cold, &files, &first);

    let warm = r.copy(&first);
    assert!(hit(&warm), "{warm}");
    assert_eq!(warm["base_applied_in_prepare"], true);
    assert_eq!(warm["stats"], "0 files transferred (warm base)");
    assert_eq!(r.calls(), ["ssh"]);
    check(&r, &warm, &files, &first);

    // Same size, new contents. Kinds, names and permissions change too.
    files.insert("d0/f000".into(), file("FILE 0\n"));
    files.insert("run me.sh".into(), file("#!/bin/sh\n"));
    files.insert("d1/f001".into(), Node::Program(b"file 1\n".to_vec()));
    files.insert("link".into(), file("d1/f001"));
    files.remove("swap");
    files.insert("swap/inside".into(), file("dir"));
    files.remove("gone/deep/file");
    files.insert("gone".into(), Node::Link("nowhere".into()));
    files.remove("Case/name");
    files.insert("case/NAME".into(), file("case"));
    files.insert("-n 'quoted\" $x`\\ é".into(), file("odd name"));
    files.remove("empty");
    files.insert("d2/new empty".into(), file(""));
    files.insert("-p/.env.local".into(), file("secret"));
    let second = r.commit(&files);
    let moved = r.copy(&second);
    assert!(hit(&moved), "{moved}");
    assert!(moved.get("base_applied_in_prepare").is_none(), "{moved}");
    assert_eq!(r.calls(), ["ssh", "ssh", "rsync", "ssh"]);
    check(&r, &moved, &files, &second);
    // Few changes do not replace the base.
    assert_eq!(r.seeded(), [first.as_str()]);

    // Only deletions need no transfer.
    files.remove("d3/f003");
    files.insert("d0/f000".into(), file("file 0\n"));
    let third = r.commit(
        &plain(270)
            .into_iter()
            .filter(|(p, _)| p != "d3/f003")
            .collect(),
    );
    let fewer = r.copy(&third);
    assert!(hit(&fewer), "{fewer}");
    assert_eq!(r.calls(), ["ssh", "ssh"]);
    let left: Files = plain(270)
        .into_iter()
        .filter(|(p, _)| p != "d3/f003")
        .collect();
    check(&r, &fewer, &left, &third);
}

#[test]
fn a_ref_copy_keeps_the_base_of_ordinary_syncs_and_moves_its_own_forward() {
    let mut r = Repo::new();
    let mut files = plain(300);
    let first = r.commit(&files);
    r.git(&["checkout", "-q", "--detach", &first]);
    let ordinary = || r.sync(&["w1:~/fleet-work/repo", "--isolated", "--git"]);
    assert!(!hit(&ordinary()));
    assert_eq!(r.seeded(), [first.as_str()]);
    // The first launch with --ref finds the base of the working tree.
    let reply = r.copy(&first);
    assert_eq!(reply["base_applied_in_prepare"], true, "{reply}");
    assert_eq!(remote(&reply), remote(&r.whole(&first)));
    assert_eq!(r.seeded(), [first.as_str()]);

    for i in 0..40 {
        files.insert(format!("d{}/f{i:03}", i % 9), file("changed\n"));
    }
    let second = r.commit(&files);
    let reply = r.copy(&second);
    assert!(hit(&reply), "{reply}");
    assert_eq!(remote(&reply), remote(&r.whole(&second)));
    let mut both = vec![first.clone(), second.clone()];
    both.sort();
    assert_eq!(r.seeded(), both, "a large change gets its own base");
    assert_eq!(r.copy(&second)["base_applied_in_prepare"], true);
    // An ordinary sync still finds the working tree in one call.
    let reply = r.sync(&["w1:~/fleet-work/repo", "--isolated", "--git"]);
    assert_eq!(reply["base_applied_in_prepare"], true, "{reply}");
    assert_eq!(r.calls(), ["ssh"]);

    // The older commit is still exact in the ordinary base, and never replaces the newer one.
    for i in 40..80 {
        files.insert(format!("d{}/f{i:03}", i % 9), file("changed\n"));
    }
    let old = r.commit_at(&files, 1_600_000_000);
    let reply = r.copy(&old);
    assert!(hit(&reply), "{reply}");
    assert_eq!(remote(&reply), remote(&r.whole(&old)));
    assert_eq!(r.seeded(), both);

    // The same is true for an old commit that has almost nothing in common with the base.
    for i in 0..300 {
        files.insert(format!("d{}/f{i:03}", i % 9), file("other\n"));
    }
    let far = r.commit_at(&files, 1_500_000_000);
    let reply = r.copy(&far);
    assert!(!hit(&reply), "{reply}");
    assert_eq!(remote(&reply), remote(&r.whole(&far)));
    assert_eq!(r.seeded(), both);
    assert_eq!(r.copy(&second)["base_applied_in_prepare"], true);
}

/// Then the worker copies the base, removes the files and saves the next base in one call.
#[test]
fn a_ref_copy_with_many_deletions_only_saves_the_next_base() {
    let mut r = Repo::new();
    let mut files = plain(320);
    let first = r.commit(&files);
    files.retain(|path, _| !path.starts_with("d1/"));
    let second = r.commit(&files);
    r.copy(&first);
    for calls in [2, 1] {
        let reply = r.copy(&second);
        assert!(hit(&reply), "{reply}");
        assert_eq!(r.calls(), vec!["ssh"; calls]);
        assert_eq!(remote(&reply), remote(&r.whole(&second)));
        assert_eq!(r.seeded(), [second.as_str()]);
    }
}

/// Simultaneous launches after a new commit: one of them saves the next base.
#[test]
fn parallel_ref_copies_are_exact_and_save_one_base() {
    parallel_ref_copies(None);
}

/// With `mkdir` of uutils 0.10.0 several callers can create one directory.
#[test]
fn parallel_ref_copies_save_one_base_when_mkdir_lets_everybody_in() {
    parallel_ref_copies(Some(
        r#"for a; do last=$a; done
case "$last" in */.ref.tmp.lock) /bin/mkdir "$@" 2>/dev/null; exit 0 ;; esac
exec /bin/mkdir "$@""#,
    ));
}

fn parallel_ref_copies(mkdir: Option<&str>) {
    let mut r = Repo::new();
    if let Some(mkdir) = mkdir {
        r.fault("", &[("mkdir", mkdir)]);
    }
    let mut files = plain(300);
    let first = r.commit(&files);
    let run = |commit: &str| -> Vec<Value> {
        thread::scope(|s| {
            let jobs: Vec<_> = (0..6).map(|_| s.spawn(|| r.copy(commit))).collect();
            jobs.into_iter().map(|j| j.join().unwrap()).collect()
        })
    };
    let generations = || -> usize {
        let entries = fs::read_dir(r.bases()).unwrap();
        let dirs = entries.map(|e| e.unwrap().path()).filter(|p| p.is_dir());
        dirs.flat_map(|p| fs::read_dir(p).unwrap())
            .filter(|e| {
                let name = e.as_ref().unwrap().file_name();
                name.to_str().unwrap().starts_with("g-")
            })
            .count()
    };
    let want = expected(&files, time_of(&r, &first), default_exclusion);
    for reply in run(&first) {
        assert_eq!(remote(&reply), want);
    }
    assert_eq!(generations(), 1);
    for i in 0..50 {
        files.insert(format!("d{}/f{i:03}", i % 9), file("changed\n"));
    }
    let mut r2 = r;
    let second = r2.commit(&files);
    let r = r2;
    let want = expected(&files, time_of(&r, &second), default_exclusion);
    thread::scope(|s| {
        let jobs: Vec<_> = (0..6).map(|_| s.spawn(|| r.copy(&second))).collect();
        for job in jobs {
            let reply = job.join().unwrap();
            assert!(hit(&reply), "{reply}");
            assert_eq!(remote(&reply), want);
        }
    });
    let entries = fs::read_dir(r.base().parent().unwrap()).unwrap();
    let names: BTreeSet<_> = entries
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.starts_with("g-") || n.ends_with("lock"))
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
    assert_eq!(r.seeded(), [second]);
}

/// A launch that died while it saved a base leaves its lock. For ten minutes later
/// launches save no base.
#[test]
fn a_launch_removes_the_old_lock_of_a_dead_one() {
    let mut r = Repo::new();
    let mut files = plain(270);
    let first = r.commit(&files);
    for i in 0..50 {
        files.insert(format!("d{}/f{i:03}", i % 9), file("changed\n"));
    }
    let second = r.commit(&files);
    r.copy(&first);
    let lock = r.base().parent().unwrap().join(".ref.tmp.lock");
    fs::create_dir(&lock).unwrap();
    fs::write(lock.join("owner"), "").unwrap();
    r.copy(&second);
    assert_eq!(r.seeded(), [first.as_str()]);
    let old = std::time::SystemTime::now() - Duration::from_secs(660);
    let dir = fs::File::open(&lock).unwrap();
    dir.set_modified(old).unwrap();
    r.copy(&second);
    assert_eq!(r.seeded(), [second.as_str()]);
    assert!(!lock.exists());
}

#[test]
fn a_damaged_or_unproven_base_never_reaches_a_ref_copy() {
    let mut r = Repo::new();
    let mut files = plain(270);
    files.insert("tool".into(), Node::Program(b"tool".to_vec()));
    let first = r.commit(&files);
    files.insert("d0/f000".into(), file("second\n"));
    let second = r.commit(&files);
    type Damage = fn(&Path);
    let damage: [(&str, Damage); 9] = [
        ("other bytes, same size and time", |base| {
            let path = base.join("d4/f004");
            let time = fs::metadata(&path).unwrap().modified().unwrap();
            fs::write(&path, "FILE 4\n").unwrap();
            let file = fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(time).unwrap();
        }),
        ("truncated file", |base| {
            fs::write(base.join("d4/f004"), "").unwrap();
        }),
        ("missing file", |base| {
            fs::remove_file(base.join("d4/f004")).unwrap();
        }),
        ("extra file", |base| {
            fs::write(base.join("d4/extra"), "x").unwrap();
        }),
        ("lost permission to execute", |base| {
            let mode = fs::Permissions::from_mode(0o644);
            fs::set_permissions(base.join("tool"), mode).unwrap();
        }),
        // The second commit changes d0/f000.
        ("directory instead of a file", |base| {
            fs::remove_file(base.join("d0/f000")).unwrap();
            fs::create_dir_all(base.join("d0/f000/deep/er")).unwrap();
        }),
        ("link instead of a directory", |base| {
            fs::rename(base.join("d0"), base.join("d1/d0")).unwrap();
            std::os::unix::fs::symlink("d1/d0", base.join("d0")).unwrap();
        }),
        ("closed directory", |base| {
            fs::set_permissions(base.join("d4"), fs::Permissions::from_mode(0o000)).unwrap();
        }),
        ("empty generation", |base| {
            fs::remove_dir_all(base).unwrap();
            fs::create_dir(base).unwrap();
        }),
    ];
    for (name, damage) in damage {
        for commit in [&first, &second] {
            for used in [false, true] {
                let _ = fs::remove_dir_all(r.bases());
                assert!(!hit(&r.copy(&first)));
                if used {
                    // The base passed the comparison once. Damage after it must show too.
                    assert!(hit(&r.copy(&first)));
                }
                let base = r.base();
                damage(&base);
                let reply = r.copy(commit);
                let _ = fs::set_permissions(base.join("d4"), fs::Permissions::from_mode(0o755));
                assert!(!hit(&reply), "{name}: {reply}");
                assert_eq!(remote(&reply), remote(&r.whole(commit)), "{name}");
                assert_eq!(r.seeded(), [commit.as_str()], "{name}");
                let reply = r.copy(commit);
                assert!(hit(&reply), "{name}: {reply}");
                assert_eq!(remote(&reply), remote(&r.whole(commit)), "{name}");
            }
        }
    }
}

/// Git calls these working trees clean, but their bytes or permissions are not those of HEAD.
#[test]
fn a_ref_copy_rejects_a_base_with_hidden_changes_of_the_working_tree() {
    for case in ["filter", "mode"] {
        let mut r = Repo::new();
        let mut files = plain(270);
        files.insert("notes".into(), file("abc\n"));
        let commit = r.commit(&files);
        r.git(&["reset", "-q", "--hard", &commit]);
        let attributes = r.dir.join(".git/info/attributes");
        if case == "filter" {
            fs::create_dir_all(attributes.parent().unwrap()).unwrap();
            r.git(&["config", "filter.up.clean", "tr A-Z a-z"]);
            fs::write(&attributes, "notes filter=up\n").unwrap();
            fs::write(r.dir.join("notes"), "ABC\n").unwrap();
            let notes = fs::File::options().write(true).open(r.dir.join("notes"));
            let past = std::time::SystemTime::now() - Duration::from_secs(60);
            notes.unwrap().set_modified(past).unwrap();
            r.git(&["add", "notes"]);
            // The index keeps the file clean after the filter is gone.
            fs::remove_file(&attributes).unwrap();
        } else {
            r.git(&["config", "core.fileMode", "false"]);
            let mode = fs::Permissions::from_mode(0o755);
            fs::set_permissions(r.dir.join("notes"), mode).unwrap();
        }
        assert_eq!(r.git(&["status", "--porcelain"]), "", "{case}");
        let seed = r.sync(&["w1:~/fleet-work/repo", "--isolated", "--git"]);
        assert_eq!(seed["dirty"], false);
        assert_eq!(r.seeded(), [commit.as_str()], "{case}");
        for round in 0..2 {
            let reply = r.copy(&commit);
            assert_eq!(hit(&reply), round == 1, "{case}: {reply}");
            let want = expected(&files, time_of(&r, &commit), default_exclusion);
            assert_eq!(remote(&reply), want, "{case}");
        }
    }
}

#[test]
fn a_ref_copy_sends_the_archive_when_git_changes_its_contents() {
    let mut r = Repo::new();
    let mut files = plain(270);
    files.insert("version".into(), file("$Format:%H$ $Id$\n"));
    let first = r.commit(&files);
    assert!(!hit(&r.copy(&first)));
    assert!(hit(&r.copy(&first)));
    let exact = |r: &Repo, commit: &str, reuse: bool, case: &str| {
        let reply = r.copy(commit);
        assert_eq!(hit(&reply), reuse, "{case}: {reply}");
        assert_eq!(remote(&reply), remote(&r.whole(commit)), "{case}");
    };
    // From the commit itself, in either direction.
    for line in [
        "version export-subst",
        "d1 export-ignore",
        "d1/ export-ignore",
        "d1/f001 export-ignore",
        "version text eol=crlf",
        "version ident",
        "version working-tree-encoding=UTF-16LE",
        "* text=auto",
        "version filter=lfs",
    ] {
        let mut changed = files.clone();
        changed.insert(".gitattributes".into(), file(&format!("{line}\n")));
        let commit = r.commit(&changed);
        exact(&r, &commit, false, line);
        exact(&r, &first, true, line);
    }
    // A harmless setting keeps the base.
    let mut changed = files.clone();
    changed.insert(
        ".gitattributes".into(),
        file("*.md linguist-vendored\nversion -text\n"),
    );
    let commit = r.commit(&changed);
    exact(&r, &commit, true, "harmless");
    // From the settings of the client.
    let info = r.dir.join(".git/info/attributes");
    fs::create_dir_all(info.parent().unwrap()).unwrap();
    fs::write(&info, "version export-subst\n").unwrap();
    exact(&r, &first, false, "info/attributes");
    fs::remove_file(&info).unwrap();
    let global = r.pool.root().join("attributes");
    fs::write(&global, "d1 export-ignore\n").unwrap();
    r.git(&["config", "core.attributesFile", global.to_str().unwrap()]);
    exact(&r, &first, false, "global attributes");
    r.git(&["config", "--unset", "core.attributesFile"]);
    r.git(&["config", "core.autocrlf", "true"]);
    exact(&r, &first, false, "autocrlf");
    r.git(&["config", "--unset", "core.autocrlf"]);
    r.git(&["config", "tar.umask", "0077"]);
    exact(&r, &first, false, "tar.umask");
    r.git(&["config", "--unset", "tar.umask"]);
    exact(&r, &first, true, "defaults");
    r.git(&["replace", &first, &commit]);
    exact(&r, &first, false, "replace");
    r.git(&["replace", "-d", &first]);
    exact(&r, &first, true, "no replacement");
}

#[test]
fn a_ref_copy_sends_the_archive_for_unusual_trees_and_options() {
    let mut r = Repo::new();
    let base = plain(320);
    let first = r.commit(&base);
    r.copy(&first);
    assert!(hit(&r.copy(&first)));
    let sync = |r: &Repo, commit: &str, extra: &[&str]| {
        let args = [&["--isolated", "--ref", commit], extra].concat();
        let fast = r.sync(&[&["w1:~/fleet-work/repo"], &args[..]].concat());
        let whole = r.sync(&[&["w1:~/build/repo"], &args[..]].concat());
        assert!(!hit(&whole), "{whole}");
        assert_eq!(remote(&fast), remote(&whole), "{extra:?}");
        hit(&fast)
    };
    for name in ["a\nb", "tab\there", "._f", "D0/f999"] {
        let mut files = base.clone();
        files.insert(name.into(), file("x"));
        let commit = r.commit(&files);
        assert!(!sync(&r, &commit, &[]), "{name:?}");
    }
    // The disk of a Mac merges an excluded name with another one while the archive is unpacked.
    let extra = ["--exclude", "skip"];
    sync(&r, &first, &extra);
    assert!(sync(&r, &first, &extra));
    for (kept, excluded) in [("Skip/a", "skip/b"), (".ENV", ".env"), ("X/a", "x/.env")] {
        let mut files = base.clone();
        files.insert(kept.into(), file("kept"));
        files.insert(excluded.into(), file("excluded"));
        let commit = r.commit(&files);
        assert!(!sync(&r, &commit, &extra), "{kept} {excluded}");
    }
    let small = r.commit(&plain(20));
    assert!(!sync(&r, &small, &[]), "a small project");

    let mut files = base.clone();
    files.insert(".env".into(), file("A=1"));
    files.insert("env/.env.test".into(), file("A=1"));
    let commit = r.commit(&files);
    assert!(sync(&r, &commit, &[]));
    assert!(!sync(&r, &commit, &["--include-env"]));
    assert!(!sync(&r, &commit, &["--include-env"]));
    for (exclude, reuse) in [
        ("/d1", true),
        ("d1/", true),
        ("/f001", true),
        ("d1/f00*", true),
        ("f?01", false),
        ("**/f001", false),
        ("[d]1", false),
    ] {
        let extra = ["--exclude", exclude];
        assert!(!sync(&r, &commit, &extra), "{exclude}");
        assert_eq!(sync(&r, &commit, &extra), reuse, "{exclude}");
    }

    // A submodule is an empty directory in the archive.
    let index = r.pool.root().join("index");
    let tree = |args: &[&str]| {
        let out = r
            .pool
            .cmd("git")
            .current_dir(&r.dir)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    tree(&["read-tree", &first]);
    let entry = format!("160000,{first},module");
    tree(&["update-index", "--add", "--cacheinfo", &entry]);
    let id = tree(&["write-tree"]);
    let commit = tree(&["commit-tree", &id, "-m", "module"]);
    assert!(!sync(&r, &commit, &[]), "submodule");

    // The base names a commit that this clone does not have.
    let clone = r.pool.root().join("clone");
    let url = format!("file://{}", r.dir.display());
    r.git(&["branch", "-f", "side", &first]);
    r.git(&[
        "clone",
        "-q",
        "--depth=1",
        "--branch=side",
        &url,
        clone.to_str().unwrap(),
    ]);
    for entry in fs::read_dir(r.bases()).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "meta") {
            let meta = fs::read_to_string(&path).unwrap();
            fs::write(&path, meta.replace(&first, &"a".repeat(40))).unwrap();
        }
    }
    assert!(!sync(&r, &first, &[]), "unknown base commit");
    assert!(sync(&r, &first, &[]), "the launch saved a new base");

    // Other destinations and the preview work as before.
    let shared = ["w1:~/fleet-work/shared", "--ref", first.as_str()];
    let reply = r.sync(&[&shared[..], &["--delete"]].concat());
    fs::write(
        Path::new(reply["remote"].as_str().unwrap()).join("extra"),
        "",
    )
    .unwrap();
    let reply = r.sync(&[&shared[..], &["--delete"]].concat());
    assert!(!hit(&reply), "{reply}");
    assert_eq!(remote(&reply), remote(&r.whole(&first)));
    let preview = r.sync(&[
        "w1:~/fleet-work/repo",
        "--isolated",
        "--ref",
        &first,
        "--dry-run",
    ]);
    assert_eq!(preview["files_count"], 320, "{preview}");
    assert!(!hit(&preview));
}

#[test]
fn a_ref_copy_of_a_subdirectory_sends_the_archive() {
    let mut r = Repo::new();
    let mut files = plain(270);
    files.insert(".gitattributes".into(), file("d1/f001 export-ignore\n"));
    let commit = r.commit(&files);
    r.git(&["reset", "-q", "--hard", &commit]);
    let sub = r.dir.join("d1");
    for _ in 0..2 {
        let args = ["w1:~/fleet-work/sub", "--isolated", "--ref", &commit];
        let reply = r
            .pool
            .ok(&[&["sync", sub.to_str().unwrap()], &args[..]].concat());
        assert!(!hit(&reply), "{reply}");
        let copy = remote(&reply);
        assert_eq!(copy.len(), 29, "{copy:?}");
        assert!(copy.contains_key("f010"));
    }
}

/// Lose the connection at each step. A copy that Fleet reports must be complete, and the
/// next launch must work.
#[test]
fn a_lost_connection_never_leaves_a_partial_ref_copy() {
    let mut r = Repo::new();
    let mut files = plain(270);
    let first = r.commit(&files);
    for i in 0..40 {
        files.insert(format!("d{}/f{i:03}", i % 9), file("changed\n"));
    }
    let second = r.commit(&files);
    for commit in [&first, &second] {
        let steps = if commit == &first { 1 } else { 4 };
        for step in 1..=steps {
            for (name, end) in [
                ("before", "exit 255"),
                ("after", LOSE_ANSWER),
                (
                    "during",
                    "/bin/sh -c \"$*\" & sleep 0.03; kill -9 $!; wait; exit 255",
                ),
            ] {
                let _ = fs::remove_dir_all(r.bases());
                r.copy(&first);
                assert!(hit(&r.copy(&first)));
                r.fault(&r.cut(step, end), &[]);
                let args = ["w1:~/fleet-work/repo", "--isolated", "--ref", commit];
                let out = r.command(&args).output().unwrap();
                r.no_fault();
                let whole = remote(&r.whole(commit));
                let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
                if out.status.success() {
                    assert_eq!(remote(&reply), whole, "{name} {step}: {reply}");
                } else {
                    assert_eq!(reply["ok"], false, "{name} {step}: {reply}");
                }
                assert_eq!(remote(&r.copy(commit)), whole, "{name} {step}");
                let reply = r.copy(commit);
                assert!(hit(&reply), "{name} {step}: {reply}");
                assert_eq!(remote(&reply), whole, "{name} {step}");
            }
        }
    }
}

/// The first worker refuses the job after the copy, and the branch moves at that moment. The
/// second worker has a base of another commit, and must still get the first commit.
#[test]
fn a_refused_launch_gets_the_same_commit_on_the_next_worker() {
    let mut r = Repo::new();
    let worker = |name: &str| json!({"name":name,"max_jobs":2,"min_free_disk_gb":0.001});
    r.pool.catalog(json!([worker("w1"), worker("w2")]));
    let mut files = plain(270);
    let old = r.commit(&files);
    files.insert("d1/f001".into(), file("wanted\n"));
    files.remove("d2/f002");
    let wanted = r.commit(&files);
    files.insert("d1/f001".into(), file("later\n"));
    let later = r.commit(&files);
    r.copy(&wanted);
    r.sync(&["w2:~/fleet-work/repo", "--isolated", "--ref", &old]);
    let whole = remote(&r.whole(&wanted));
    r.git(&["update-ref", "refs/heads/main", &wanted]);
    // Only the bases stay, so every copy below belongs to the launch.
    for name in ["w1", "w2"] {
        fs::remove_dir_all(r.pool.root().join("workers").join(name).join("fleet-work")).unwrap();
    }

    let root = r.pool.root().display().to_string();
    executable(
        &r.pool.root().join("workers/fault"),
        &format!(
            r#"case "$*" in *"exec sh -s"*)
  echo "$host" >> '{root}/starts'
  if [ $(wc -l < '{root}/starts') = 1 ]; then
    cat > /dev/null
    git -C '{root}/repo' update-ref refs/heads/main {later}
    echo 'slots full' >&2
    exit 75
  fi ;;
esac
"#
        ),
    );
    let mut cmd = r.pool.cmd(CLI);
    cmd.env("FLEET_REF_CALL_MS", "0");
    let dir = r.dir.to_str().unwrap();
    cmd.args(["run", "--json", "--no-rex", "--keep", "--sync", dir])
        .args([
            "--ref",
            "main",
            "--",
            "grep -qx wanted d1/f001 && test ! -e d2/f002",
        ]);
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let starts = fs::read_to_string(r.pool.root().join("starts")).unwrap();
    let starts: Vec<_> = starts.lines().collect();
    assert_eq!(starts.len(), 2, "{starts:?}");
    assert_ne!(starts[0], starts[1]);
    let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(reply["host"], starts[1], "{reply}");
    assert_eq!(reply["commit"], wanted, "{reply}");
    assert_eq!(reply["dirty"], false, "{reply}");
    let copies = r
        .pool
        .root()
        .join("workers")
        .join(starts[1])
        .join("fleet-work");
    let copies: Vec<_> = fs::read_dir(copies)
        .unwrap()
        .map(|e| listing(&e.unwrap().path()))
        .collect();
    assert_eq!(copies, [whole], "{reply}");
}

/// Two more SSH calls take longer than a few small files. So a small project never gets slower
/// than without a base, also on a slow connection.
#[test]
fn a_ref_copy_of_a_small_project_avoids_more_calls() {
    let mut r = Repo::new();
    let mut files = plain(270);
    files.insert("big".into(), file(&"0123456789abcde\n".repeat(16 * 1024)));
    let first = r.commit(&files);
    files.insert("d0/f000".into(), file("second\n"));
    let second = r.commit(&files);
    r.copy(&first);
    let base = r.seeded();
    // 256 KB take 13 ms at 20 MB/s.
    for (call, reuse) in [("7", false), ("6", true)] {
        let args = ["w1:~/fleet-work/repo", "--isolated", "--ref", &second];
        let out = r.command(&args).env("FLEET_REF_CALL_MS", call).output();
        let reply: Value = serde_json::from_slice(&out.unwrap().stdout).unwrap();
        assert_eq!(hit(&reply), reuse, "{call}: {reply}");
        let calls: &[&str] = match reuse {
            true => &["ssh", "ssh", "rsync", "ssh"],
            false => &["ssh", "rsync"],
        };
        assert_eq!(r.calls(), calls);
        assert_eq!(r.seeded(), base);
        assert_eq!(remote(&reply), remote(&r.whole(&second)));
    }
    // The commit of the base needs one call at any speed.
    let args = ["w1:~/fleet-work/repo", "--isolated", "--ref", &first];
    let out = r.command(&args).env("FLEET_REF_CALL_MS", "60000").output();
    let reply: Value = serde_json::from_slice(&out.unwrap().stdout).unwrap();
    assert_eq!(reply["base_applied_in_prepare"], true, "{reply}");
}

/// Another launch can save a new base after this one has read the commit of the old one.
#[test]
fn a_ref_copy_starts_over_when_its_base_is_replaced() {
    let mut r = Repo::new();
    let mut files = plain(270);
    let first = r.commit(&files);
    files.insert("d0/f000".into(), file("second\n"));
    let second = r.commit(&files);
    r.copy(&first);
    let count = r.pool.root().join("count");
    for (times, reuse) in [(1, true), (2, false)] {
        let _ = fs::remove_file(&count);
        let fault = r.pool.root().join("workers/fault");
        executable(
            &fault,
            &format!(
                r#"case "$*" in *'SRC="$BASES'*)
  echo x >> '{0}'
  if [ $(wc -l < '{0}') -le {times} ]; then
    meta=$(ls "$HOME"/.local/state/fleet/sync/bases/*.meta)
    next=g-next$$
    old=$(sed -n 's/^DIR=//p' "$meta")
    cp -Rp "${{meta%.meta}}/$old" "${{meta%.meta}}/$next"
    sed "s/^DIR=.*/DIR=$next/" "$meta" > "$meta.new" && mv "$meta.new" "$meta"
  fi ;;
esac
"#,
                count.display()
            ),
        );
        let reply = r.copy(&second);
        fs::remove_file(&fault).unwrap();
        assert_eq!(hit(&reply), reuse, "{reply}");
        assert_eq!(remote(&reply), remote(&r.whole(&second)));
        let tries = fs::read_to_string(&count).unwrap().lines().count();
        assert_eq!(tries, 2, "{times}: {reply}");
    }
}

/// The worker must compare the copy that it hands over, not only the base that it came from.
#[test]
fn a_ref_copy_is_checked_after_the_copy_of_the_base() {
    let mut r = Repo::new();
    let mut files = plain(270);
    let first = r.commit(&files);
    files.insert("d0/f000".into(), file("second\n"));
    let second = r.commit(&files);
    for (name, before, after) in [
        // Somebody changes the base while cp reads it, and puts the file back.
        (
            "base",
            "echo wrong > \"$src/d4/f004\"",
            "echo file 4 > \"$src/d4/f004\"",
        ),
        ("copy", ":", "echo wrong > \"$dst/d4/f004\""),
        ("link", ":", "ln -sf f013 \"$dst/d4/f004\""),
    ] {
        for commit in [&first, &second] {
            for used in [false, true] {
                let what = format!("{name} {commit} {used}");
                let _ = fs::remove_dir_all(r.bases());
                r.copy(&first);
                if used {
                    assert!(hit(&r.copy(&first)));
                }
                let cp = format!(
                    r#"for a; do src=$dst; dst=$a; done
case "$src" in */sync/bases/*/g-*) ;; *) exec /bin/cp "$@" ;; esac
{before}
/bin/cp "$@" || exit 1
{after}"#
                );
                r.fault("", &[("cp", &format!("dst=\n{cp}"))]);
                let reply = r.copy(commit);
                r.no_fault();
                let whole = remote(&r.whole(commit));
                assert_eq!(remote(&reply), whole, "{what}: {reply}");
                assert!(!hit(&reply), "{what}: {reply}");
                assert_eq!(r.seeded(), [commit.as_str()], "{what}");
                let reply = r.copy(commit);
                assert!(hit(&reply), "{what}: {reply}");
                assert_eq!(remote(&reply), whole, "{what}");
            }
        }
    }
}

/// The worker still saves the next base when the connection is gone and the job already runs.
#[test]
fn a_job_that_starts_during_the_save_of_a_base_never_changes_the_next_copy() {
    let mut r = Repo::new();
    let mut files = plain(270);
    let first = r.commit(&files);
    for i in 0..40 {
        files.insert(format!("d{}/f{i:03}", i % 9), file("changed\n"));
    }
    let second = r.commit(&files);
    // A changed commit saves the base in its last step, a whole copy in a step of its own.
    for (path, commit) in [("delta", &second), ("whole", &first)] {
        for job_first in [true, false] {
            let what = format!("{path}, job first: {job_first}");
            let _ = fs::remove_dir_all(r.bases());
            if path == "delta" {
                r.copy(&first);
            }
            r.hold_save(job_first);
            let reply = r.copy(commit);
            let copy = PathBuf::from(reply["remote"].as_str().unwrap());
            let handed_over = listing(&copy);
            // The job works in its copy now.
            fs::write(copy.join("d5/f050"), "job-edit").unwrap();
            fs::remove_file(copy.join("d5/f059")).unwrap();
            fs::write(copy.join("d5/f059"), "file 59\n").unwrap();
            assert!(r.finish_save(), "{what}: {reply}");
            let whole = remote(&r.whole(commit));
            assert_eq!(handed_over, whole, "{what}: {reply}");
            for round in 0..2 {
                let reply = r.copy(commit);
                assert_eq!(remote(&reply), whole, "{what}, launch {round}: {reply}");
            }
            assert!(hit(&r.copy(commit)), "{what}");
        }
    }
}

/// A process that knows the path of a rejected copy can go on writing there. rsync would keep
/// its file, because the size and the time are right.
#[test]
fn a_rejected_ref_copy_never_comes_back() {
    let mut r = Repo::new();
    let mut files = plain(270);
    let first = r.commit(&files);
    files.insert("d0/f000".into(), file("second\n"));
    let second = r.commit(&files);
    let root = r.pool.root().display().to_string();
    // The copy of the first commit is wrong because of the base, the other one because of the
    // process.
    for (commit, after) in [(&first, ":"), (&second, "[ -e \"$root/sent\" ] || spoil")] {
        let _ = fs::remove_dir_all(r.bases());
        r.copy(&first);
        if commit == &first {
            fs::write(r.base().join("d4/f004"), "damaged").unwrap();
        }
        r.tidy();
        for name in ["path", "sent"] {
            let _ = fs::remove_file(r.pool.root().join(name));
        }
        let time = chrono::DateTime::from_timestamp(time_of(&r, commit), 0).unwrap();
        r.fault(
            &format!(
                r#"root='{root}'
spoil() {{
  dir=$(cat "$root/path")
  [ -d "$dir" ] || return 0
  mkdir -p "$dir/d0"
  echo BROKEN > "$dir/d0/f000"
  TZ=UTC0 touch -t {} "$dir/d0/f000"
}}
case "$*" in
  *'rsync --server'*)
    spoil
    /bin/sh -c "$*"; code=$?
    {after}
    touch "$root/sent" ;;
  *)
    /bin/sh -c "$*"; code=$?
    [ -e "$root/path" ] || ls -d "$HOME"/fleet-work/repo-* > "$root/path" ;;
esac
exit $code
"#,
                time.format("%Y%m%d%H%M.%S")
            ),
            &[],
        );
        let reply = r.copy(commit);
        r.no_fault();
        let whole = remote(&r.whole(commit));
        assert_eq!(remote(&reply), whole, "{reply}");
        assert!(!hit(&reply), "{reply}");
        assert_eq!(r.seeded(), [commit.as_str()]);
        let reply = r.copy(commit);
        assert!(hit(&reply), "{reply}");
        assert_eq!(remote(&reply), whole);
    }
}

/// Nobody but the launch knows the path of its copy. If something else stands there anyway, it
/// belongs to somebody else.
#[test]
fn a_ref_copy_never_removes_or_follows_what_replaced_its_directory() {
    let mut r = Repo::new();
    let mut files = plain(270);
    let first = r.commit(&files);
    files.insert("d0/f000".into(), file("second\n"));
    let second = r.commit(&files);
    let root = r.pool.root().to_path_buf();
    // After rsync has written to the directory of somebody else, at least nothing gets lost.
    for (what, commit, moment) in [
        ("directory", &first, "cp"),
        ("directory", &second, "cp"),
        ("directory", &second, "lost cp"),
        ("directory", &first, "mv"),
        ("directory", &second, "rsync"),
        ("link", &first, "mv"),
        ("link", &second, "mv"),
        ("link", &second, "rsync"),
    ] {
        let case = format!("{what}, {moment}, first commit: {}", commit == &first);
        let _ = fs::remove_dir_all(r.bases());
        r.copy(&first);
        r.tidy();
        for name in ["path", "moved"] {
            let path = root.join(name);
            let _ = fs::remove_dir_all(&path).or_else(|_| fs::remove_file(&path));
        }
        let replace = match what {
            "link" => "chmod 604 \"$root/moved/d1/f001\"; ln -s \"$root/moved\" \"$dir\"",
            _ => "mkdir \"$dir\"; echo mine > \"$dir/keep\"",
        };
        let swap = format!(
            r#"root='{}'
swap() {{
  [ ! -e "$root/path" ] || return 0
  dir=$1
  echo "$dir" > "$root/path"
  mv "$dir" "$root/moved"
  {replace}
}}
"#,
            root.display()
        );
        // While the worker copies the base, or right after the copy got its name.
        let cp = format!(
            "{swap}for a; do dst=$a; done\n/bin/cp \"$@\" || exit\n\
             case \"$dst\" in */fleet-work/repo-*.base.*) PATH=/bin:/usr/bin; swap \"${{dst%.base.*}}\" ;; esac"
        );
        let mv = format!(
            "{swap}for a; do dst=$a; done\n/bin/mv \"$@\" || exit\n\
             case \"$dst\" in */fleet-work/repo-*) PATH=/bin:/usr/bin; swap \"$dst\" ;; esac"
        );
        let rsync = format!(
            "{swap}case \"$*\" in *'rsync --server'*)\n\
             /bin/sh -c \"$*\"; code=$?; swap \"$HOME\"/fleet-work/repo-*; exit $code ;; esac\n"
        );
        match moment {
            "cp" => r.fault("", &[("cp", &cp)]),
            "lost cp" => r.fault(&r.cut(2, LOSE_ANSWER), &[("cp", &cp)]),
            "mv" => r.fault("", &[("mv", &mv)]),
            _ => r.fault(&rsync, &[]),
        }
        let reply = r.copy(commit);
        r.no_fault();
        let taken = fs::read_to_string(root.join("path")).unwrap();
        let taken = Path::new(taken.trim());
        let whole = remote(&r.whole(commit));
        if what == "link" {
            assert!(taken.is_symlink(), "{case}");
            let mode = fs::metadata(root.join("moved/d1/f001")).unwrap().mode();
            assert_eq!(
                mode & 0o777,
                0o604,
                "{case}: Fleet changed the other directory"
            );
        } else {
            let keep = fs::read_to_string(taken.join("keep")).ok();
            assert_eq!(keep.as_deref(), Some("mine\n"), "{case}: {reply}");
            if moment.ends_with("cp") {
                assert_eq!(listing(taken).len(), 1, "{case}");
            }
        }
        assert_ne!(Path::new(reply["remote"].as_str().unwrap()), taken);
        assert_eq!(remote(&reply), whole, "{case}: {reply}");
        assert!(!hit(&reply), "{case}: {reply}");
        for _ in 0..2 {
            assert_eq!(remote(&r.copy(commit)), whole, "{case}");
        }
        assert!(hit(&r.copy(commit)), "{case}");
    }
}

/// The copy gets the directories that hold only excluded files. A damaged base can have a link
/// in their path.
#[test]
fn a_ref_copy_creates_no_directory_behind_a_link_of_its_base() {
    let mut r = Repo::new();
    let mut files = plain(270);
    files.insert("parent/keys/.env".into(), file("secret"));
    let first = r.commit(&files);
    files.insert("d0/f000".into(), file("second\n"));
    let second = r.commit(&files);
    let outside = r.pool.worker().join("fleet-work/outside");
    for commit in [&first, &second] {
        for target in [Path::new("../outside"), &outside] {
            // The second commit changes a file in d0.
            for link in ["parent", "parent/keys", "d0"] {
                let _ = fs::remove_dir_all(r.bases());
                r.copy(&first);
                let _ = fs::remove_dir_all(&outside);
                fs::create_dir_all(&outside).unwrap();
                let path = r.base().join(link);
                fs::remove_dir_all(&path).unwrap();
                std::os::unix::fs::symlink(target, &path).unwrap();
                let reply = r.copy(commit);
                assert!(listing(&outside).is_empty(), "{link} {target:?}: {reply}");
                assert!(!hit(&reply), "{link} {target:?}: {reply}");
                assert_eq!(remote(&reply), remote(&r.whole(commit)));
                assert!(hit(&r.copy(commit)), "{link} {target:?}");
            }
        }
    }
}

/// The processes that read a copy never fail for a good one, and a failure is no proof.
#[test]
fn a_ref_copy_counts_the_errors_of_its_readers() {
    let mut r = Repo::new();
    let links = (0..270).map(|i| (format!("l{i:03}"), Node::Link(format!("to/{i}"))));
    let links = r.commit(&links.collect());
    let files = r.commit(&plain(270));
    let log = r.pool.root().join("errors");
    let real = r.pool.cmd("sh").args(["-c", "command -v git"]).output();
    let real = String::from_utf8(real.unwrap().stdout).unwrap();
    let git = |end: &str| {
        format!(
            r#"{} "$@"; code=$?
[ $code = 0 ] || echo "$code $*" >> '{}'
case "$*" in *--stdin-paths*) {end} ;; esac
exit $code"#,
            real.trim(),
            log.display()
        )
    };
    for commit in [&links, &files] {
        r.copy(commit);
        r.fault("", &[("git", &git(":"))]);
        let reply = r.copy(commit);
        r.no_fault();
        assert!(hit(&reply), "{reply}");
        assert_eq!(fs::read_to_string(&log).unwrap_or_default(), "");
        assert_eq!(remote(&reply), remote(&r.whole(commit)));

        r.fault("", &[("git", &git("exit 17"))]);
        let reply = r.copy(commit);
        r.no_fault();
        assert!(!hit(&reply), "{reply}");
        assert_eq!(remote(&reply), remote(&r.whole(commit)));
        assert!(hit(&r.copy(commit)));
    }
}

/// The disk of a Mac also merges names that differ by the composition of a letter. Then the
/// archive loses a file, although the exclusions see two names.
#[test]
fn a_ref_copy_knows_which_names_the_disk_merges() {
    let merges = {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("e\u{301}.KEY"), "").unwrap();
        dir.path().join("\u{e9}.key").exists()
    };
    assert_eq!(merges, cfg!(target_os = "macos"));
    // Excluded are `*.key` (always) and `s*`.
    for (kept, excluded, conflict) in [
        ("e\u{301}.KEY", "\u{e9}.key", true),
        ("Se\u{301}/keep", "s\u{e9}/drop", true),
        ("deep/\u{212a}.KEY", "deep/k.key", true),
        ("deep/STRASSE", "deep/stra\u{df}e.key", false),
        ("e\u{301}/a.KEY", "e/\u{e9}.key", false),
        ("\u{e9}/\u{439}.KEY", "\u{e9}/\u{438}.key", false),
    ] {
        let mut r = Repo::new();
        let mut files = plain(270);
        files.insert(kept.into(), file("kept"));
        let first = r.commit(&files);
        files.insert(excluded.into(), file("excluded"));
        let second = r.commit(&files);
        let sync = |dest: &str, commit: &str| {
            let args = [dest, "--isolated", "--ref", commit, "--exclude", "s*"];
            r.sync(&args)
        };
        sync("w1:~/fleet-work/repo", &first);
        let reply = sync("w1:~/fleet-work/repo", &first);
        assert!(hit(&reply), "{kept:?}: {reply}");
        for _ in 0..2 {
            let reply = sync("w1:~/fleet-work/repo", &second);
            let whole = sync("w1:~/build/repo", &second);
            assert_eq!(
                remote(&reply),
                remote(&whole),
                "{kept:?} {excluded:?}: {reply}"
            );
            if !conflict || merges {
                assert_eq!(hit(&reply), !conflict, "{kept:?}: {reply}");
            }
        }
    }
}

/// `git check-attr` prints the same word for a filter with this name and for no filter.
#[test]
fn a_ref_copy_knows_a_filter_that_is_named_like_a_missing_one() {
    for name in ["unset", "unspecified"] {
        let mut r = Repo::new();
        let mut files = plain(270);
        files.insert("code".into(), file("expected\n"));
        let commit = r.commit(&files);
        r.copy(&commit);
        assert!(hit(&r.copy(&commit)));
        let info = r.dir.join(".git/info/attributes");
        fs::create_dir_all(info.parent().unwrap()).unwrap();
        fs::write(&info, format!("code filter={name}\n")).unwrap();
        // Without a program Git leaves the file as it is.
        assert!(hit(&r.copy(&commit)), "{name}");
        r.git(&["config", &format!("filter.{name}.smudge"), "tr a-z A-Z"]);
        let reply = r.copy(&commit);
        assert_eq!(remote(&reply), remote(&r.whole(&commit)), "{name}: {reply}");
        assert_eq!(remote(&reply)["code"].2, b"EXPECTED\n", "{name}: {reply}");
        r.git(&["config", "--remove-section", &format!("filter.{name}")]);
        let reply = r.copy(&commit);
        assert!(hit(&reply), "{name}: {reply}");
        assert_eq!(remote(&reply)["code"].2, b"expected\n", "{name}: {reply}");
    }
}

/// Launches change the pointer to the current base one at a time. Otherwise a launch that found
/// a damaged base could remove the good one that another launch has just saved.
#[test]
fn a_ref_copy_changes_the_pointer_to_a_base_only_with_the_lock() {
    let mut r = Repo::new();
    let mut files = plain(270);
    let first = r.commit(&files);
    files.insert("d0/f000".into(), file("second\n"));
    let second = r.commit(&files);
    let log = r.pool.root().join("pointers");
    let guard = |program: &str| {
        format!(
            r#"for a; do last=$a; done
case "$last" in */sync/bases/base-*.meta)
  if [ -d "${{last%.meta}}/.ref.tmp.lock" ]; then echo {program} locked; else echo {program} open; fi >> '{}' ;;
esac
exec /bin/{program} "$@""#,
            log.display()
        )
    };
    let (rm, mv) = (guard("rm"), guard("mv"));
    for commit in [&first, &second] {
        let _ = fs::remove_dir_all(r.bases());
        r.copy(&first);
        fs::write(r.base().join("d4/f004"), "damaged").unwrap();
        let _ = fs::remove_file(&log);
        r.fault("", &[("rm", &rm), ("mv", &mv)]);
        let reply = r.copy(commit);
        r.no_fault();
        assert!(!hit(&reply), "{reply}");
        let changes = fs::read_to_string(&log).unwrap();
        assert!(changes.contains("mv locked"), "{changes}");
        assert!(!changes.contains("open"), "{changes}");
        assert!(hit(&r.copy(commit)));
    }
}

/// These settings of the shell change how Git reads paths.
#[test]
fn a_ref_copy_works_with_the_path_settings_of_git() {
    let mut r = Repo::new();
    let mut files = plain(270);
    let small = r.commit(&plain(20));
    let first = r.commit(&files);
    files.insert("d0/F*".into(), file("star\n"));
    files.insert("d0/f000".into(), file("second\n"));
    let second = r.commit(&files);
    for name in ["GLOB", "NOGLOB", "ICASE", "LITERAL"] {
        let _ = fs::remove_dir_all(r.bases());
        for (commit, reuse) in [
            (&small, false),
            (&first, false),
            (&first, true),
            (&second, true),
        ] {
            let args = ["w1:~/fleet-work/repo", "--isolated", "--ref", commit];
            let mut cmd = r.command(&args);
            let out = cmd
                .env(format!("GIT_{name}_PATHSPECS"), "1")
                .output()
                .unwrap();
            assert!(out.status.success(), "{name}: {out:?}");
            let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(hit(&reply), reuse, "{name}: {reply}");
            assert_eq!(remote(&reply), remote(&r.whole(commit)), "{name}");
        }
    }
}

/// What a job or a person can do to a tree of files.
fn edit_copy(root: &Path, random: &mut impl FnMut(usize) -> usize) {
    let files: Vec<_> = listing(root).into_iter().collect();
    for _ in 0..=random(3) {
        let (name, (kind, _, body)) = &files[random(files.len())];
        let path = root.join(name);
        if !kind.starts_with("file") || !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
            continue;
        }
        let time = fs::metadata(&path).unwrap().modified().unwrap();
        match random(6) {
            0 => fs::remove_file(&path).unwrap(),
            // An earlier edit can have made a directory of this name.
            1 => drop(fs::write(path.with_file_name("extra"), "extra")),
            2 => {
                fs::remove_file(&path).unwrap();
                fs::create_dir_all(path.join("deep/er")).unwrap();
            }
            3 => {
                let mode = fs::metadata(&path).unwrap().mode() ^ 0o111;
                fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            }
            _ => {
                // The size and the time stay the same.
                fs::write(&path, vec![b'!'; body.len()]).unwrap();
                let file = fs::File::options().append(true).open(&path).unwrap();
                file.set_modified(time).unwrap();
            }
        }
    }
}

/// Random histories against a model of the files and against the whole archive.
/// FLEET_REF_ROUNDS and FLEET_REF_SEED run a longer series.
#[test]
fn random_ref_copies_equal_the_archive() {
    let env = |name: &str| std::env::var(name).ok().and_then(|s| s.parse::<u64>().ok());
    let rounds = env("FLEET_REF_ROUNDS").unwrap_or(14);
    let seed = env("FLEET_REF_SEED").unwrap_or(20_261_230);
    let mut state = seed;
    let mut random = move |below: usize| -> usize {
        // SplitMix64.
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % below as u64) as usize
    };
    const NAMES: &[&str] = &[
        "a",
        "A",
        "b c",
        " lead",
        "trail ",
        "-rf",
        "--delete",
        "é",
        "e\u{301}",
        "Й",
        "it's",
        "\"q\"",
        "$(x)",
        "*",
        "[a]",
        "a\\b",
        "#x",
        "!x",
        "~",
        "%41",
        "x.pem",
        ".env",
        ".env.d",
        ".envrc",
        "skip",
        "Skip",
        "日本",
        ".hidden",
        "a.b",
        "+ x",
        "- x",
        ":(top)a",
        "ß",
        "SS",
        "ı",
        "K",
        "é.pem",
        "e\u{301}.PEM",
        "É.PEM",
        "\u{212a}",
        "sk\u{131}p",
    ];
    let mut r = Repo::new();
    let mut files = plain(300);
    let mut known: Vec<(Files, String)> = Vec::new();
    let (mut hits, mut inline, mut troubles, mut lost, mut last) = (0, 0, 0, 0, 0);
    for round in 0..rounds {
        let what = format!("FLEET_REF_SEED={seed} round {round}");
        r.tidy();
        // Go back to an earlier commit now and then: the change is not always small.
        if !known.is_empty() && random(4) == 0 {
            files = known[random(known.len())].0.clone();
        }
        let edits = [0, 1, 3, 12, 50][random(5)];
        for _ in 0..edits {
            let old = files.keys().nth(random(files.len())).unwrap().clone();
            let mut name = String::new();
            for _ in 0..=random(3) {
                if !name.is_empty() {
                    name.push('/');
                }
                name.push_str(NAMES[random(NAMES.len())]);
            }
            let body = "x".repeat(random(3)) + ["", "a", "\r\n", "\0", "é\n"][random(5)];
            let node = match random(6) {
                0 => Node::Program(body.into_bytes()),
                1 => Node::Link(["a", "d1", "../x", "b c", "./é", "/tmp"][random(6)].into()),
                _ => Node::File(body.into_bytes()),
            };
            match random(8) {
                0 | 1 => {
                    files.remove(&old);
                }
                2 => {
                    // The same bytes under another name, often only another case.
                    let node = files.remove(&old).unwrap();
                    let moved = [
                        old.to_uppercase(),
                        old.to_lowercase(),
                        format!("{old}/{name}"),
                    ];
                    files.insert(moved[random(3)].clone(), node);
                }
                3 => {
                    let node = match files[&old].clone() {
                        Node::File(body) => Node::Program(body),
                        Node::Program(body) => Node::File(body),
                        Node::Link(target) => Node::File(target.into_bytes()),
                    };
                    files.insert(old, node);
                }
                4 | 5 => {
                    files.insert(old, node);
                }
                _ => {
                    files.insert(name, node);
                }
            }
        }
        // A path cannot be a file and a directory. The longer name wins.
        let dirs: BTreeSet<String> = files
            .keys()
            .flat_map(|p| p.match_indices('/').map(|(at, _)| p[..at].to_owned()))
            .collect();
        files.retain(|path, _| !dirs.contains(path));
        if random(20) != 0 {
            // Fleet sends the whole archive if a Mac could merge two names.
            let fold = |s: &str| {
                let s = s.to_lowercase().replace("e\u{301}", "é");
                s.replace('ß', "ss").replace('ı', "i")
            };
            let mut seen = BTreeMap::new();
            files.retain(|path, _| {
                let mut ends = path
                    .match_indices('/')
                    .map(|(at, _)| at)
                    .chain([path.len()]);
                ends.all(|at| {
                    let name = path[..at].to_owned();
                    *seen.entry(fold(&name)).or_insert(name.clone()) == name
                })
            });
        }
        while files.len() < 300 {
            files.insert(format!("00/{:04}", random(10_000)), file("more"));
        }
        let commit = r.commit(&files);
        known.push((files.clone(), commit));
        if random(5) == 0 {
            // The base of a working tree, sometimes with local changes.
            let (_, commit) = &known[random(known.len())];
            r.git(&["read-tree", "--empty"]);
            for entry in fs::read_dir(&r.dir).unwrap().flatten() {
                if entry.file_name() != ".git" {
                    let path = entry.path();
                    let _ = fs::remove_dir_all(&path).or_else(|_| fs::remove_file(&path));
                }
            }
            r.git(&["reset", "-q", "--hard", commit]);
            if random(2) == 0 {
                fs::write(r.dir.join("local"), "local").unwrap();
                let _ = fs::write(r.dir.join("d5/f005"), "local");
            }
            // The rsync of macOS cannot send a broken link from a list of files.
            let args = ["w1:~/fleet-work/repo", "--isolated", "--git"];
            let mut cmd = r.command(&[&args[..], &["--exclude", "skip"]].concat());
            assert!(cmd.output().unwrap().status.code().is_some());
        }
        // Often the same commit again: that launch needs only one call.
        last = match random(6) {
            0 | 1 => last,
            2 | 3 => random(known.len()),
            _ => known.len() - 1,
        };
        let (files, commit) = &known[last];
        let trouble = random(8);
        let line = random(300) + 1;
        match trouble {
            // The connection is lost during the save of a base, and the job edits its copy.
            0 => r.hold_save(random(2) == 0),
            // The connection is lost in one of the steps.
            1 => {
                let end = match random(3) {
                    0 => "exit 255".to_owned(),
                    1 => LOSE_ANSWER.to_owned(),
                    _ => format!(
                        "/bin/sh -c \"$*\" & sleep 0.0{:02}; kill -9 $!; wait; exit 255",
                        random(90)
                    ),
                };
                r.fault(&r.cut(random(4) + 1, &end), &[]);
            }
            // Somebody changes the bases.
            2 => {
                let roots = fs::read_dir(r.bases()).into_iter().flatten().flatten();
                let generations = roots.filter(|e| e.path().is_dir());
                for base in generations.flat_map(|e| fs::read_dir(e.path()).unwrap().flatten()) {
                    if base.path().join("d5").is_dir() {
                        edit_copy(&base.path(), &mut random);
                    }
                }
            }
            // Somebody changes a base or the copy while cp runs.
            3 => {
                let race = [
                    "f=$(pick \"$src\"); /bin/cp -p \"$f\" \"$HOME/saved\"; echo wrong > \"$f\"
/bin/cp \"$@\" || exit 1
cat \"$HOME/saved\" > \"$f\"",
                    "/bin/cp \"$@\" || exit 1; echo wrong >> \"$(pick \"$dst\")\"",
                ][random(2)];
                let cp = format!(
                    r#"dst=
for a; do src=$dst; dst=$a; done
case "$src" in */sync/bases/*/g-*) ;; *) exec /bin/cp "$@" ;; esac
pick() {{ find "$1" -type f | sort | sed -n {line}p; }}
{race}"#
                );
                r.fault("", &[("cp", &cp)]);
            }
            _ => {}
        }
        let run = |dest: &str| -> Option<Value> {
            let dest = "w1:~/".to_owned() + dest;
            let args = [&dest, "--isolated", "--ref", commit, "--exclude", "skip"];
            let out = r.command(&args).output().unwrap();
            // A Mac cannot unpack a file next to a directory with the same name in another case.
            let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
            if !out.status.success() && trouble != 1 {
                let error = reply["error"].as_str().unwrap();
                assert!(
                    ["Cannot unpack", "rsync failed"]
                        .iter()
                        .any(|e| error.contains(e)),
                    "{reply}"
                );
            }
            out.status.success().then_some(reply)
        };
        let what = format!("{what}, trouble {trouble}");
        let fast = run("fleet-work/repo");
        let copy = fast.as_ref().map(remote);
        if trouble == 0 {
            if let Some(fast) = &fast {
                edit_copy(Path::new(fast["remote"].as_str().unwrap()), &mut random);
            }
            troubles += usize::from(r.finish_save());
        } else if matches!(trouble, 1 | 3) {
            r.no_fault();
        }
        if trouble == 1 && fast.is_none() {
            lost += 1;
            continue;
        }
        let whole = run("build/repo");
        assert_eq!(fast.is_some(), whole.is_some(), "{what}");
        let (Some(fast), Some(whole)) = (fast, whole) else {
            continue;
        };
        assert!(!hit(&whole), "{whole}");
        let copy = copy.unwrap();
        assert_eq!(copy, remote(&whole), "{what}: {fast}");
        let root = |reply: &Value| {
            let meta = fs::metadata(reply["remote"].as_str().unwrap()).unwrap();
            meta.mode() & 0o7777
        };
        assert_eq!(root(&fast), root(&whole), "{what}: {fast}");
        if hit(&fast) {
            hits += 1;
            inline += usize::from(fast["base_applied_in_prepare"] == true);
            let excluded = |name: &str| {
                default_exclusion(name) || name == ".envrc" || EXCLUDED.contains(&name)
            };
            let time = time_of(&r, commit);
            assert_eq!(copy, expected(files, time, excluded), "{what}: {fast}");
        }
    }
    eprintln!(
        "{rounds} random copies, {hits} from a base, {inline} of them in one call, \
         {lost} lost launches, {troubles} jobs during a save"
    );
    // The rest are whole archives on purpose: merged names, damaged bases or too many changes.
    assert!(hits * 6 > rounds as usize, "{hits} of {rounds} used a base");
}
