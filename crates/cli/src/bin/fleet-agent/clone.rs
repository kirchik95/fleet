//! Copy a Git base on a macOS worker. `cp -c` makes several system calls for each file.
//! `clonefile` can also take a directory. Apple advises against that: every rename on the
//! volume waits until the call returns, 0.7 s for 100,000 files. So each call here gets a
//! limited part of the tree, and other jobs wait no longer than next to `cp`.
use anyhow::{Context, Result, ensure};
use std::ffi::{CString, OsString, c_char, c_int, c_void};
use std::fs::{self, File, Metadata};
use std::io::{Error, ErrorKind};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// Clones of this size take 15 to 25 ms. A lower limit makes the whole copy slower.
const MAX_ENTRIES: usize = 1000;

// The `libc` crate declares neither this flag nor the access lists of macOS.
const CLONE_NOFOLLOW: u32 = 1;
const ACL_TYPE_EXTENDED: c_int = 0x100;
unsafe extern "C" {
    fn acl_get_link_np(path: *const c_char, kind: c_int) -> *mut c_void;
    fn acl_free(list: *mut c_void) -> c_int;
}

struct Directory {
    name: OsString,
    meta: Metadata,
    /// Everything inside, at any depth, and the directory itself.
    entries: usize,
    children: Vec<Directory>,
}

/// Make `to`, an empty directory that the caller has just created, a copy of `from`.
/// The result equals `cp -cRPp from/. to/`. After an error the caller must remove `to`.
pub fn tree(from: &Path, to: &Path) -> Result<()> {
    copy_tree(from, to, MAX_ENTRIES)
}

fn copy_tree(from: &Path, to: &Path, limit: usize) -> Result<()> {
    // A list here comes from the parent. `cp` passes it on to each item, a clone does not.
    ensure!(!has_access_list(to)?, "Inherited access list");
    let source = scan(from, OsString::new())?;
    // Without a queue the calls of parallel copies leave no gap for a rename. The system
    // releases the lock when a process ends.
    let turn = File::open(std::env::current_exe()?)?;
    // This refuses a file, a link or a directory with content.
    fs::remove_dir(to)?;
    copy(&source, from, to, limit, &turn)
}

fn scan(path: &Path, name: OsString) -> Result<Directory> {
    let meta = path.symlink_metadata()?;
    ensure!(meta.is_dir(), "Expected a directory");
    // `cp -p` keeps the list of a directory, a clone loses it.
    ensure!(!has_access_list(path)?, "Directory with an access list");
    let (mut entries, mut children) = (1, vec![]);
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            let child = scan(&entry.path(), entry.file_name())?;
            entries += child.entries;
            children.push(child);
        } else {
            entries += 1;
        }
    }
    Ok(Directory {
        name,
        meta,
        entries,
        children,
    })
}

fn copy(dir: &Directory, from: &Path, to: &Path, limit: usize, turn: &File) -> Result<()> {
    if dir.entries <= limit {
        turn.lock()?;
        clone(from, to)?;
        turn.unlock()?;
        let group = to.symlink_metadata()?.gid();
        return restore(dir, to, group);
    }
    fs::create_dir(to)?;
    let group = to.symlink_metadata()?.gid();
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            clone(&entry.path(), &to.join(entry.file_name()))?;
        }
    }
    for child in &dir.children {
        let (from, to) = (from.join(&child.name), to.join(&child.name));
        copy(child, &from, &to, limit, turn)?;
    }
    // Last, because the mode can forbid new files.
    copy_metadata(from, to)?;
    restore_one(dir, to, group)
}

/// A clone keeps everything about its files. Its directories get the time of the call
/// and the group of the parent, where `cp -p` keeps both.
fn restore(dir: &Directory, to: &Path, group: u32) -> Result<()> {
    for child in &dir.children {
        restore(child, &to.join(&child.name), group)?;
    }
    restore_one(dir, to, group)
}

fn restore_one(dir: &Directory, to: &Path, group: u32) -> Result<()> {
    if dir.meta.gid() != group {
        std::os::unix::fs::lchown(to, None, Some(dir.meta.gid()))?;
        // The change of the group can clear bits of the mode.
        fs::set_permissions(to, dir.meta.permissions())?;
    }
    let time = |sec, nsec| libc::timespec {
        tv_sec: sec,
        tv_nsec: nsec,
    };
    let times = [
        time(dir.meta.atime(), dir.meta.atime_nsec()),
        time(dir.meta.mtime(), dir.meta.mtime_nsec()),
    ];
    let path = c_path(to)?;
    // SAFETY: `path` and `times` are valid for the whole call.
    check(unsafe {
        libc::utimensat(
            libc::AT_FDCWD,
            path.as_ptr(),
            times.as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    })
}

fn clone(from: &Path, to: &Path) -> Result<()> {
    let (from, to) = (c_path(from)?, c_path(to)?);
    // SAFETY: both strings are valid for the whole call. It refuses an existing `to`.
    check(unsafe { libc::clonefile(from.as_ptr(), to.as_ptr(), CLONE_NOFOLLOW) })
}

fn copy_metadata(from: &Path, to: &Path) -> Result<()> {
    let (from, to) = (c_path(from)?, c_path(to)?);
    let flags = libc::COPYFILE_METADATA | libc::COPYFILE_NOFOLLOW;
    // SAFETY: both strings are valid for the whole call. A null state is allowed.
    check(unsafe { libc::copyfile(from.as_ptr(), to.as_ptr(), std::ptr::null_mut(), flags) })
}

fn has_access_list(path: &Path) -> Result<bool> {
    let path = c_path(path)?;
    // SAFETY: `path` is valid for the whole call. The list is freed once, only if there is one.
    unsafe {
        let list = acl_get_link_np(path.as_ptr(), ACL_TYPE_EXTENDED);
        if !list.is_null() {
            acl_free(list);
            return Ok(true);
        }
    }
    let error = Error::last_os_error();
    ensure!(error.kind() == ErrorKind::NotFound, error);
    Ok(false)
}

fn c_path(path: &Path) -> Result<CString> {
    CString::new(path.as_os_str().as_bytes()).context("Invalid path")
}

fn check(status: c_int) -> Result<()> {
    ensure!(status == 0, Error::last_os_error());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::process::Command;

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
            let _ = Command::new("/bin/chmod")
                .args(["-R", "u+rwx"])
                .arg(self.0.path())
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
             ln src/a/one src/hard; ln -s a/one src/link; ln -s /etc src/outside; ln -s gone src/broken
             echo '#!/bin/sh' > src/a/run; chmod 755 src/a/run; chmod 4755 src/flat/1; chmod 600 src/flat/2
             xattr -w user.file v src/a/one; xattr -w user.dir v src/a/b; chflags nodump src/a/run
             chflags hidden src/a/b src/empty; chmod 750 src; chmod 700 src/a/b
             chmod +a 'everyone allow read' src/a/one src/flat/3
             chgrp everyone src/shared src/a/b/c; chmod 2775 src/shared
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
}
