//! The worker scripts copy a base with the agent on macOS. These tests change the trees while
//! the copy runs. The agent waits for a lock on its own file before each clone of a directory,
//! so a test that holds this lock decides what happens before the clone.
use super::*;
use std::collections::BTreeSet;
use std::process::Child;

const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const DIRECTORY: &str = include_str!("../../src/worker/directory.sh");
const APPLY: &str = include_str!("../../src/worker/base_apply.sh");
const SEED: &str = include_str!("../../src/worker/base_seed.sh");

struct Worker {
    p: Pool,
    home: PathBuf,
}
impl Drop for Worker {
    /// Closed and protected directories would survive the removal of the temporary one.
    fn drop(&mut self) {
        self.sh("chflags -R 0 .; chmod -R u+rwx .");
    }
}

impl Worker {
    fn new() -> Self {
        let p = Pool::new();
        let home = p.worker();
        fs::create_dir_all(home.join(".local/share/fleet/agent")).unwrap();
        fs::create_dir_all(home.join("fleet-work")).unwrap();
        Self { p, home }
    }

    fn agent(&self) -> PathBuf {
        self.home.join(".local/share/fleet/agent/fleet-agent")
    }

    /// The lock of a private copy holds only the agent of this test.
    fn install(&self) {
        fs::copy(AGENT, self.agent()).unwrap();
    }

    fn hold(&self) -> fs::File {
        let lock = fs::File::open(self.agent()).unwrap();
        lock.lock().unwrap();
        lock
    }

    fn sh(&self, script: &str) -> String {
        let out = self
            .p
            .cmd("sh")
            .current_dir(&self.home)
            .args(["-c", script])
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    }

    fn base(&self) -> PathBuf {
        self.p.state().join("sync/bases/base-a")
    }

    /// Publish `base-a/g-1`. The caller fills it.
    fn generation(&self) -> PathBuf {
        let dir = self.base().join("g-1");
        fs::create_dir_all(&dir).unwrap();
        let meta = format!("DIR=g-1\nCOMMIT={COMMIT}\n");
        fs::write(self.base().with_extension("meta"), meta).unwrap();
        dir
    }

    fn work(&self, name: &str) -> PathBuf {
        self.home.join(format!("fleet-work/{name}-010203-abcd"))
    }

    /// Start `script` without a removed file. The last line of a list is `/`, but `directory.sh`
    /// gets no such line.
    fn start(&self, script: &str, dest: &Path) -> Child {
        self.start_with(script, dest, if script == DIRECTORY { "" } else { "/\n" })
    }

    fn start_with(&self, script: &str, dest: &Path, list: &str) -> Child {
        let generation = if script == SEED { "g-2" } else { "g-1" };
        if script != DIRECTORY {
            fs::create_dir_all(dest).unwrap();
        }
        let mut child = self
            .p
            .cmd("sh")
            .env("HOME", &self.home)
            .env("RDIR", dest)
            .env("BKEY", "base-a")
            .env("BGEN", generation)
            .env("BCOMMIT", COMMIT)
            .env("BMAX_OMITS", "10")
            .env("ISOLATED", "1")
            .env("DRY", "0")
            .env("CACHE", "0")
            .env("MKEY", "")
            .args(["-c", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // The script can end before it reads the list.
        let _ = child.stdin.take().unwrap().write_all(list.as_bytes());
        child
    }

    /// The directory that the script `child` fills before it moves it into place.
    fn temporary(&self, script: &str, dest: &Path, child: &Child) -> PathBuf {
        let id = child.id();
        if script == SEED {
            self.base().join(format!(".g-2.tmp.{id}"))
        } else {
            PathBuf::from(format!("{}.base.{id}", dest.display()))
        }
    }

    /// Two files, then `first` with less and `second` with more entries than one clone takes.
    /// The agent copies the files, waits for the lock and goes through the directories in the
    /// order of the listing. Return the directories in this order.
    fn fill(&self, root: &Path) -> [String; 2] {
        fs::create_dir_all(root.join("one")).unwrap();
        fs::create_dir_all(root.join("two")).unwrap();
        let mut names = fs::read_dir(root).unwrap().flatten();
        let names = [(); 2].map(|()| names.next().unwrap().file_name().into_string().unwrap());
        let [first, second] = names.each_ref().map(|name| root.join(name));
        for file in ["top", "other"] {
            fs::write(root.join(file), file).unwrap();
        }
        fs::create_dir(first.join("deep")).unwrap();
        for file in ["x", "y", "deep/z"] {
            fs::write(first.join(file), file).unwrap();
        }
        for i in 0..1100 {
            fs::write(second.join(format!("f{i}")), "x").unwrap();
        }
        names
    }
}

fn finish(child: Child) -> String {
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn copied_files(tmp: &Path) -> bool {
    tmp.join("top").exists() && tmp.join("other").exists()
}

/// Each path below `root` with its type.
fn tree(root: &Path) -> BTreeSet<(PathBuf, char)> {
    fn walk(root: &Path, dir: &Path, found: &mut BTreeSet<(PathBuf, char)>) {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let kind = entry.file_type().unwrap();
            let mark = match (kind.is_dir(), kind.is_symlink()) {
                (true, _) => 'd',
                (_, true) => 'l',
                _ => 'f',
            };
            let path = entry.path();
            found.insert((path.strip_prefix(root).unwrap().to_owned(), mark));
            if kind.is_dir() {
                walk(root, &path, found);
            }
        }
    }
    let mut found = BTreeSet::new();
    walk(root, root, &mut found);
    found
}

fn same_tree(copy: &Path, source: &Path, case: &str) {
    let (copy, source) = (tree(copy), tree(source));
    let missing: Vec<_> = source.difference(&copy).collect();
    let extra: Vec<_> = copy.difference(&source).collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "{case}: missing {missing:?}, extra {extra:?}"
    );
}

/// Names that the scripts use for unfinished copies.
fn leftovers(dir: &Path) -> Vec<String> {
    let names = fs::read_dir(dir).unwrap().flatten();
    names
        .map(|entry| entry.file_name().into_string().unwrap())
        .filter(|name| name.contains(".base.") || name.contains(".tmp."))
        .collect()
}

#[test]
fn a_new_base_is_complete_when_files_move_during_the_copy() {
    type Change = fn(&Path, &Path);
    let changes: [(&str, Change); 5] = [
        ("moved into a new directory", |_, second| {
            fs::create_dir(second.join("new")).unwrap();
            fs::rename(second.join("f5"), second.join("new/f5")).unwrap();
        }),
        ("moved into a copied directory", |root, second| {
            fs::rename(second.join("f5"), root.join("moved")).unwrap();
        }),
        ("deleted", |_, second| {
            fs::remove_file(second.join("f5")).unwrap();
        }),
        ("added", |root, _| {
            fs::write(root.join("added"), "x").unwrap();
        }),
        ("replaced", |_, second| {
            fs::write(second.join("next"), "next").unwrap();
            fs::rename(second.join("next"), second.join("f5")).unwrap();
        }),
    ];
    for (case, change) in changes {
        let w = Worker::new();
        w.install();
        let job = w.work("job");
        let [_, second] = w.fill(&job);
        let lock = w.hold();
        let child = w.start(SEED, &job);
        let tmp = w.temporary(SEED, &job, &child);
        eventually(|| copied_files(&tmp).then_some(()));
        change(&job, &job.join(&second));
        drop(lock);
        finish(child);
        let base = w.base().join("g-2");
        same_tree(&base, &job, case);
        let file = Path::new(&second).join("f5");
        if case == "replaced" {
            assert_eq!(fs::read(base.join(file)).unwrap(), b"next");
        }
        assert_eq!(leftovers(&w.base()), [""; 0], "{case}");
    }
}

#[test]
fn a_link_in_place_of_a_directory_leads_nowhere() {
    for script in [SEED, APPLY, DIRECTORY] {
        for held in [0, 1] {
            let w = Worker::new();
            w.install();
            let job = w.work("job");
            let source = if script == SEED {
                job.clone()
            } else {
                w.generation()
            };
            let names = w.fill(&source);
            // The agent restores the mode only if it has to restore the group too.
            w.sh(&format!("chgrp -R everyone '{}'", source.display()));
            let outside = w.home.join("outside");
            fs::create_dir_all(outside.join("deep")).unwrap();
            fs::write(outside.join("deep/private"), "private").unwrap();
            fs::write(outside.join("private"), "private").unwrap();
            w.sh("chmod 700 outside/deep; touch -t 202001020304.05 outside/deep outside");
            let state =
                || w.sh("stat -f '%N %p %g %Fm %Fc' outside outside/deep outside/deep/private");
            let before = state();

            let lock = w.hold();
            let child = w.start(script, &job);
            let tmp = w.temporary(script, &job, &child);
            eventually(|| copied_files(&tmp).then_some(()));
            let replaced = source.join(&names[held]);
            fs::rename(&replaced, w.home.join("away")).unwrap();
            symlink(&outside, &replaced).unwrap();
            drop(lock);
            finish(child);

            assert_eq!(state(), before, "{held}");
            let copy = if script == SEED {
                w.base().join("g-2")
            } else {
                job
            };
            assert!(copy.join(&names[held]).is_symlink(), "{held}");
            same_tree(&copy, &source, "link");
        }
    }
}

#[test]
fn the_name_of_the_unfinished_copy_is_never_free() {
    for script in [SEED, APPLY, DIRECTORY] {
        let w = Worker::new();
        w.install();
        let job = w.work("job");
        let source = if script == SEED {
            job.clone()
        } else {
            w.generation()
        };
        // Less than one clone takes.
        fs::create_dir_all(source.join("sub/deep")).unwrap();
        for file in ["top", "other", "sub/x", "sub/deep/y"] {
            fs::write(source.join(file), file).unwrap();
        }
        let lock = w.hold();
        let child = w.start(script, &job);
        let tmp = w.temporary(script, &job, &child);
        eventually(|| tmp.exists().then_some(()));
        // Another process takes the name as soon as it can.
        let taken = eventually(|| {
            if fs::create_dir(&tmp).is_ok() {
                return Some(true);
            }
            copied_files(&tmp).then_some(false)
        });
        if taken {
            fs::write(tmp.join("foreign"), "keep").unwrap();
        }
        drop(lock);
        let out = child.wait_with_output().unwrap();
        assert!(
            !taken,
            "Lost its name: {out:?}, foreign file kept: {}",
            tmp.exists()
        );
        assert!(out.status.success(), "{out:?}");
        let copy = if script == SEED {
            w.base().join("g-2")
        } else {
            job.clone()
        };
        same_tree(&copy, &source, "undisturbed");
    }
}

/// The name is free for a moment only after a failed clone.
#[test]
fn a_directory_of_another_process_survives_the_way_to_cp() {
    for script in [SEED, APPLY, DIRECTORY] {
        let w = Worker::new();
        let base = w.generation();
        fs::write(base.join("top"), "top").unwrap();
        let job = w.work("job");
        executable(&w.agent(), "#!/bin/sh\nexit 1\n");
        // The scripts call `rm -rf -- NAME`. Take the name after the first call.
        executable(
            &w.p.root().join("bin/rm"),
            "#!/bin/sh\n/bin/rm \"$@\"\n[ -e \"$HOME/taken\" ] || { echo \"$3\" > \"$HOME/taken\"; mkdir \"$3\"; echo keep > \"$3/foreign\"; }\n",
        );
        let child = w.start(script, &job);
        let tmp = w.temporary(script, &job, &child);
        let out = child.wait_with_output().unwrap();
        // Without a base the client sends all files.
        assert_eq!(out.status.success(), script == DIRECTORY, "{out:?}");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(!text.contains("FLEET_BASE_APPLIED"), "{text}");
        assert_eq!(fs::read(tmp.join("foreign")).unwrap(), b"keep\n");
        assert_eq!(fs::read_dir(&tmp).unwrap().count(), 1);
        assert_eq!(fs::read_dir(&job).unwrap().count(), 0);
        assert!(!w.base().join("g-2").exists());
    }
}

/// Start of a fake program. `take` makes a directory for another process if an argument is the name
/// of the unfinished copy.
const TAKE: &str = r#"#!/bin/sh
take() {
  for name; do case "${name##*/}" in *.base.[0-9]*|.g-2.tmp.[0-9]*) break ;; esac; name=; done
  [ -n "$name" ] && [ ! -e "$HOME/taken" ] || return 0
  /bin/mkdir "$name" && echo keep > "$name/foreign" && echo "$name" > "$HOME/taken"
"#;

/// The name of the unfinished copy is free before the first `mkdir`, after the `rm` that follows a
/// failed clone and after the last `mv`. A fake program takes it there for another process and can
/// then send a signal to the script.
#[test]
fn a_signal_never_removes_the_directory_of_another_process() {
    let mut lost = vec![];
    for (name, script) in [("seed", SEED), ("apply", APPLY), ("directory", DIRECTORY)] {
        for (program, run) in [
            ("mkdir", r#"take "$@"; exec /bin/mkdir "$@""#),
            ("rm", r#"/bin/rm "$@"; code=$?; take "$@"; exit $code"#),
            ("mv", r#"/bin/mv "$@"; code=$?; take "$@"; exit $code"#),
        ] {
            for signal in [":", "kill -HUP $PPID", "kill -TERM $PPID"] {
                let w = Worker::new();
                let base = w.generation();
                fs::write(base.join("top"), "top").unwrap();
                let job = w.work("job");
                executable(&w.agent(), "#!/bin/sh\nexit 1\n");
                executable(
                    &w.p.root().join("bin").join(program),
                    &format!("{TAKE}  {signal}\n}}\n{run}\n"),
                );
                let child = w.start(script, &job);
                let tmp = w.temporary(script, &job, &child);
                let out = child.wait_with_output().unwrap();
                let taken = fs::read_to_string(w.home.join("taken")).unwrap();
                assert_eq!(Path::new(taken.trim_end()), tmp, "{out:?}");
                if fs::read(tmp.join("foreign")).ok().as_deref() != Some(b"keep\n") {
                    lost.push([name, program, signal]);
                    continue;
                }
                assert_eq!(fs::read_dir(&tmp).unwrap().count(), 1);
                if program != "mv" {
                    assert_eq!(fs::read_dir(&job).unwrap().count(), 0);
                    assert!(!w.base().join("g-2").exists());
                }
            }
        }
    }
    assert!(lost.is_empty(), "Removed: {lost:#?}");
}

/// The connection can break off while the worker reads the list. The cleanup after that removes the
/// whole unfinished copy, but no directory that takes its name later.
#[test]
fn a_cut_list_leaves_only_the_directory_of_another_process() {
    for (script, line) in [(SEED, "S\tgone\n"), (APPLY, "gone\n")] {
        for list in [
            String::new(),
            line.into(),
            format!("{line}/"),
            format!("{line}go"),
        ] {
            for signal in [
                None,
                Some(":"),
                Some("kill -HUP $PPID"),
                Some("kill -TERM $PPID"),
            ] {
                let case = format!("{list:?} {signal:?}");
                let w = Worker::new();
                let base = w.generation();
                let job = w.work("job");
                fs::create_dir_all(&job).unwrap();
                let source = if script == SEED { &job } else { &base };
                for file in ["top", "gone"] {
                    fs::write(source.join(file), file).unwrap();
                }
                let state = || [tree(&w.home.join("fleet-work")), tree(&w.base())];
                let before = state();
                executable(&w.agent(), "#!/bin/sh\nexec cp -RPp \"$2/.\" \"$3/\"\n");
                if let Some(signal) = signal {
                    let run = r#"/bin/rm "$@"; code=$?; take "$@"; exit $code"#;
                    let fake = format!("{TAKE}  {signal}\n}}\n{run}\n");
                    executable(&w.p.root().join("bin/rm"), &fake);
                }
                let child = w.start_with(script, &job, &list);
                let tmp = w.temporary(script, &job, &child);
                let meta = w.base().join(format!(".g-2.meta.{}", child.id()));
                let out = child.wait_with_output().unwrap();
                assert!(!out.status.success(), "{case}: {out:?}");
                if signal.is_some() {
                    let foreign = fs::read(tmp.join("foreign")).ok();
                    assert_eq!(foreign.as_deref(), Some(&b"keep\n"[..]), "{case}");
                    assert_eq!(fs::read_dir(&tmp).unwrap().count(), 1, "{case}");
                    fs::remove_dir_all(&tmp).unwrap();
                    // A signal ends the cleanup of `base_seed.sh` before it removes this small file.
                    // A later run removes it.
                    if signal != Some(":") {
                        let _ = fs::remove_file(meta);
                    }
                }
                assert_eq!(state(), before, "{case}");
            }
        }
    }
}

/// A file in the unfinished copy can have a second name outside.
#[test]
fn the_cleanup_changes_directories_only() {
    let mut changed = vec![];
    for (name, script) in [("seed", SEED), ("apply", APPLY), ("directory", DIRECTORY)] {
        // Nobody can remove a name of an immutable file. Then the rest stays and no base is used.
        for (flag, removed) in [("nodump", true), ("uchg", false)] {
            let w = Worker::new();
            let job = w.work("job");
            let source = if script == SEED {
                fs::create_dir_all(&job).unwrap();
                job.clone()
            } else {
                w.generation()
            };
            fs::write(source.join("top"), "top").unwrap();
            w.sh("mkdir outside; echo x > outside/file; chmod 400 outside/file");
            executable(
                &w.agent(),
                &format!(
                    "#!/bin/sh\nmkdir -p \"$3/sub/shut\"\nln \"$HOME/outside/file\" \"$3/sub/shut/file\"\nchflags {flag} \"$HOME/outside/file\"\nchmod 555 \"$3/sub/shut\"\nexit 1\n"
                ),
            );
            let out = w.start(script, &job).wait_with_output().unwrap();
            let state = w.sh("stat -f '%Lp %Sf %l' outside/file");
            if state != format!("400 {flag} {}\n", if removed { 1 } else { 2 }) {
                changed.push((name, flag, state));
                continue;
            }
            let (dir, copy) = if script == SEED {
                (w.base(), w.base().join("g-2"))
            } else {
                (w.home.join("fleet-work"), job.clone())
            };
            assert_eq!(leftovers(&dir).len(), usize::from(!removed), "{name}");
            if removed {
                assert!(out.status.success(), "{out:?}");
                same_tree(&copy, &source, name);
            } else if script == DIRECTORY {
                let text = String::from_utf8_lossy(&out.stdout);
                assert!(!text.contains("FLEET_BASE_APPLIED"), "{text}");
                assert_eq!(fs::read_dir(&job).unwrap().count(), 0);
            } else {
                assert!(!out.status.success(), "{out:?}");
                assert_eq!(copy.exists(), script == APPLY);
            }
        }
    }
    assert!(changed.is_empty(), "Changed outside: {changed:?}");
}

/// `cp` must never add its files to the rest of a failed clone.
#[test]
fn a_failed_clone_is_removed_before_cp_starts() {
    let partial = "mkdir -p \"$3/sub/shut\"; for f in stale sub/stale sub/shut/stale; do echo bad > \"$3/$f\"; done";
    let ends = [
        ("agent disappears", "rm \"$0\"; exit 1"),
        ("agent loses its mode", "chmod 600 \"$0\"; exit 1"),
        (
            "closed",
            "chmod 555 \"$3/sub/shut\" \"$3/sub\" \"$3\"; kill -9 $$",
        ),
        ("immutable", "chflags uchg \"$3/sub/shut\"; exit 1"),
        ("append only", "chflags uappnd \"$3/sub\"; exit 1"),
        ("unreadable", "chmod 0 \"$3/sub/shut\" \"$3/sub\"; exit 1"),
        (
            "links",
            "ln -s \"$HOME/outside\" \"$3/sub/shut/link\"; ln -s \"$HOME/outside/file\" \"$3/sub/file\"; cat \"$3/sub/shut/link/file\" \"$3/sub/file\" > \"$HOME/seen\"; chmod 555 \"$3/sub/shut\"; exit 1",
        ),
    ];
    for (case, end) in ends {
        let w = Worker::new();
        let job = w.work("job");
        let base = w.generation();
        fs::create_dir(base.join("sub")).unwrap();
        for file in ["top", "sub/file"] {
            fs::write(base.join(file), file).unwrap();
        }
        w.sh("mkdir outside; echo x > outside/file; chmod 400 outside/file; chmod 500 outside");
        let state = || w.sh("stat -f '%N %p %Sf %Fc' outside outside/file");
        let before = state();
        for script in [DIRECTORY, APPLY, SEED] {
            executable(&w.agent(), &format!("#!/bin/sh\n{partial}\n{end}\n"));
            // The first script fills the directory of the job, the second one replaces it.
            if script == APPLY {
                fs::remove_dir_all(&job).unwrap();
            }
            let out = finish(w.start(script, &job));
            let copy = if script == SEED {
                w.base().join("g-2")
            } else {
                job.clone()
            };
            assert_eq!(
                script == DIRECTORY,
                out.contains("FLEET_BASE_APPLIED=1"),
                "{case}: {out}"
            );
            same_tree(&copy, &base, case);
            assert_eq!(leftovers(&w.base()), [""; 0], "{case}");
            assert_eq!(leftovers(&w.home.join("fleet-work")), [""; 0], "{case}");
            if case == "links" {
                // Both links led to the file outside.
                let seen = w.home.join("seen");
                assert_eq!(fs::read(&seen).unwrap(), b"x\nx\n");
                fs::remove_file(seen).unwrap();
            }
        }
        assert_eq!(state(), before, "{case}");
    }
}

/// The agent could neither set the time of such a directory nor remove it. `cp` of macOS 15 fails
/// on some of them too. Then no base is used, and no part of the copy stays.
#[test]
fn a_protected_directory_goes_to_cp() {
    for (flag, fails) in [("uchg", false), ("uappnd", false), ("uchg", true)] {
        let case = format!("{flag}, cp fails: {fails}");
        let w = Worker::new();
        w.install();
        let base = w.generation();
        fs::create_dir_all(base.join("sub/shut")).unwrap();
        for file in ["top", "sub/shut/file"] {
            fs::write(base.join(file), file).unwrap();
        }
        w.sh(&format!(
            "chmod 555 '{0}/sub'; chflags {flag} '{0}/sub/shut'",
            base.display()
        ));
        if fails {
            let fake = "#!/bin/sh\n/bin/cp \"$@\"\nexit 1\n";
            executable(&w.p.root().join("bin/cp"), fake);
        }
        let probe = format!(
            "mkdir probe && {{ cp -cRPp '{0}/.' probe/ || cp -RPp '{0}/.' probe/; }} && echo yes",
            base.display()
        );
        let copied = w.sh(&probe) == "yes\n";
        assert!(!(fails && copied), "{case}");
        for (script, name) in [(DIRECTORY, "a"), (APPLY, "b")] {
            let job = w.work(name);
            let out = w.start(script, &job).wait_with_output().unwrap();
            let applied = String::from_utf8_lossy(&out.stdout).contains("FLEET_BASE_APPLIED=1");
            // `directory.sh` goes on without the base.
            assert_eq!(out.status.success(), copied || script == DIRECTORY);
            assert_eq!(applied, copied && script == DIRECTORY, "{case}: {out:?}");
            if copied {
                same_tree(&job, &base, &case);
            } else {
                assert_eq!(tree(&job), BTreeSet::new(), "{case}");
            }
            assert_eq!(leftovers(&w.home.join("fleet-work")), [""; 0], "{case}");
        }
        let source = w.work("source");
        fs::create_dir_all(source.join("shut")).unwrap();
        fs::write(source.join("shut/file"), "file").unwrap();
        w.sh(&format!("chflags {flag} '{}/shut'", source.display()));
        let out = w.start(SEED, &source).wait_with_output().unwrap();
        assert_eq!(out.status.success(), copied, "{case}: {out:?}");
        if copied {
            same_tree(&w.base().join("g-2"), &source, &case);
        } else {
            assert!(!w.base().join("g-2").exists(), "{case}");
        }
        assert_eq!(leftovers(&w.base()), [""; 0], "{case}");
    }
}
