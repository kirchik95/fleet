//! More workers and local clients than the daemon answers at once.
use super::*;
use std::io::Read;
use std::os::unix::net::UnixStream;
use std::process::Child;

/// Every stream repeats its reading before it expires. Every other call is a direct probe.
const SSH: &str = r#"#!/bin/sh
case "$*" in
  *'fleet-agent" stream 1')
    while read -r _; do
      printf '%s\n' '{"protocol":"1","version":"test","snapshot":"===META===\nCORES=8\n===JOBS===\n===HIST===\n===PROCS===\n"}'
      sleep 8
    done ;;
  *) printf '===META===\nCORES=8\n===JOBS===\n===HIST===\n===PROCS===\n' ;;
esac
"#;

fn limited(p: &Pool, limit: &str, args: &[&str]) -> Command {
    let mut c = p.cmd("/bin/sh");
    c.args(["-c", &format!("ulimit {limit}; exec \"$0\" \"$@\""), CLI]);
    c.args(args);
    c
}

/// Stops the private daemon even when a check fails.
struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn serve(p: &Pool, limit: &str) -> (Daemon, PathBuf) {
    let log = fs::File::create(p.root().join("daemon.log")).unwrap();
    let child = limited(p, limit, &["daemon", "serve"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
        .spawn()
        .unwrap();
    let daemon = Daemon(child);
    let socket = eventually(|| {
        fs::read_dir(p.root().join("state/daemon"))
            .ok()?
            .map(|entry| entry.unwrap().path())
            .find(|path| path.extension().is_some_and(|e| e == "sock"))
    });
    eventually(|| UnixStream::connect(&socket).ok());
    (daemon, socket)
}

/// `None` when the daemon misses the local deadline. It can be busy with 500 new SSH processes, or
/// clients that have just left can still fill its table.
fn status(p: &Pool) -> Option<Value> {
    let mut cmd = p.cmd(CLI);
    let out = cmd.args(["--json", "daemon", "status"]).output().unwrap();
    let status: Value = serde_json::from_slice(&out.stdout).unwrap();
    (status["running"] == true).then_some(status)
}

#[test]
fn large_pools_never_fall_back_to_ssh() {
    let p = Pool::new();
    executable(&p.root().join("ssh"), SSH);
    let names: Vec<_> = (0..500).map(|i| format!("n{i}")).collect();
    let rows: Vec<_> = names.iter().map(|n| json!({"name":n,"ssh":n})).collect();
    p.catalog(json!(rows));
    // The default of macOS terminals and login items. 500 connections need about 1,000.
    let limit = "-Sn 256";
    let (_daemon, _) = serve(&p, limit);
    eventually(|| {
        let status = status(&p)?;
        let workers = status["workers"].as_array().unwrap();
        (workers.iter().filter(|w| w["connected"] == true).count() == names.len()).then_some(())
    });
    for count in [7, 100, 200, 500] {
        let mut args = vec!["--json", "status"];
        args.extend(names[..count].iter().map(String::as_str));
        // A row can miss its 400 ms on a busy test machine. A connection limit below `count` would
        // fail every attempt.
        eventually(|| {
            let out = limited(&p, limit, &args).output().unwrap();
            assert!(out.status.success(), "{out:?}");
            let status: Value = serde_json::from_slice(&out.stdout).unwrap();
            let hosts = status["hosts"].as_array().unwrap();
            assert_eq!(hosts.len(), count);
            let cached = hosts.iter().filter(|h| h["transport"] == "daemon").count();
            (cached == count).then_some(())
        });
    }
}

#[test]
fn the_daemon_survives_a_full_descriptor_table() {
    // Other tests share this process. Leave them their descriptors.
    let mut files = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut files) };
    files.rlim_cur = files.rlim_cur.max(files.rlim_max.min(4096));
    assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &files) }, 0);
    let p = Pool::new();
    let (mut daemon, socket) = serve(&p, "-n 64");
    let log = p.root().join("daemon.log");
    let connect = |message: &[u8]| {
        let mut client = eventually(|| UnixStream::connect(&socket).ok());
        // A refused subscriber can already be closed.
        let _ = client.write_all(message);
        client
    };
    let pid = daemon.0.id();
    // The daemon checks the catalog every 3 seconds. A full table must not empty its worker list.
    let answers = || {
        let status = status(&p)?;
        assert_eq!(status["pid"], pid);
        assert_eq!(status["workers"][0]["name"], "w1");
        Some(())
    };
    // These clients send nothing. Each one holds a descriptor until the daemon closes it.
    let mut silent = std::collections::VecDeque::new();
    let end = Instant::now() + Duration::from_secs(4);
    while Instant::now() < end {
        silent.extend((0..50).map(|_| connect(b"")));
        silent.drain(..silent.len().saturating_sub(150));
        let ended = daemon.0.try_wait().unwrap();
        assert!(ended.is_none(), "{}", fs::read_to_string(&log).unwrap());
        thread::sleep(Duration::from_millis(200));
    }
    let text = fs::read_to_string(&log).unwrap();
    assert_eq!(text.matches("cannot accept a client").count(), 1, "{text}");
    drop(silent);
    eventually(answers);
    // Subscribers leave descriptors to short requests, even when they stay for hours.
    let subscribers: Vec<_> = (0..100)
        .map(|_| connect(b"{\"op\":\"subscribe\"}\n"))
        .collect();
    eventually(answers);
    let mut ready = [0; 5];
    (&subscribers[0]).read_exact(&mut ready).unwrap();
    drop(subscribers);
    // A full table does not delay the end.
    let _silent: Vec<_> = (0..100).map(|_| connect(b"")).collect();
    assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGTERM) }, 0);
    let status = eventually(|| daemon.0.try_wait().unwrap());
    assert!(status.success(), "{status}");
    assert!(!socket.exists());
}
