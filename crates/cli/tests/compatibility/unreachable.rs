//! A worker that the daemon could not reach. The SSH double counts every connection.
use super::*;

/// `off/HOST` breaks the connections of one worker. The file names the way.
const BROKEN: &str = r#"#!/bin/sh
dir=$(dirname "$0")
host=w1
for worker in "$dir"/workers/*; do
  case " $* " in *" ${worker##*/} "*) host=${worker##*/};; esac
done
case "$*" in
  *' stream 1') kind=stream; echo $$ > "$dir/$host.pid";;
  *" -- $host true") kind=check;;
  *KILLED=pid*) kind=stop;;
  *) kind=direct;;
esac
echo "$kind $host" >> "$dir/calls"
lost() { echo "ssh: connect to host $host port 22: Operation timed out" >&2; exit 255; }
hold() { while [ ! -f "$dir/release" ]; do sleep 0.1; done; }
how=$(cat "$dir/off/$host" 2>/dev/null)
case "$how $kind" in
  timeout\ *|'stream stream'|'late stream'|'marked stream') lost;;
  'late direct'|'slow direct') sleep 1;;
  # The connection works, but the answer about an ID needs a second.
  'slow stream')
    export HOME="$dir/workers/$host" FLEET_READ_RPC=1
    "$HOME/.local/share/fleet/agent/fleet-agent" stream 1 | while IFS= read -r line; do
      case "$line" in *'"found":'*) sleep 1;; esac
      printf '%s\n' "$line"
    done
    exit;;
  'marked direct') "$dir/ssh-real" "$@"; code=$?; touch "$dir/confirmed"; exit $code;;
  # The record of w1 comes after w2 has confirmed the ID, or after 1.5 s. The one of w2 never comes.
  'record stream')
    export HOME="$dir/workers/$host" FLEET_READ_RPC=1
    while IFS= read -r line; do
      case "$host $line" in
        'w2 '*manifest*) continue;;
        *manifest*) for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15; do
          [ -f "$dir/confirmed" ] || sleep 0.1
        done;;
      esac
      printf '%s\n' "$line"
    done | "$HOME/.local/share/fleet/agent/fleet-agent" stream 1 | while IFS= read -r line; do
      printf '%s\n' "$line"
      case "$host $line" in 'w2 '*'"found":true'*) touch "$dir/confirmed";; esac
    done
    exit;;
  'opening stream')
    export HOME="$dir/workers/$host" FLEET_READ_RPC=1
    "$HOME/.local/share/fleet/agent/fleet-agent" stream 1 | {
      IFS= read -r line; printf '%s\n' "$line"
      while [ -f "$dir/pause" ]; do sleep 0.1; done
      exec cat
    }
    exit;;
  login\ *) echo "$host: Permission denied (publickey)." >&2; exit 255;;
  'greeting stream') echo '{"rpc":1,"stage":1}'; exec sleep 30;;
  'agent stream'|'held stream') echo 'connect: Connection refused (os error 61)' >&2; exit 1;;
  'held check') hold; lost;;
  'mute stream') while [ -f "$dir/off/$host" ]; do sleep 0.1; done; echo '{"rpc":1,"stage":1}'; exec sleep 30;;
  'mute check') hold; exit 0;;
  'plain stream')
    export HOME="$dir/workers/$host"
    "$HOME/.local/share/fleet/agent/fleet-agent" stream 1 | while IFS= read -r line; do
      while [ -f "$dir/pause" ]; do sleep 0.1; done
      printf '%s\n' "$line"
    done
    exit;;
  'plain check') lost;;
  'chatty stream')
    [ ! -f /dev/fd/2 ] || touch "$dir/on-disk"
    head -c 1000000 /dev/zero >&2
    ( while kill -0 $$ 2>/dev/null; do
        head -c 100000 /dev/zero >&2 || exit
        echo >> "$dir/noise"; sleep 0.1
      done ) &;;
  silent\ *) while [ -f "$dir/off/$host" ]; do sleep 0.1; done;;
esac
exec "$dir/ssh-real" "$@"
"#;

pub(super) fn broken_pool() -> Pool {
    let p = Pool::new();
    p.catalog(json!([{"name":"w1","ssh":"w1"},{"name":"w2","ssh":"w2"}]));
    fs::rename(p.root().join("ssh"), p.root().join("ssh-real")).unwrap();
    executable(&p.root().join("ssh"), BROKEN);
    fs::create_dir(p.root().join("off")).unwrap();
    p
}

pub(super) fn agent(p: &Pool, host: &str) {
    p.ok(&["agent", "install", host, "--binary", AGENT]);
    p.ok(&["agent", "start", host]);
}

pub(super) fn off(p: &Pool, host: &str, how: &str) {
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

pub(super) fn feed(p: &Pool, i: usize) -> Value {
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
    marked(&p);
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
    for i in [0, 1] {
        assert!(feed(&p, i).get("last_try_ms").is_none());
    }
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
    let _job = running(&p, "w2");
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
    // Without the daemon nobody has called the second worker unreachable. It gets the full 6 s.
    let begun = Instant::now();
    p.raw(&["logs", &id], 0);
    let took = begun.elapsed();
    assert!(took > Duration::from_secs(5), "{took:?}");

    // An unreachable worker is no proof that the job does not exist.
    off(&p, "w2", "timeout");
    marked(&p);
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
    // Nobody has the job, so the failure of a moment ago is not enough. One new attempt is.
    let seen = calls(&p);
    assert_eq!(
        (count(&seen, "direct w1"), count(&seen, "direct w2")),
        (0, 1)
    );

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

fn running<'a>(p: &'a Pool, host: &'a str) -> Running<'a> {
    let job = p.ok(&["run", "--host", host, "--bg", "--no-rex", "--", "sleep 60"]);
    Running(p, host, job["job_id"].as_str().unwrap().into())
}

/// What the app hears.
struct Events(std::process::Child, std::sync::mpsc::Receiver<Value>);

impl Events {
    fn new(p: &Pool) -> Self {
        let mut command = p.cmd(CLI);
        command.args(["daemon", "events", "--json"]);
        let mut child = command.stdout(Stdio::piped()).spawn().unwrap();
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || {
            for line in lines.map_while(Result::ok) {
                let _ = tx.send(serde_json::from_str(&line).unwrap());
            }
        });
        let events = Self(child, rx);
        events.wait("ready", Value::Null);
        events
    }

    /// Returns the events before the expected one.
    fn wait(&self, kind: &str, host: impl Into<Value>) -> Vec<String> {
        let event = json!({"kind":kind,"host":host.into()});
        let deadline = Instant::now() + Duration::from_secs(14);
        let mut others = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.1.recv_timeout(left) {
                Ok(next) if next == event => return others,
                Ok(next) => others.push(next.to_string()),
                Err(_) => panic!("No {event}, only {others:?}"),
            }
        }
    }
}

impl Drop for Events {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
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
    let job = running(&p, "w1");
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
    marked(&p);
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

const TWICE: &str = "Multiple workers know this ID. Specify a host.";

fn result(id: &str, code: u8) -> Value {
    json!({"id":id,"exit_code":code,"started_at":1,"finished_at":2,"duration_s":1,"artifacts":[]})
}

/// Starts the daemon with one worker online and the other one marked as unreachable.
fn marked(p: &Pool) {
    p.ok(&["daemon", "start"]);
    eventually(|| {
        (feed(p, 0)["connected"] == true && feed(p, 1)["last_try_ms"].is_u64()).then_some(())
    });
}

#[test]
fn only_a_finished_record_ends_a_search_before_the_last_answer() {
    let p = broken_pool();
    agent(&p, "w1");
    let search = |id: &str| {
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

    // A stop belongs to one copy only. Its record comes from `fleet kill` or from the runner.
    let killed = "20990101-000000-kill-00000003";
    record(&p, "w1", "results", killed, result(killed, 137));
    record(&p, "w2", "results", killed, result(killed, 0));
    let stopped = "20990101-000000-stop-00000004";
    let mut own = result(stopped, 143);
    own["stopped"] = json!(true);
    record(&p, "w1", "results", stopped, own);
    record(&p, "w2", "results", stopped, result(stopped, 0));

    let finished = [
        ("20990101-000000-done-00000005", 4),
        // Only the runner of the job writes this code without the mark of a stop.
        ("20990101-000000-term-00000006", 143),
    ];
    for (id, code) in finished {
        record(&p, "w1", "results", id, result(id, code));
    }

    for daemon in [true, false] {
        // This worker answers much later than the time for objections.
        off(&p, "w2", "late");
        if daemon {
            marked(&p);
        }
        assert_eq!(
            [search(back), search(copy), search(killed), search(stopped)],
            [
                (3, "w2".into()),
                (1, TWICE.into()),
                (1, TWICE.into()),
                (1, TWICE.into())
            ],
            "{daemon}"
        );
        if !daemon {
            continue;
        }
        off(&p, "w2", "silent");
        for (id, code) in finished {
            calls(&p);
            let begun = Instant::now();
            assert_eq!(search(id), (code.into(), "w1".into()));
            assert!(begun.elapsed() < Duration::from_secs(4));
            assert_eq!(count(&calls(&p), "direct w2"), 1);
        }
        p.ok(&["daemon", "stop"]);
    }
}

#[test]
fn two_confirmed_matches_need_a_host_before_their_records_arrive() {
    let p = broken_pool();
    let id = "20990101-000000-twin-00000001";
    for (host, code) in [("w1", 0), ("w2", 23)] {
        agent(&p, host);
        off(&p, host, "record");
        record(&p, host, "results", id, result(id, code));
    }
    p.ok(&["daemon", "start"]);
    eventually(|| (feed(&p, 0)["rpc"] == true && feed(&p, 1)["rpc"] == true).then_some(()));
    for command in ["wait", "logs", "pull"] {
        let _ = fs::remove_file(p.root().join("confirmed"));
        calls(&p);
        assert_eq!(p.get(&[command, id], 1)["error"], TWICE, "{command}");
        assert_eq!(calls(&p), [""; 0], "{command}");
    }
}

#[test]
fn a_finished_record_waits_for_a_slow_worker_without_a_mark() {
    let id = "20990101-000000-slow-00000001";
    for (daemon, second_agent) in [(true, true), (true, false), (false, false)] {
        let case = format!("daemon: {daemon}, agent on w2: {second_agent}");
        let p = broken_pool();
        // The mark of a third worker must not shorten the wait for the second one.
        let marked = daemon && !second_agent;
        if marked {
            fs::create_dir_all(p.root().join("workers/w3")).unwrap();
            p.catalog(["w1", "w2", "w3"].map(|h| json!({"name":h,"ssh":h})).into());
            off(&p, "w3", "timeout");
        }
        agent(&p, "w1");
        if second_agent {
            agent(&p, "w2");
        }
        for (host, code) in [("w1", 0), ("w2", 23)] {
            record(&p, host, "results", id, result(id, code));
        }
        off(&p, "w2", "slow");
        if daemon {
            p.ok(&["daemon", "start"]);
            eventually(|| {
                let w2 = feed(&p, 1);
                let tried = w2["rpc"] == second_agent && (second_agent || w2["retries"] != 0);
                let tried = tried && (!marked || feed(&p, 2)["last_try_ms"].is_u64());
                (feed(&p, 0)["rpc"] == true && tried).then_some(())
            });
            assert!(feed(&p, 1).get("last_try_ms").is_none(), "{case}");
        }
        for command in ["wait", "logs", "pull"] {
            let output = p.cmd(CLI).args(["--json", command, id]).output().unwrap();
            let text = String::from_utf8_lossy(&output.stdout);
            assert_eq!(output.status.code(), Some(1), "{case}, {command}: {text}");
            assert!(text.contains(TWICE), "{case}, {command}: {text}");
        }
        assert!(!p.root().join("fleet-out").exists(), "{case}");
    }
}

#[test]
fn a_worker_marked_as_unreachable_can_object_to_a_finished_record() {
    let p = broken_pool();
    agent(&p, "w1");
    off(&p, "w1", "record");
    off(&p, "w2", "marked");
    let id = "20990101-000000-twin-00000001";
    for (host, code) in [("w1", 0), ("w2", 23)] {
        record(&p, host, "results", id, result(id, code));
    }
    marked(&p);
    assert_eq!(p.get(&["wait", id], 1)["error"], TWICE);
}

#[test]
fn the_app_hears_that_a_worker_without_an_agent_is_back() {
    let p = broken_pool();
    agent(&p, "w1");
    off(&p, "w2", "timeout");
    marked(&p);
    assert_eq!(p.ok(&["status"])["hosts"][1]["transport"], "daemon");
    let events = Events::new(&p);
    on(&p, "w2");
    p.ok(&["status"]);
    events.wait("reachable", "w2");
    let row = &p.ok(&["status"])["hosts"][1];
    assert_eq!(
        (&row["reachable"], &row["transport"]),
        (&json!(true), &json!("ssh"))
    );
}

#[test]
fn the_app_hears_that_a_worker_is_back_before_its_first_snapshot() {
    let p = broken_pool();
    agent(&p, "w1");
    agent(&p, "w2");
    off(&p, "w2", "timeout");
    marked(&p);
    let events = Events::new(&p);
    let pause = p.root().join("pause");
    fs::write(&pause, "").unwrap();
    off(&p, "w2", "opening");
    calls(&p);
    p.ok(&["status"]);
    events.wait("reachable", "w2");
    // Without a snapshot this check follows after 10 s.
    assert_eq!(count(&calls(&p), "check w2"), 0);
    assert_eq!(p.ok(&["status"])["hosts"][1]["reachable"], true);
    fs::remove_file(pause).unwrap();
    let others = events.wait("connected", "w2");
    assert!(
        !others.iter().any(|e| e.contains("reachable")),
        "{others:?}"
    );
}

#[test]
fn the_app_hears_that_a_silent_stream_continues() {
    let p = broken_pool();
    agent(&p, "w1");
    agent(&p, "w2");
    off(&p, "w2", "plain");
    let _job = running(&p, "w2");
    p.ok(&["daemon", "start"]);
    eventually(|| {
        let row = p.ok(&["status"])["hosts"][1].clone();
        (row["transport"] == "daemon" && row["jobs"][0].is_object()).then_some(())
    });
    let events = Events::new(&p);
    let pause = p.root().join("pause");
    fs::write(&pause, "").unwrap();
    eventually(|| feed(&p, 1)["last_try_ms"].is_u64().then_some(()));
    fs::remove_file(pause).unwrap();
    // The app has a pause for this worker, and it ignores plain readings.
    events.wait("reachable", "w2");
    assert_eq!(feed(&p, 1)["retries"], 0);
}

#[test]
fn a_late_check_does_not_replace_a_newer_answer() {
    let p = broken_pool();
    agent(&p, "w1");
    agent(&p, "w2");
    let _job = running(&p, "w2");
    p.ok(&["daemon", "start"]);
    eventually(|| {
        let row = p.ok(&["status"])["hosts"][1].clone();
        (row["transport"] == "daemon" && row["jobs"][0].is_object()).then_some(())
    });
    calls(&p);
    off(&p, "w2", "held");
    signal(&p, "w2", libc::SIGSTOP);
    let log = p.root().join("calls");
    eventually(|| {
        let seen = fs::read_to_string(&log).is_ok_and(|s| s.contains("check w2"));
        seen.then_some(())
    });
    // The next attempts reach the worker, but its agent refuses them.
    signal(&p, "w2", libc::SIGKILL);
    eventually(|| (feed(&p, 1)["retries"].as_u64() >= Some(2)).then_some(()));
    fs::write(p.root().join("release"), "").unwrap();
    for _ in 0..10 {
        let feed = feed(&p, 1);
        assert!(feed.get("last_try_ms").is_none(), "{feed}");
        thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn checks_of_many_silent_workers_share_a_limit() {
    const ALL: usize = 12;
    const AT_ONCE: usize = 8;
    let p = broken_pool();
    let hosts: Vec<_> = (1..=ALL).map(|i| format!("w{i}")).collect();
    for host in &hosts {
        fs::create_dir_all(p.root().join("workers").join(host)).unwrap();
        off(&p, host, "mute");
    }
    p.catalog(hosts.iter().map(|h| json!({"name":h,"ssh":h})).collect());
    p.ok(&["daemon", "start"]);
    let log = p.root().join("calls");
    let checked = || {
        let text = fs::read_to_string(&log).unwrap_or_default();
        let hosts = text.lines().filter_map(|l| l.strip_prefix("check "));
        hosts.map(str::to_owned).collect::<Vec<_>>()
    };
    // The first snapshot can take 10 s.
    thread::sleep(Duration::from_secs(8));
    eventually(|| (checked().len() >= AT_ONCE).then_some(()));
    thread::sleep(Duration::from_secs(1));
    let begun = checked();
    assert_eq!(begun.len(), AT_ONCE, "{begun:?}");

    // The others speak while they wait for their turn. Then nobody has to ask them.
    let late = hosts.iter().filter(|h| !begun.contains(h));
    late.for_each(|h| on(&p, h));
    eventually(|| {
        let status = p.ok(&["daemon", "status"]);
        let heard = |w: &Value| w["rx_bytes"].as_u64() > Some(0);
        let heard = status["workers"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|w| heard(w));
        (heard.count() == ALL - AT_ONCE).then_some(())
    });
    fs::write(p.root().join("release"), "").unwrap();
    thread::sleep(Duration::from_secs(1));
    assert_eq!(checked(), begun);
}

#[test]
fn a_talkative_ssh_program_neither_blocks_nor_fills_the_disk() {
    let p = broken_pool();
    agent(&p, "w1");
    off(&p, "w1", "chatty");
    p.ok(&["daemon", "start"]);
    p.online();
    let noise = || fs::read(p.root().join("noise")).map_or(0, |b| b.len());
    let before = noise();
    // One round is more than a pipe holds.
    eventually(|| (noise() >= before + 5).then_some(()));
    assert_eq!(feed(&p, 0)["connected"], true);
    assert!(!p.root().join("on-disk").exists());
}
