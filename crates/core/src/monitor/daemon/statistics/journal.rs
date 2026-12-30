//! Linux only. Keep new records in SQLite's write-ahead log, so that a launch does not
//! wait for the drive.
//!
//! A write with the rollback journal flushes the drive four times, and launches at the same
//! time wait in line for it. On macOS the same calls do not flush the drive. It keeps the
//! rollback journal.
//!
//! A record survives a killed process. A power loss can drop the newest records. It cannot
//! damage the file.
use super::*;
use rusqlite::{ErrorCode, config::DbConfig};
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

#[cfg(test)]
mod tests;

/// The first connection reads the whole log. Older clients start to copy it at twice this size.
const LOG_LIMIT: u64 = 2 << 20;

fn log_file(store: &Path) -> PathBuf {
    store.with_extension("sqlite3-wal")
}

/// All users of the log must share memory. Network and FUSE file systems do not promise that,
/// so accept only known local ones.
fn is_local(store: &Path) -> bool {
    let Ok(path) = std::ffi::CString::new(store.as_os_str().as_bytes()) else {
        return false;
    };
    let mut info = MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: the path ends with NUL. A successful call fills the whole structure.
    let kind = unsafe {
        if libc::statfs(path.as_ptr(), info.as_mut_ptr()) != 0 {
            return false;
        }
        info.assume_init().f_type as u32
    };
    [
        libc::EXT4_SUPER_MAGIC as u32,
        libc::XFS_SUPER_MAGIC as u32,
        libc::BTRFS_SUPER_MAGIC as u32,
        libc::F2FS_SUPER_MAGIC as u32,
        libc::OVERLAYFS_SUPER_MAGIC as u32,
        libc::TMPFS_MAGIC as u32,
    ]
    .contains(&kind)
}

/// Prepare a new connection for one write. Return whether the write goes to the log.
pub(super) fn prepare(db: &Connection, store: &Path) -> Result<bool> {
    choose(db, is_local(store))
}

fn choose(db: &Connection, log: bool) -> Result<bool> {
    let is_log = |sql| db.query_row(sql, [], |r| Ok(r.get::<_, String>(0)? == "wal"));
    if !log {
        db.busy_timeout(Duration::ZERO)?;
    }
    let mut now = is_log("PRAGMA journal_mode");
    if now == Ok(!log) {
        // A switch needs the store for itself. Do not wait: the next write can try again.
        db.busy_timeout(Duration::ZERO)?;
        now = is_log(if log {
            "PRAGMA journal_mode=WAL"
        } else {
            "PRAGMA journal_mode=DELETE"
        });
    }
    db.busy_timeout(LOCK_WAIT)?;
    let log = log && now == Ok(true);
    if log {
        // By default SQLite copies the log into the store each time the last connection closes.
        // That takes as many flushes as the rollback journal. `trim` copies many writes at once.
        db.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
        db.execute_batch("PRAGMA synchronous=NORMAL; PRAGMA wal_autocheckpoint=0")?;
    }
    Ok(log)
}

/// Copy a large log into the store and empty it. The record is already saved, so a failure
/// here is not an error: the next write tries again.
pub(super) fn trim(db: &Connection, store: &Path) {
    if fs::metadata(log_file(store)).is_ok_and(|log| log.len() > LOG_LIMIT)
        && db.busy_timeout(Duration::ZERO).is_ok()
    {
        // The first step does the slow part and lets other launches write.
        for step in ["PASSIVE", "TRUNCATE"] {
            let _ = db.query_row(&format!("PRAGMA wal_checkpoint({step})"), [], |_| Ok(()));
        }
    }
}

/// SQLite creates a missing log even to read a store. A sandbox can forbid that. The store
/// is then complete without a log, so read the file as it is.
pub(super) fn reader(db: Connection, store: &Path) -> Result<Connection> {
    if log_file(store).exists() {
        return Ok(db);
    }
    db.busy_timeout(Duration::ZERO)?;
    let first = db.query_row("PRAGMA schema_version", [], |_| Ok(()));
    db.busy_timeout(LOCK_WAIT)?;
    // Keep every other error. An unfinished write with the rollback journal is also
    // "read only", but then the file is not complete.
    let Err(rusqlite::Error::SqliteFailure(error, _)) = first else {
        return Ok(db);
    };
    if error.code != ErrorCode::CannotOpen
        && error.extended_code != rusqlite::ffi::SQLITE_READONLY_DIRECTORY
    {
        return Ok(db);
    }
    let mut uri = String::from("file:");
    for &byte in store.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-_.~".contains(&byte) {
            uri.push(byte.into());
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri.push_str("?immutable=1");
    Ok(Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_URI,
    )?)
}
