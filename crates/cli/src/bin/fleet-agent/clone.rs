//! Copy a Git base on a macOS worker. `cp -c` makes several system calls for each file.
//! `clonefile` can also take a directory. Apple advises against that: every rename on the
//! volume waits until the call returns, 0.7 s for 100,000 files. So each call here gets a
//! limited part of the tree, and other jobs wait no longer than next to `cp`.
//!
//! Another process can change the source during the copy. The copy uses one listing of each
//! directory and reaches everything through open directories, never through a path that can
//! lead elsewhere. In the end every directory must be the one of the listing, without a change
//! since then. If not, the copy fails, and the caller starts again with `cp`.
use anyhow::{Result, ensure};
use rustix::fs::{
    AtFlags, Dir, FileType, Gid, Mode, OFlags, Stat, Timespec, Timestamps, chownat, fchmod, fchown,
    fstat, futimens, mkdirat, openat, statat,
};
use std::ffi::{CStr, CString, c_int, c_void};
use std::fs::File;
use std::io::{Error, ErrorKind};
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

/// Clones of this size take 15 to 25 ms. A lower limit makes the whole copy slower.
const MAX_ENTRIES: usize = 1000;

/// With these flags the agent could neither set the time of the copy nor could the caller
/// remove it.
const PROTECTED: u32 = libc::UF_IMMUTABLE | libc::UF_APPEND | libc::SF_IMMUTABLE | libc::SF_APPEND;

// The `libc` crate declares neither this flag nor the access lists of macOS.
const CLONE_NOFOLLOW: u32 = 1;
const ACL_TYPE_EXTENDED: c_int = 0x100;
unsafe extern "C" {
    fn acl_get_fd_np(fd: c_int, kind: c_int) -> *mut c_void;
    fn acl_free(list: *mut c_void) -> c_int;
}

struct Directory {
    name: CString,
    stat: Stat,
    /// Everything inside, at any depth, and the directory itself.
    entries: usize,
    /// Files and links.
    files: Vec<CString>,
    /// Links of another group than the copy gets.
    links: Vec<(CString, Gid)>,
    children: Vec<Directory>,
}

/// Make `to`, an empty directory that the caller has just created, a copy of `from`.
/// The result equals `cp -cRPp from/. to/`. After an error the caller must remove `to`.
pub fn tree(from: &Path, to: &Path) -> Result<()> {
    copy_tree(from, to, MAX_ENTRIES)
}

fn copy_tree(from: &Path, to: &Path, limit: usize) -> Result<()> {
    let open = |path| {
        let flags = libc::O_DIRECTORY | libc::O_NOFOLLOW;
        File::options().read(true).custom_flags(flags).open(path)
    };
    let (from, to) = (open(from)?, open(to)?);
    ensure!(
        list(&mut Dir::read_from(&to)?)?.is_empty(),
        "The destination is not empty"
    );
    // A list here comes from the parent. `cp` passes it on to each item, a clone does not.
    ensure!(!has_access_list(&to)?, "Inherited access list");
    // Everything in the copy gets this group at first.
    let group = fstat(&to)?.st_gid;
    let source = scan(from.try_clone()?, CString::default(), group)?;
    reached("scan");
    // Without a queue the calls of parallel copies leave no gap for a rename. The system
    // releases the lock when a process ends.
    let turn = File::open(std::env::current_exe()?)?;
    let copy = Copy { limit, group, turn };
    copy.fill(&source, &from, &to)?;
    reached("copy");
    source.expect_same(&fstat(&from)?)?;
    unchanged(&source, &from)
}

fn scan(from: File, name: CString, group: u32) -> Result<Directory> {
    // Before the listing: a later change of the directory changes its time.
    let stat = fstat(&from)?;
    ensure!(stat.st_flags & PROTECTED == 0, "Protected directory");
    // `cp -p` keeps the list of a directory, a clone loses it.
    ensure!(!has_access_list(&from)?, "Directory with an access list");
    let mut from = Dir::new(from)?;
    let listing = list(&mut from)?;
    let from = from.fd()?;
    let mut dir = Directory {
        name,
        stat,
        entries: 1,
        files: vec![],
        links: vec![],
        children: vec![],
    };
    for (name, kind) in listing {
        if kind == FileType::Directory {
            let child = scan(open(from, &name)?, name, group)?;
            dir.entries += child.entries;
            dir.children.push(child);
            continue;
        }
        // `cp` skips a socket and makes a new pipe.
        ensure!(
            matches!(kind, FileType::RegularFile | FileType::Symlink),
            "Special file"
        );
        if kind == FileType::Symlink {
            let gid = statat(from, &name, AtFlags::SYMLINK_NOFOLLOW)?.st_gid;
            if gid != group {
                dir.links.push((name.clone(), Gid::from_raw(gid)));
            }
        }
        dir.entries += 1;
        dir.files.push(name);
    }
    Ok(dir)
}

impl Directory {
    fn expect_same(&self, now: &Stat) -> Result<()> {
        let state = |stat: &Stat| {
            let changed = (stat.st_ctime, stat.st_ctime_nsec);
            let modified = (stat.st_mtime, stat.st_mtime_nsec);
            (stat.st_dev, stat.st_ino, modified, changed)
        };
        ensure!(state(&self.stat) == state(now), "The source has changed");
        Ok(())
    }

    /// Open this directory of the source again. A link or another directory is an error.
    fn open_in(&self, parent: &File) -> Result<File> {
        let dir = open(parent, &self.name)?;
        self.expect_same(&fstat(&dir)?)?;
        Ok(dir)
    }
}

/// Adding, removing or renaming an entry changes the time of its directory. So the listings
/// were complete all the time.
fn unchanged(dir: &Directory, from: &File) -> Result<()> {
    for child in &dir.children {
        child.expect_same(&statat(from, &child.name, AtFlags::SYMLINK_NOFOLLOW)?)?;
        if !child.children.is_empty() {
            unchanged(child, &open(from, &child.name)?)?;
        }
    }
    Ok(())
}

struct Copy {
    limit: usize,
    group: u32,
    turn: File,
}

impl Copy {
    fn fill(&self, dir: &Directory, from: &File, to: &File) -> Result<()> {
        for name in &dir.files {
            // SAFETY: the descriptors and the name are valid for the whole call. It refuses an
            // existing file and copies a link as a link.
            check(unsafe {
                let (from, to) = (from.as_raw_fd(), to.as_raw_fd());
                libc::clonefileat(from, name.as_ptr(), to, name.as_ptr(), CLONE_NOFOLLOW)
            })?;
        }
        for child in &dir.children {
            let source = child.open_in(from)?;
            if child.entries <= self.limit {
                self.turn.lock()?;
                // SAFETY: as above. The descriptor is the directory of the listing.
                check(unsafe {
                    let (from, to) = (source.as_raw_fd(), to.as_raw_fd());
                    libc::fclonefileat(from, to, child.name.as_ptr(), 0)
                })?;
                self.turn.unlock()?;
                reached("clone");
                self.restore(child, &open(to, &child.name)?)?;
            } else {
                mkdirat(to, &child.name, Mode::RWXU)?;
                self.fill(child, &source, &open(to, &child.name)?)?;
            }
        }
        // Last, because the mode can forbid new files.
        // SAFETY: both descriptors are valid for the whole call. A null state is allowed.
        check(unsafe {
            let (from, to) = (from.as_raw_fd(), to.as_raw_fd());
            libc::fcopyfile(from, to, std::ptr::null_mut(), libc::COPYFILE_METADATA)
        })?;
        self.restore_one(dir, to)
    }

    /// A clone gives its directories the time of the call. Its directories and links get the
    /// group of the parent. `cp -p` keeps all this. Both give a file the group of the parent.
    fn restore(&self, dir: &Directory, to: &File) -> Result<()> {
        for child in &dir.children {
            self.restore(child, &open(to, &child.name)?)?;
        }
        self.restore_one(dir, to)
    }

    fn restore_one(&self, dir: &Directory, to: &File) -> Result<()> {
        for (name, group) in &dir.links {
            chownat(to, name, None, Some(*group), AtFlags::SYMLINK_NOFOLLOW)?;
        }
        if dir.stat.st_gid != self.group {
            fchown(to, None, Some(Gid::from_raw(dir.stat.st_gid)))?;
            // The change of the group can clear bits of the mode.
            fchmod(to, Mode::from_raw_mode(dir.stat.st_mode))?;
        }
        let time = |tv_sec, tv_nsec| Timespec { tv_sec, tv_nsec };
        futimens(
            to,
            &Timestamps {
                last_access: time(dir.stat.st_atime, dir.stat.st_atime_nsec),
                last_modification: time(dir.stat.st_mtime, dir.stat.st_mtime_nsec),
            },
        )?;
        Ok(())
    }
}

fn open(parent: impl AsFd, name: &CStr) -> Result<File> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    Ok(openat(parent, name, flags, Mode::empty())?.into())
}

fn list(dir: &mut Dir) -> Result<Vec<(CString, FileType)>> {
    let mut entries = vec![];
    for entry in dir {
        let entry = entry?;
        if !matches!(entry.file_name().to_bytes(), b"." | b"..") {
            entries.push((entry.file_name().to_owned(), entry.file_type()));
        }
    }
    Ok(entries)
}

fn has_access_list(dir: &File) -> Result<bool> {
    // SAFETY: the descriptor is valid for the whole call. The list is freed once, only if
    // there is one.
    unsafe {
        let list = acl_get_fd_np(dir.as_raw_fd(), ACL_TYPE_EXTENDED);
        if !list.is_null() {
            acl_free(list);
            return Ok(true);
        }
    }
    let error = Error::last_os_error();
    ensure!(error.kind() == ErrorKind::NotFound, error);
    Ok(false)
}

fn check(status: c_int) -> Result<()> {
    ensure!(status == 0, Error::last_os_error());
    Ok(())
}

#[cfg(not(test))]
fn reached(_: &str) {}

/// Tests change the trees at these points.
#[cfg(test)]
fn reached(point: &str) {
    tests::REACHED.with_borrow_mut(|action| action(point));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::process::Command;

    type Action = Box<dyn FnMut(&str)>;
    thread_local! {
        pub static REACHED: RefCell<Action> = RefCell::new(Box::new(|_| ()));
    }

    /// Copy `src` to `to` and run `script` in `root` once, when the copy reaches `point`.
    fn copy_with_change(
        root: &Path,
        limit: usize,
        point: &'static str,
        script: &str,
    ) -> Result<()> {
        let (dir, script) = (root.to_owned(), script.to_owned());
        let mut waiting = true;
        REACHED.set(Box::new(move |now| {
            if now == point && std::mem::take(&mut waiting) {
                sh(&dir, &script);
            }
        }));
        let _ = fs::create_dir(root.join("to"));
        let copied = copy_tree(&root.join("src"), &root.join("to"), limit);
        REACHED.set(Box::new(|_| ()));
        copied
    }

    fn sh(dir: &Path, script: &str) -> String {
        let out = Command::new("/bin/sh")
            .env("PATH", "/usr/bin:/bin")
            .args(["-euc", script])
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "{script}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    /// Names, types, modes, owners, times, sizes, flags, link counts and targets, then
    /// extended attributes, access lists and contents.
    fn describe(dir: &Path) -> String {
        sh(
            dir,
            "find . -exec stat -f '%N %Sp %Mp%Lp %u:%g %Fm %z %f %l %Y' {} + | LC_ALL=C sort
             find . ! -type l | LC_ALL=C sort | while read -r p; do
               ls -lde \"$p\" | sed 1d; xattr -l \"$p\" | grep -v '^com.apple.provenance'; done || true
             find . -type f | LC_ALL=C sort | while read -r p; do echo \"$p\"; cat \"$p\"; done",
        )
    }

    struct Fixture(tempfile::TempDir);
    impl Drop for Fixture {
        /// The closed directories would survive the removal of the temporary one.
        fn drop(&mut self) {
            let _ = Command::new("/bin/sh")
                .args(["-c", "chflags -R 0 .; chmod -R u+rwx ."])
                .current_dir(self.0.path())
                .output();
        }
    }

    fn fixture() -> Fixture {
        let fixture = Fixture(tempfile::tempdir().unwrap());
        sh(
            fixture.0.path(),
            "mkdir -p src/a/b/c src/empty src/closed src/shared src/flat 'src/two words'
             echo one > src/a/one; echo two > src/a/b/two; echo deep > src/a/b/c/deep
             echo dash > src/-dash; echo space > 'src/two words/a file'; echo hidden > src/.hidden
             for i in 1 2 3 4 5 6 7 8 9; do echo $i > src/flat/$i; done
             ln src/a/one src/hard; ln -s a/one src/link; ln -s /nowhere/absolute src/outside; ln -s gone src/broken
             echo '#!/bin/sh' > src/a/run; chmod 755 src/a/run; chmod 4755 src/flat/1; chmod 600 src/flat/2
             xattr -w user.file v src/a/one; xattr -w user.dir v src/a/b; chflags nodump src/a/run
             chflags hidden src/a/b src/empty; chmod 750 src; chmod 700 src/a/b
             chmod +a 'everyone allow read' src/a/one src/flat/3
             chgrp -h everyone src/shared src/a/b/c src/link src/flat/4; chmod 2775 src/shared
             ln -s up src/a/b/far; ln -s /nowhere src/flat/far; chgrp -h everyone src/a/b/far src/flat/far
             echo r > src/closed/r; chmod 444 src/closed/r; chmod 555 src/closed
             find src -exec touch -ht 202001020304.05 {} +; touch -t 201901020304.05 src/a/b src",
        );
        fixture
    }

    #[test]
    fn equals_the_copy_of_cp_at_any_limit() {
        let fixture = fixture();
        let root = fixture.0.path();
        sh(root, "mkdir cp; cp -cRPp src/. cp/");
        let (source, expected) = (describe(&root.join("src")), describe(&root.join("cp")));
        for limit in [1, 2, 5, 12, MAX_ENTRIES] {
            let to = root.join(format!("limit{limit}"));
            fs::create_dir(&to).unwrap();
            copy_tree(&root.join("src"), &to, limit).unwrap();
            assert_eq!(describe(&to), expected, "limit {limit}");
        }
        assert_eq!(describe(&root.join("src")), source);
    }

    #[test]
    fn copies_do_not_share_later_changes() {
        let fixture = fixture();
        let root = fixture.0.path();
        for name in ["first", "second"] {
            fs::create_dir(root.join(name)).unwrap();
            tree(&root.join("src"), &root.join(name)).unwrap();
        }
        let source = describe(&root.join("src"));
        let second = describe(&root.join("second"));
        sh(
            root,
            "echo changed > first/a/one; echo more >> first/a/b/two; rm first/a/b/c/deep
             mkdir first/new; chmod 700 first/flat; mv first/hard first/moved",
        );
        assert_eq!(describe(&root.join("src")), source);
        assert_eq!(describe(&root.join("second")), second);
    }

    #[test]
    fn refuses_a_destination_that_is_not_an_empty_directory() {
        let fixture = fixture();
        let root = fixture.0.path();
        let src = root.join("src");
        fs::create_dir(root.join("full")).unwrap();
        fs::write(root.join("full/mine"), "keep").unwrap();
        fs::write(root.join("file"), "keep").unwrap();
        fs::create_dir(root.join("other")).unwrap();
        symlink("other", root.join("link")).unwrap();
        for name in ["full", "file", "link", "missing"] {
            tree(&src, &root.join(name)).unwrap_err();
        }
        assert_eq!(fs::read(root.join("full/mine")).unwrap(), b"keep");
        assert_eq!(fs::read(root.join("file")).unwrap(), b"keep");
        assert!(root.join("link").is_symlink());
        assert_eq!(fs::read_dir(root.join("other")).unwrap().count(), 0);
        // A link in place of the source is not followed either.
        symlink("src", root.join("source-link")).unwrap();
        tree(&root.join("source-link"), &root.join("other")).unwrap_err();
        assert_eq!(fs::read_dir(root.join("other")).unwrap().count(), 0);
    }

    #[test]
    fn leaves_access_lists_and_closed_files_to_cp() {
        let fixture = fixture();
        let root = fixture.0.path();
        sh(
            root,
            "mkdir parent; chmod +a 'everyone allow list,file_inherit,directory_inherit' parent
             mkdir parent/to to",
        );
        let error = tree(&root.join("src"), &root.join("parent/to")).unwrap_err();
        assert_eq!(error.to_string(), "Inherited access list");
        assert!(root.join("parent/to").is_dir());

        sh(root, "mkdir listed; chmod +a 'everyone allow list' src/a/b");
        let error = tree(&root.join("src"), &root.join("listed")).unwrap_err();
        assert_eq!(error.to_string(), "Directory with an access list");
        sh(root, "chmod -N src/a/b");

        let closed = root.join("src/a/one");
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
        tree(&root.join("src"), &root.join("to")).unwrap_err();
    }

    #[test]
    fn a_change_of_a_listing_during_the_copy_is_an_error() {
        let changes = [
            "touch src/new",
            "touch src/a/b/c/new",
            "rm src/flat/9",
            "mv src/flat/9 src/a/b/c/9",
            "mkdir src/flat/new; mv src/flat/9 src/flat/new/9",
            "mv src/flat/9 src/flat/ten",
            "echo new > other; mv other src/a/b/two",
            "rmdir src/empty",
            "chmod 711 src/flat",
            // The same names and contents in another directory.
            "cp -Rp src/a other; mv src/a old; mv other src/a",
            "mv src/a old; ln -s ../old src/a",
        ];
        for change in changes {
            for limit in [1, 5, MAX_ENTRIES] {
                for point in ["scan", "clone", "copy"] {
                    let fixture = fixture();
                    copy_with_change(fixture.0.path(), limit, point, change)
                        .expect_err(&format!("{change}, limit {limit}, after {point}"));
                }
            }
        }
    }

    #[test]
    fn new_contents_of_a_file_are_no_error() {
        let fixture = fixture();
        let root = fixture.0.path();
        copy_with_change(root, 1, "scan", "echo changed > src/a/b/two").unwrap();
        assert_eq!(fs::read(root.join("to/a/b/two")).unwrap(), b"changed\n");
    }

    #[test]
    fn a_link_never_leads_out_of_the_trees() {
        let swap_copies = "chmod -R u+w to
             for d in a closed empty flat shared 'two words'; do
               [ ! -d \"to/$d\" ] || { mv \"to/$d\" \"old $d\"; ln -s ../outside \"to/$d\"; }
             done";
        for limit in [1, MAX_ENTRIES] {
            for (point, swap) in [
                ("scan", "mv src/a old; ln -s ../outside src/a"),
                ("scan", "mv src/a/b old; ln -s ../../outside/b src/a/b"),
                ("clone", "mv src/a old; ln -s ../outside src/a"),
                // Not even the temporary directory of the copy.
                ("clone", swap_copies),
            ] {
                let fixture = fixture();
                let root = fixture.0.path();
                sh(
                    root,
                    "mkdir -p outside/b/c; echo private > outside/private; ln -s x outside/b/far
                     chmod 700 outside/b outside/b/c; touch -t 202001020304.05 outside/b/c outside/b outside",
                );
                let outside = || sh(root, "find outside -exec stat -f '%N %p %g %Fm %Fc' {} +");
                let before = outside();
                copy_with_change(root, limit, point, swap).unwrap_err();
                assert_eq!(outside(), before, "{swap}, limit {limit}");
                let found = sh(root, "find to -name private");
                assert_eq!(found, "", "{swap}, limit {limit}");
            }
        }
    }

    #[test]
    fn leaves_protected_directories_and_special_files_to_cp() {
        for (change, message) in [
            ("chflags uchg src/a/b", "Protected directory"),
            ("chflags uappnd src/a/b/c", "Protected directory"),
            ("mkfifo src/a/pipe", "Special file"),
        ] {
            let fixture = fixture();
            let root = fixture.0.path();
            sh(root, &format!("{change}; mkdir to"));
            let error = tree(&root.join("src"), &root.join("to")).unwrap_err();
            assert_eq!(error.to_string(), message);
            assert_eq!(fs::read_dir(root.join("to")).unwrap().count(), 0);
        }
    }
}
