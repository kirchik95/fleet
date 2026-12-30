//! A worker that the daemon could not reach. The SSH double counts every connection.
use super::*;

/// `off/HOST` breaks the connections of one worker. The file names the way.
const BROKEN: &str = r#"#!/bin/sh
dir=$(dirname "$0")
case " $* " in *' w2 '*) host=w2;; *) host=w1;; esac
case "$*" in
  *' stream 1') kind=stream; echo $$ > "$dir/$host.pid";;
  *KILLED=pid*) kind=stop;;
  *) kind=direct;;
esac
echo "$kind $host" >> "$dir/calls"
case "$(cat "$dir/off/$host" 2>/dev/null)" in
  timeout) echo "ssh: connect to host $host port 22: Operation timed out" >&2; exit 255;;
  stream) [ $kind != stream ] || { echo "ssh: connect to host $host port 22: Operation timed out" >&2; exit 255; };;
  login) echo "$host: Permission denied (publickey)." >&2; exit 255;;
  greeting) [ $kind = direct ] || { echo '{"rpc":1,"stage":1}'; exec sleep 30; };;
  agent) [ $kind = direct ] || { echo 'connect: Connection refused (os error 61)' >&2; exit 1; };;
  silent) while [ -f "$dir/off/$host" ]; do sleep 0.1; done;;
esac
exec "$dir/ssh-real" "$@"
"#;

fn broken_pool() -> Pool {
    let p = Pool::new();
    p.catalog(json!([{"name":"w1","ssh":"w1"},{"name":"w2","ssh":"w2"}]));
    fs::rename(p.root().join("ssh"), p.root().join("ssh-real")).unwrap();
    executable(&p.root().join("ssh"), BROKEN);
    fs::create_dir(p.root().join("off")).unwrap();
    p
}

fn agent(p: &Pool, host: &str) {
    p.ok(&["agent", "install", host, "--binary", AGENT]);
    p.ok(&["agent", "start", host]);
}

fn off(p: &Pool, host: &str, how: &str) {
    let file = p.root().join("new");
    fs::write(&file, how).unwrap();
    fs::rename(file, p.root().join("off").join(host)).unwrap();
}

fn on(p: &Pool, host: &str) {
    fs::remove_file(p.root().join("off").join(host)).unwrap();
}

/// The connections since the last call of this function.
fn calls(p: &Pool) -> Vec<String> {
    let log = p.root().join("calls");
    let text = fs::read_to_string(&log).unwrap_or_default();
    let _ = fs::remove_file(log);
    text.lines().map(str::to_owned).collect()
}

fn count(calls: &[String], call: &str) -> usize {
    calls.iter().filter(|c| *c == call).count()
}

fn feed(p: &Pool, i: usize) -> Value {
    p.ok(&["daemon", "status"])["workers"][i].clone()
}

fn signal(p: &Pool, host: &str, signal: i32) {
    let pid = fs::read_to_string(p.root().join(format!("{host}.pid"))).unwrap();
    let pid = pid.trim().parse::<i32>().unwrap();
    assert!(pid > 1);
    assert_eq!(unsafe { libc::kill(pid, signal) }, 0);
}

#[test]
fn views_use_the_failed_attempt_of_the_daemon_and_launches_do_not() {
    let p = broken_pool();
    agent(&p, "w1");
    off(&p, "w2", "timeout");
    p.ok(&["daemon", "start"]);
    eventually(|| {
        (feed(&p, 0)["connected"] == true && feed(&p, 1)["last_try_ms"].is_u64()).then_some(())
    });
    calls(&p);
    let begun = Instant::now();
    for _ in 0..20 {
        let status = p.ok(&["status"]);
        let (live, dead) = (&status["hosts"][0], &status["hosts"][1]);
        assert_eq!(
            (&live["reachable"], &live["transport"]),
            (&json!(true), &json!("daemon"))
        );
        assert!(live.get("last_try_s").is_none(), "{live}");
        assert_eq!(
            (&dead["reachable"], &dead["transport"]),
            (&json!(false), &json!("daemon"))
        );
        assert!(
            dead["error"]
                .as_str()
                .unwrap()
                .ends_with("Operation timed out"),
            "{dead}"
        );
        assert!(dead["last_try_s"].is_u64(), "{dead}");
        let jobs = p.ok(&["jobs"]);
        assert_eq!(jobs["hosts"][0]["reachable"], true);
        assert_eq!(jobs["hosts"][1]["reachable"], false);
        assert_eq!(jobs["hosts"][1]["error"], dead["error"]);
        assert!(jobs["hosts"][1]["last_try_s"].is_u64(), "{jobs}");
    }
    let seen = calls(&p);
    let limit = begun.elapsed().as_secs() as usize / 2 + 2;
    assert_eq!(
        count(&seen, "direct w1") + count(&seen, "direct w2"),
        0,
        "{seen:?}"
    );
    assert!(count(&seen, "stream w2") <= limit, "{limit} {seen:?}");
    let text = String::from_utf8(p.raw(&["status"], 0).stdout).unwrap();
    assert!(text.contains("Operation timed out (last try "), "{text}");
    let text = String::from_utf8(p.raw(&["jobs"], 0).stderr).unwrap();
    assert!(
        text.contains("w2 did not answer") && text.contains("(last try "),
        "{text}"
    );

    // Everything that decides about a launch still asks the worker itself.
    calls(&p);
    let direct: [(&[&str], i32); 4] = [
        (&["status", "--direct"], 0),
        (&["pick"], 0),
        (
            &["run", "--host", "auto", "--bg", "--no-rex", "--", "true"],
            0,
        ),
        (
            &["run", "--host", "w2", "--bg", "--no-rex", "--", "true"],
            1,
        ),
    ];
    for (args, code) in direct {
        p.get(args, code);
        assert!(count(&calls(&p), "direct w2") > 0, "{args:?}");
    }

    // SSH works again, but the first snapshot is late. The next view asks the worker directly.
    off(&p, "w2", "greeting");
    let row = eventually(|| {
        let row = p.ok(&["status"])["hosts"][1].clone();
        (row["reachable"] == true).then_some(row)
    });
    assert_eq!(row["transport"], "ssh");
}

#[test]
fn only_a_failed_connection_counts_as_unreachable() {
    // The daemon may run without the SSH agent of the user, and an agent can report a refused
    // connection to its own socket.
    let p = broken_pool();
    agent(&p, "w1");
    for (how, reachable) in [("login", false), ("agent", true)] {
        off(&p, "w2", how);
        p.ok(&["daemon", "start"]);
        eventually(|| {
            let ready = feed(&p, 0)["connected"] == true && feed(&p, 1)["retries"] != 0;
            ready.then_some(())
        });
        assert!(feed(&p, 1).get("last_try_ms").is_none());
        calls(&p);
        let row = &p.ok(&["status"])["hosts"][1];
        assert_eq!(
            (&row["reachable"], &row["transport"]),
            (&json!(reachable), &json!("ssh"))
        );
        // Such a worker keeps its pause. Requests must not repeat a hopeless attempt.
        for _ in 0..10 {
            p.ok(&["status"]);
        }
        let seen = calls(&p);
        assert_eq!(count(&seen, "direct w2"), 11, "{seen:?}");
        assert!(count(&seen, "stream w2") <= 3, "{seen:?}");
        p.ok(&["daemon", "stop"]);
    }

    // Without one working connection the fault can be on this computer.
    off(&p, "w1", "timeout");
    off(&p, "w2", "timeout");
    p.ok(&["daemon", "start"]);
    eventually(|| (feed(&p, 0)["retries"] != 0 && feed(&p, 1)["retries"] != 0).then_some(()));
    calls(&p);
    let rows = p.ok(&["status"]);
    assert_eq!(rows["hosts"][0]["transport"], "ssh");
    let seen = calls(&p);
    assert_eq!(
        (count(&seen, "direct w1"), count(&seen, "direct w2")),
        (1, 1)
    );
}

#[test]
fn a_request_and_a_returning_neighbor_shorten_the_pause() {
    let p = broken_pool();
    agent(&p, "w1");
    agent(&p, "w2");
    p.ok(&["daemon", "start"]);
    let online = |i: usize| (feed(&p, i)["connected"] == true).then_some(());
    eventually(|| online(0).and(online(1)));
    for host in ["w1", "w2"] {
        off(&p, host, "timeout");
        signal(&p, host, libc::SIGKILL);
    }
    // The loss and attempts after 1, 2 and 4 s. The next one is due 8 s later.
    let paused = |i: usize| (feed(&p, i)["retries"].as_u64() >= Some(4)).then_some(());
    eventually(|| paused(0).and(paused(1)));
    on(&p, "w1");
    on(&p, "w2");
    let begun = Instant::now();
    // Nobody asks for the second worker.
    p.ok(&["status", "w1"]);
    eventually(|| online(0).and(online(1)));
    assert!(
        begun.elapsed() < Duration::from_secs(6),
        "{:?}",
        begun.elapsed()
    );
}

#[test]
fn a_silent_worker_is_unreachable_until_its_stream_continues() {
    let p = broken_pool();
    agent(&p, "w1");
    agent(&p, "w2");
    p.ok(&["run", "--host", "w2", "--bg", "--no-rex", "--", "sleep 60"]);
    p.ok(&["daemon", "start"]);
    eventually(|| {
        let row = p.ok(&["status"])["hosts"][1].clone();
        (row["transport"] == "daemon" && row["jobs"][0].is_object()).then_some(())
    });
    off(&p, "w2", "silent");
    signal(&p, "w2", libc::SIGSTOP);
    // A reading with a job expires after 7 s. The check then waits as long as a direct probe.
    thread::sleep(Duration::from_secs(8));
    let failed = eventually(|| {
        let feed = feed(&p, 1);
        feed["last_try_ms"].is_u64().then_some(feed)
    });
    assert_eq!(failed["error"], "no answer within 9 s");
    calls(&p);
    let begun = Instant::now();
    let row = &p.ok(&["status"])["hosts"][1];
    assert_eq!(row["error"], failed["error"]);
    assert!(begun.elapsed() < Duration::from_secs(3));
    assert_eq!(count(&calls(&p), "direct w2"), 0);
    on(&p, "w2");
    signal(&p, "w2", libc::SIGCONT);
    eventually(|| (p.ok(&["status"])["hosts"][1]["reachable"] == true).then_some(()));
}

#[test]
fn a_search_by_id_returns_the_job_without_the_silent_workers() {
    let p = broken_pool();
    agent(&p, "w1");
    let id = p.launch("true");
    p.ok(&["wait", "w1", &id, "--timeout", "10"]);
    // Without the record of the launch only a search can find the worker.
    fs::remove_dir_all(p.root().join("state")).unwrap();
    off(&p, "w2", "silent");
    let begun = Instant::now();
    p.raw(&["logs", &id], 0);
    assert!(
        begun.elapsed() < Duration::from_secs(4),
        "{:?}",
        begun.elapsed()
    );

    // An unreachable worker is no proof that the job does not exist.
    off(&p, "w2", "timeout");
    p.ok(&["daemon", "start"]);
    eventually(|| {
        (feed(&p, 0)["connected"] == true && feed(&p, 1)["last_try_ms"].is_u64()).then_some(())
    });
    p.ok(&["status"]);
    calls(&p);
    let absent = p.get(
        &["wait", "20990101-000000-gone-00000000", "--timeout", "2"],
        1,
    );
    let error = absent["error"].as_str().unwrap();
    assert!(
        error.contains("No answer from w2,") && !error.contains("any host"),
        "{error}"
    );
    assert_eq!(count(&calls(&p), "direct w1"), 0);

    // Two copies of one worker still need a host in the command.
    on(&p, "w2");
    eventually(|| (p.ok(&["status"])["hosts"][1]["reachable"] == true).then_some(()));
    let logs = p.root().join("workers/w2/.local/state/fleet/logs");
    fs::create_dir_all(&logs).unwrap();
    fs::write(logs.join(format!("{id}.log")), "").unwrap();
    let error = p.get(&["wait", &id, "--timeout", "2"], 1)["error"].to_string();
    assert!(error.contains("Multiple workers know this ID"), "{error}");
}

/// Stops the job at the end of a test, also after a failed assertion.
struct Running<'a>(&'a Pool, &'a str, String);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        let Self(p, host, id) = self;
        let mut stop = p.cmd(CLI);
        stop.env("FLEET_SSH", p.root().join("ssh-real"));
        let _ = stop.args(["kill", host, id]).output();
    }
}

fn record(p: &Pool, host: &str, dir: &str, id: &str, data: Value) -> PathBuf {
    let dir = p
        .root()
        .join("workers")
        .join(host)
        .join(".local/state/fleet")
        .join(dir);
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join(format!("{id}.json"));
    fs::write(&file, format!("{data}\n")).unwrap();
    file
}

#[test]
fn a_stop_without_a_host_needs_an_answer_from_every_worker() {
    let p = broken_pool();
    agent(&p, "w1");
    let job = Running(&p, "w1", p.launch("sleep 60"));
    let id = &job.2;
    p.started(id);
    fs::remove_dir_all(p.root().join("state")).unwrap();
    let copy = record(&p, "w2", "jobs", id, json!({"id":id,"pid":1}));

    // The second worker answers only after the first one, and more than half a second later.
    off(&p, "w2", "silent");
    calls(&p);
    let mut stop = p.cmd(CLI);
    let stop = stop.args(["--json", "kill", id]);
    let stop = stop.stdout(Stdio::piped()).stderr(Stdio::piped());
    let stop = stop.spawn().unwrap();
    let log = p.root().join("calls");
    let seen = |call: &str| fs::read_to_string(&log).is_ok_and(|s| s.contains(call));
    eventually(|| (seen("direct w1") && seen("direct w2")).then_some(()));
    thread::sleep(Duration::from_millis(600));
    let early = seen("stop");
    on(&p, "w2");
    let output = stop.wait_with_output().unwrap();
    let error = String::from_utf8(output.stdout).unwrap();
    assert!(!early && !seen("stop"), "{error}");
    assert_eq!(output.status.code(), Some(1), "{error}");
    assert!(error.contains("Multiple workers know this ID"), "{error}");

    // The daemon could not reach this worker a moment ago, but a new connection works.
    off(&p, "w2", "stream");
    p.ok(&["daemon", "start"]);
    eventually(|| {
        (feed(&p, 0)["connected"] == true && feed(&p, 1)["last_try_ms"].is_u64()).then_some(())
    });
    p.ok(&["status"]);
    calls(&p);
    let error = p.get(&["kill", id], 1)["error"].to_string();
    assert!(error.contains("Multiple workers know this ID"), "{error}");
    assert!(!seen("stop"));

    // Nobody knows what a silent worker has.
    off(&p, "w2", "timeout");
    let error = p.get(&["kill", id], 1)["error"].to_string();
    assert!(!seen("stop"), "{error}");
    for part in [
        "is on w1",
        "No answer from w2",
        "Nothing was stopped",
        &format!("fleet kill w1 {id}"),
    ] {
        assert!(error.contains(part), "{part}: {error}");
    }

    off(&p, "w2", "stream");
    fs::remove_file(copy).unwrap();
    assert_eq!(p.ok(&["kill", id])["host"], "w1");
    assert!(seen("stop w1") && !seen("stop w2"));
}

#[test]
fn only_a_finished_record_ends_a_search_before_the_last_answer() {
    let p = broken_pool();
    agent(&p, "w1");
    off(&p, "w2", "stream");
    p.ok(&["daemon", "start"]);
    eventually(|| {
        (feed(&p, 0)["connected"] == true && feed(&p, 1)["last_try_ms"].is_u64()).then_some(())
    });
    let result = |id: &str, code: u8| {
        json!({"id":id,"exit_code":code,"started_at":1,"finished_at":2,"duration_s":1,
            "artifacts":[]})
    };
    let search = |id: &str| {
        // The view starts a new attempt, so the last failure is recent.
        p.ok(&["status"]);
        let output = p.cmd(CLI).args(["--json", "wait", id]).output().unwrap();
        let data: Value = serde_json::from_slice(&output.stdout).unwrap();
        let text = data["error"].as_str().or(data["host"].as_str()).unwrap();
        (output.status.code().unwrap(), text.to_owned())
    };

    // Only the worker that has just come back knows this job.
    let back = "20990101-000000-back-00000001";
    record(&p, "w2", "results", back, result(back, 3));

    // Somebody copied the worker during the job. The copy has only a dead process.
    let copy = "20990101-000000-copy-00000002";
    let mut child = Command::new("true").spawn().unwrap();
    child.wait().unwrap();
    let running = json!({"id":copy,"pid":child.id()});
    record(&p, "w1", "jobs", copy, running);
    record(&p, "w2", "results", copy, result(copy, 0));

    // A stop on the copy writes a record of its own.
    let stopped = "20990101-000000-stop-00000003";
    record(&p, "w1", "results", stopped, result(stopped, 137));
    record(&p, "w2", "results", stopped, result(stopped, 0));

    let twice = "Multiple workers know this ID. Specify a host.";
    assert_eq!(
        [search(back), search(copy), search(stopped)],
        [(3, "w2".into()), (1, twice.into()), (1, twice.into())]
    );

    let done = "20990101-000000-done-00000004";
    record(&p, "w1", "results", done, result(done, 4));
    calls(&p);
    assert_eq!(search(done), (4, "w1".into()));
    assert_eq!(count(&calls(&p), "direct w2"), 0);
}
