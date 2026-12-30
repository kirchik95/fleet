use super::*;
use std::os::unix::fs::PermissionsExt;

fn fixture() -> (tempfile::TempDir, Endpoint, PathBuf, HostConfig) {
    let dir = tempfile::tempdir().unwrap();
    // A read-only open turns the path into a URI.
    let ep = Endpoint::new(
        &dir.path().join("a b?c#d%20"),
        "hosts".as_ref(),
        "/bin/ssh".as_ref(),
    );
    let store = ep.socket.with_extension("sqlite3");
    let host = HostConfig {
        name: "w1".into(),
        ssh: "w1".into(),
        ..Default::default()
    };
    (dir, ep, store, host)
}

fn launch(ep: &Endpoint, host: &HostConfig, id: &str) {
    let mut event = Launch::default();
    event.submission.set_forecast([7; 32], None);
    ep.record_launch(Some(host), Some(id), "user", Outcome::Accepted, &event)
        .unwrap();
}

/// The writer of Fleet 0.35.0 and earlier: default settings and a normal close.
fn old_launch(ep: &Endpoint, id: &str) {
    let mut db = ep.stats_db(true).unwrap().unwrap();
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    tx.execute_batch(include_str!("../schema.sql")).unwrap();
    tx.execute(
        "INSERT INTO launches VALUES(x'00',?,?,'user','accepted',NULL,0,0,NULL,NULL)",
        params![timestamp(), id],
    )
    .unwrap();
    tx.commit().unwrap();
}

fn launches(db: &Connection) -> usize {
    db.query_row("SELECT count(DISTINCT id) FROM launches", [], |r| r.get(0))
        .unwrap()
}

fn mode(db: &Connection) -> String {
    db.query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap()
}

#[test]
fn a_launch_leaves_the_store_alone_until_the_log_is_large() {
    let (_dir, ep, store, host) = fixture();
    launch(&ep, &host, "first");
    let before = fs::read(&store).unwrap();
    launch(&ep, &host, "second");
    // SQLite flushes the drive only to copy the log. Neither launch did that.
    assert_eq!(fs::read(&store).unwrap(), before);
    assert_eq!(launches(&ep.stats_db(false).unwrap().unwrap()), 2);

    let log = || fs::metadata(log_file(&store)).unwrap().len();
    let (mut copies, mut largest, mut count) = (0, 0, 2);
    while copies < 2 {
        launch(&ep, &host, &format!("job-{count}"));
        count += 1;
        largest = largest.max(log());
        copies += usize::from(log() == 0);
    }
    assert!(count > 40, "{count} launches for two copies");
    assert!(largest <= LOG_LIMIT);
    // The log is empty, so the store alone must hold every launch.
    let copy = store.with_extension("copy");
    fs::copy(&store, &copy).unwrap();
    assert_eq!(launches(&Connection::open(copy).unwrap()), count);
}

#[test]
fn an_idle_connection_does_not_let_the_log_grow() {
    let (_dir, ep, store, host) = fixture();
    launch(&ep, &host, "first");
    // For example, the user looks at the store with another program.
    let idle = ep.stats_db(false).unwrap().unwrap();
    assert_eq!(launches(&idle), 1);
    for i in 0..80 {
        launch(&ep, &host, &format!("job-{i}"));
        let log = fs::metadata(log_file(&store)).unwrap().len();
        assert!(log <= LOG_LIMIT, "{log} bytes after {i}");
    }
    assert_eq!(launches(&idle), 81);
}

#[test]
fn older_clients_can_share_the_store_and_take_it_back() {
    let (_dir, ep, store, host) = fixture();
    old_launch(&ep, "old");
    assert_eq!(mode(&ep.stats_db(false).unwrap().unwrap()), "delete");
    std::thread::scope(|s| {
        for t in 0..8 {
            let (ep, host) = (&ep, &host);
            s.spawn(move || {
                for i in 0..25 {
                    let id = format!("{t}-{i}");
                    if t % 2 == 0 {
                        launch(ep, host, &id);
                    } else {
                        old_launch(ep, &id);
                    }
                    let db = ep.stats_db(false).unwrap().unwrap();
                    assert!(launches(&db) > i);
                }
            });
        }
    });
    launch(&ep, &host, "last new");
    assert!(log_file(&store).exists());
    // After a rollback the last connection of an old client empties the log.
    old_launch(&ep, "last old");
    assert!(!log_file(&store).exists());
    let db = ep.stats_db(false).unwrap().unwrap();
    assert_eq!((mode(&db).as_str(), launches(&db)), ("wal", 203));
    let check: String = db
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!(check, "ok");
}

fn allow(ep: &Endpoint, write: bool) {
    let set = |path: &Path, mode| fs::set_permissions(path, fs::Permissions::from_mode(mode));
    for entry in fs::read_dir(&ep.directory).unwrap() {
        set(&entry.unwrap().path(), if write { 0o600 } else { 0o400 }).unwrap();
    }
    set(&ep.directory, if write { 0o700 } else { 0o500 }).unwrap();
}

#[test]
fn reading_needs_no_write_access() {
    let (_dir, ep, store, host) = fixture();
    launch(&ep, &host, "new");
    let allow = |write| allow(&ep, write);
    let read = || ep.statistics(std::slice::from_ref(&host), 1).unwrap();
    assert!(log_file(&store).exists());
    allow(false);
    assert_eq!(read().analytics.accepted, 1);
    allow(true);
    // An older client removes the log of a store that stays in the log mode.
    old_launch(&ep, "old");
    assert!(!log_file(&store).exists());
    allow(false);
    assert_eq!(launches(&ep.stats_db(false).unwrap().unwrap()), 2);
    assert_eq!(read().analytics.accepted, 1);
    allow(true);
}

#[test]
fn an_unfinished_write_of_an_older_client_is_not_readable() {
    let (_dir, ep, store, host) = fixture();
    old_launch(&ep, "old");
    let db = ep.stats_db(true).unwrap().unwrap();
    // Change the file before the commit, as a large write does. Then copy both files,
    // as if the client was killed at this moment.
    db.execute_batch(
        "PRAGMA cache_size=1; BEGIN IMMEDIATE;
         WITH n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<5000)
         INSERT INTO joined_requests SELECT x'00',i,'request' FROM n",
    )
    .unwrap();
    let journal = store.with_extension("sqlite3-journal");
    let killed = [&store, &journal].map(|path| fs::read(path).unwrap());
    db.execute_batch("ROLLBACK").unwrap();
    drop(db);
    fs::write(&store, &killed[0]).unwrap();
    fs::write(&journal, &killed[1]).unwrap();
    allow(&ep, false);
    assert!(ep.statistics(std::slice::from_ref(&host), 1).is_err());
    allow(&ep, true);
    launch(&ep, &host, "new");
    assert_eq!(launches(&ep.stats_db(false).unwrap().unwrap()), 2);
}

#[test]
fn an_unknown_file_system_keeps_the_rollback_journal() {
    assert!(!is_local("/proc/self/status".as_ref()));
    assert!(!is_local("/missing".as_ref()));
    let (_dir, ep, store, host) = fixture();
    launch(&ep, &host, "log");
    let db = ep.stats_db(true).unwrap().unwrap();
    // The user moved the store, or an earlier client saw another file system.
    assert!(!choose(&db, false).unwrap());
    assert_eq!((mode(&db).as_str(), launches(&db)), ("delete", 1));
    assert!(!log_file(&store).exists());
    let sync: i64 = db
        .query_row("PRAGMA synchronous", [], |r| r.get(0))
        .unwrap();
    assert_eq!(sync, 2);
    assert!(!choose(&db, false).unwrap());
    // Another reader blocks a switch. The writer goes on with the current journal.
    let other = ep.stats_db(false).unwrap().unwrap();
    other.execute_batch("BEGIN").unwrap();
    assert_eq!(launches(&other), 1);
    assert!(!choose(&db, true).unwrap());
    assert_eq!(mode(&db), "delete");
    drop(other);
    assert!(choose(&db, true).unwrap());
}

#[test]
fn a_preview_reads_the_last_records_during_a_write() {
    let (_dir, ep, _, host) = fixture();
    launch(&ep, &host, "one");
    let writer = ep.stats_db(true).unwrap().unwrap();
    writer
        .execute_batch("BEGIN EXCLUSIVE; DELETE FROM launches")
        .unwrap();
    let db = ep.stats_db(false).unwrap().unwrap();
    db.busy_timeout(Duration::ZERO).unwrap();
    assert_eq!(launches(&db), 1);
}
