//! Automatic selection ends before a silent worker answers only if the catalog rules it out.
use super::*;
use std::process::Child;

/// The SSH double with extra steps before it starts a remote command.
/// `$top` is the directory of the test and `$root` the home of the worker.
fn double(p: &Pool, steps: &str) {
    let steps = format!("top=\"$FLEET_FAKE_ROOT/..\"\n{steps}\nexport HOME=");
    let ssh = include_str!("../fixtures/ssh.sh").replace("export HOME=", &steps);
    executable(&p.root().join("ssh"), &ssh);
}

fn text(p: &Pool, args: &[&str]) -> String {
    String::from_utf8(p.raw(args, 0).stdout).unwrap()
}

const DRY_RUN: [&str; 6] = ["run", "--host", "auto", "--dry-run", "--", "true"];

/// Neither a full worker in the daemon's last frame nor a missing frame is a reason to stop.
#[test]
fn a_late_direct_answer_wins_whatever_the_daemon_knows() {
    let p = Pool::new();
    p.catalog(json!([
        {"name":"w1","ssh":"w1","min_free_disk_gb":0.001,"overflow_priority":10_000},
        {"name":"w2","ssh":"w2","max_jobs":1,"min_free_disk_gb":0.001}
    ]));
    // A direct probe of w2 comes late and finds a free worker. The agent still sees the job.
    double(
        &p,
        r#"case "$host $*" in
  "w2 "*===META===*) sleep 1; root="$top/free"; mkdir -p "$root" ;;
esac"#,
    );
    let connected = |wanted: [bool; 2]| {
        eventually(|| {
            let hosts = p.ok(&["status"])["hosts"].take();
            let found = [0, 1].map(|i| hosts[i]["transport"] == "daemon");
            (found == wanted).then_some(hosts)
        })
    };
    let choose = |knows: &str| {
        for args in [&["pick"][..], &DRY_RUN] {
            let out = text(&p, args);
            assert!(out.contains("w2"), "The daemon {knows}: {out}");
        }
    };
    p.ok(&["agent", "install", "w1", "--binary", AGENT]);
    p.ok(&["agent", "start", "w1"]);
    p.ok(&["daemon", "start"]);
    connected([true, false]);
    choose("has no reading of w2");

    p.ok(&["daemon", "stop"]);
    p.ok(&["agent", "install", "w2", "--binary", AGENT]);
    p.ok(&["agent", "start", "w2"]);
    let job = p.ok(&["run", "--host", "w2", "--bg", "--no-rex", "--", "sleep 60"]);
    p.ok(&["daemon", "start"]);
    let hosts = connected([true, true]);
    assert_eq!(hosts[1]["jobs"].as_array().unwrap().len(), 1, "{hosts}");
    choose("still sees the ended job of w2");
    p.ok(&["kill", "w2", job["job_id"].as_str().unwrap()]);
}

#[test]
fn a_silent_worker_that_the_catalog_rules_out_does_not_hold_up_the_choice() {
    let p = Pool::new();
    let catalog = |priority: u32| {
        p.catalog(json!([
            {"name":"w1","ssh":"w1","min_free_disk_gb":0.001,"capabilities":["linux","group:a"]},
            {"name":"w2","ssh":"w2","min_free_disk_gb":0.001,"capabilities":["group:b"],
             "overflow_priority":priority}
        ]));
    };
    double(
        &p,
        r#"case "$host $*" in
  "w2 "*===META===*)
    n=0
    while [ ! -e "$top/open" ] && [ $n -lt 60 ]; do sleep 0.1; n=$((n + 1)); done
    touch "$top/answered"
    ;;
esac"#,
    );
    let answered = p.root().join("answered");
    catalog(0);
    let groups = ["--group", "a", "--fallback-group", "b"];
    let launch = [&DRY_RUN[..3], &groups, &DRY_RUN[3..]].concat();
    for args in [
        &["pick", "--need", "linux"][..],
        &[&["pick"], &groups[..]].concat(),
        &launch,
    ] {
        let out = text(&p, args);
        assert!(out.contains("w1") && !answered.exists(), "{args:?}: {out}");
    }
    catalog(10_000);
    let out = text(&p, &["pick"]);
    assert!(out.contains("w1") && !answered.exists(), "{out}");

    // An explanation lists every worker, so it needs every answer.
    fs::write(p.root().join("open"), "").unwrap();
    let plan = p.ok(&launch);
    assert_eq!(plan["host"], "w1");
    let listed = plan["pick_details"]["candidates"].as_array().unwrap();
    assert!(answered.exists() && listed.len() == 2, "{plan}");
}

#[test]
fn a_policy_that_ends_during_the_wait_does_not_rule_a_worker_out() {
    let p = Pool::new();
    double(
        &p,
        r#"case "$host $*" in
  "w2 "*===META===*) while [ "$(date +%s)" -le "$(cat "$top/until")" ]; do sleep 0.1; done ;;
esac"#,
    );
    let until = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs() + 3;
    fs::write(p.root().join("until"), until.to_string()).unwrap();
    p.catalog(json!([
        {"name":"w1","ssh":"w1","min_free_disk_gb":0.001,"capabilities":["group:b"]},
        {"name":"w2","ssh":"w2","min_free_disk_gb":0.001,"capabilities":["group:a"],
         "fleet_policy":{"mode":"drain","until":until}}
    ]));
    let out = text(&p, &["pick", "--group", "a", "--fallback-group", "b"]);
    assert!(out.contains("w2"), "{out}");
}

#[test]
fn only_a_probe_that_can_be_cancelled_gives_up_the_shared_connection() {
    let p = Pool::new();
    double(
        &p,
        r#"case "$*" in *===META===*) echo "$host $options" >> "$top/probes" ;; esac"#,
    );
    let ssh = p.root().join("ssh");
    let script = fs::read_to_string(&ssh).unwrap();
    executable(
        &ssh,
        &script.replacen("while [", "options=\"$*\"\nwhile [", 1),
    );
    let probes = |args: &[&str]| {
        let _ = fs::remove_file(p.root().join("probes"));
        p.raw(args, 0);
        // The options come before the worker name.
        let log = fs::read_to_string(p.root().join("probes")).unwrap();
        let line = |host: &str| {
            let start = format!("{host} -o ");
            let line = log.lines().find(|l| l.starts_with(&start));
            line.unwrap_or_else(|| panic!("{log}"))
                .contains("-o ControlMaster=no ")
        };
        [line("w1"), line("w2")]
    };
    let worker = |name: &str, labels: &[&str]| json!({"name":name,"ssh":name,"min_free_disk_gb":0.001,"capabilities":labels});
    p.catalog(json!([worker("w1", &["linux"]), worker("w2", &[])]));
    assert_eq!(probes(&["pick", "--need", "linux"]), [false, true]);
    // Each of them can win, so nobody ends the probe of the other one.
    assert_eq!(probes(&["pick"]), [false, false]);
    assert_eq!(probes(&DRY_RUN), [false, false]);
    assert_eq!(probes(&["status", "--direct"]), [false, false]);
}

/// A wrapper that starts ssh without `exec` leaves a second process to clean up.
#[test]
fn a_cancelled_probe_leaves_no_process_behind() {
    let p = Pool::new();
    p.catalog(json!([
        {"name":"w1","ssh":"w1","min_free_disk_gb":0.001,"capabilities":["linux"]},
        {"name":"w2","ssh":"w2","min_free_disk_gb":0.001}
    ]));
    let wrapper = p.root().join("wrapper");
    executable(
        &wrapper,
        r#"#!/bin/sh
top="$(dirname "$0")"
case "$*" in
  *" w2 "*)
    sleep 40 &
    echo "$$ $!" > "$top/pids.new"
    mv "$top/pids.new" "$top/pids"
    wait
    ;;
  *)
    # Answer after the other probe has started, and not while `hold` exists.
    while [ -d "$top" ] && { [ ! -e "$top/pids" ] || [ -e "$top/hold" ]; }; do sleep 0.05; done
    "$top/ssh" "$@"
    ;;
esac
"#,
    );
    let (pids, hold) = (p.root().join("pids"), p.root().join("hold"));
    let start = || -> Child {
        let _ = fs::remove_file(&pids);
        p.cmd(CLI)
            .env("FLEET_SSH", &wrapper)
            .args(["pick", "--need", "linux"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let gone = |when: &str| {
        let found = fs::read_to_string(&pids).unwrap();
        let alive = |id: &str| {
            let mut probe = Command::new("kill");
            probe.args(["-0", id]).stderr(Stdio::null());
            probe.status().unwrap().success()
        };
        let end = Instant::now() + Duration::from_secs(10);
        while found.split_whitespace().any(alive) {
            assert!(Instant::now() < end, "{when}: {found} still run");
            thread::sleep(Duration::from_millis(50));
        }
    };
    let out = start().wait_with_output().unwrap();
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("w1"),
        "{out:?}"
    );
    gone("Early end");

    // The probe is not in the process group of the terminal, so Ctrl-C does not reach it.
    for signal in ["INT", "TERM", "HUP", "KILL"] {
        fs::write(&hold, "").unwrap();
        let mut cli = start();
        eventually(|| pids.exists().then_some(()));
        let args = [format!("-{signal}"), cli.id().to_string()];
        assert!(Command::new("kill").args(args).status().unwrap().success());
        assert!(!cli.wait().unwrap().success());
        gone(signal);
        fs::remove_file(&hold).unwrap();
    }
}

/// The caller gets direct readings, also from a monitor that knows a daemon.
#[tokio::test]
async fn a_selection_never_takes_a_reading_from_the_daemon() {
    use fleet_core::monitor::{Monitor, Query, Requirements};
    let p = Pool::new();
    p.ok(&["agent", "install", "w1", "--binary", AGENT]);
    p.ok(&["agent", "start", "w1"]);
    p.ok(&["daemon", "start"]);
    eventually(|| (p.ok(&["status"])["hosts"][0]["transport"] == "daemon").then_some(()));
    let monitor = Monitor::read_only(p.root().join("hosts.json"), p.root().join("ssh"), None)
        .with_daemon(&p.root().join("state"));
    let rows = monitor
        .snapshot_for_pick(Query::default(), None, &Requirements::default(), None)
        .await
        .unwrap();
    assert_eq!(rows[0].host.transport, "ssh");
}
