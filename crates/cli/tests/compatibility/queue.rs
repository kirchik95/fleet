use super::*;
use fleet_core::settings::drafts::QueueDraft;
use std::process::Child;

#[test]
fn pinned_queue_respects_normal_and_strict_limits() {
    let p = pool();
    let run = [
        "run",
        "--host",
        "w1",
        "--queue",
        "--wait-lock",
        "2",
        "--",
        "true",
    ];
    p.ok(&["policy", "w1", "--disk", "1000000", "--limits", "normal"]);
    assert_eq!(p.ok(&run)["host"], "w1");
    p.ok(&["policy", "w1", "--limits", "strict"]);
    let timeout = p.get(&run, 75);
    assert_eq!(timeout["last_refusal"], "w1: policy: disk");
    assert_eq!(timeout["queue_status"], "timeout");
}

#[test]
fn pinned_queue_ignores_auto_selection_hints_from_the_profile() {
    let p = pool();
    fs::write(
        p.root().join(".fleet.json"),
        r#"{"need":["docker"],"min_ram_gb":1000000}"#,
    )
    .unwrap();
    let run = [
        "run",
        "--host",
        "w1",
        "--queue",
        "--wait-lock",
        "3",
        "--",
        "true",
    ];
    assert_eq!(p.ok(&run)["host"], "w1");
    p.get(
        &[
            "run",
            "--host",
            "auto",
            "--queue",
            "--wait-lock",
            "3",
            "--",
            "true",
        ],
        1,
    );
}

#[test]
fn forecast_choice_rechecks_profile_and_limits_before_any_sync_or_submission() {
    let p = pool();
    p.fixed_worker_metrics();
    let help = p.raw(&["run", "--help"], 0);
    assert!(!String::from_utf8_lossy(&help.stdout).contains("forecast-choice"));
    let invalid = p.get(
        &["run", "--host", "auto", "--forecast-choice", "--", "true"],
        2,
    );
    assert!(invalid["error"].as_str().unwrap().contains("--host NAME"));

    // Let the real status probe through and record any other SSH or rsync request.
    let ssh = p.root().join("ssh");
    let probe = fs::read_to_string(&ssh).unwrap().replace(
        "exec /bin/sh -c \"$*\"",
        "touch \"$HOME/unexpected-ssh\"; exit 99",
    );
    executable(&ssh, &probe);
    let rsync = p.root().join("rsync");
    executable(
        &rsync,
        "#!/bin/sh\ntouch \"$HOME/unexpected-sync\"\nexit 99\n",
    );
    let src = p.root().join("src");
    fs::create_dir(&src).unwrap();
    let profile = src.join(".fleet.json");
    let args = [
        "--rsync-bin",
        rsync.to_str().unwrap(),
        "run",
        "--host",
        "w1",
        "--forecast-choice",
        "--sync",
        src.to_str().unwrap(),
    ];
    let command = ["--", "touch submitted"];
    let run = |settings: Value, reason: &str| {
        fs::write(&profile, settings.to_string()).unwrap();
        let reply = p.get(&[&args[..], &command].concat(), 1);
        assert_eq!(reply["stage"], "select", "{reply}");
        assert!(reply["error"].as_str().unwrap().contains(reason), "{reply}");
    };
    run(json!({"need":["docker"]}), "missing docker");
    run(json!({"min_ram_gb":16}), "avail RAM");
    let timeout = p.get(
        &[&args[..], &["--queue", "--wait-lock", "2"], &command].concat(),
        75,
    );
    assert_eq!(timeout["queue_status"], "timeout");
    assert!(
        timeout["last_refusal"]
            .as_str()
            .unwrap()
            .contains("avail RAM")
    );
    p.ok(&["policy", "w1", "--disk", "64", "--limits", "normal"]);
    run(json!({}), "low disk");
    // Busy with no active jobs is still eligible for an ordinary named launch.
    p.catalog(json!([{"name":"w1", "ssh":"w1", "min_free_ram_gb":16}]));
    run(json!({}), "too busy");
    assert!(!p.worker().join("unexpected-ssh").exists());
    assert!(!p.root().join("unexpected-sync").exists());
}

#[test]
fn forecast_choice_rechecks_a_partly_occupied_worker_on_each_queue_turn() {
    let p = Pool::new();
    p.fixed_worker_metrics();
    let hold = p.launch("sleep 40");
    p.started(&hold);
    let run = ["--host", "w1", "--forecast-choice"];
    let refusal = p.get(
        &[&["run"][..], &run, &["--", "touch submitted"]].concat(),
        75,
    );
    assert_eq!(refusal["status"], "busy");
    assert!(!p.worker().join("submitted").exists());
    let waiting = spawn(&p, &run, "touch submitted");
    queued(&p, 1);
    p.ok(&["kill", "w1", &hold]);
    let launched = answer(waiting, 0);
    assert_eq!(launched["host"], "w1");
    p.ok(&["wait", "w1", launched["job_id"].as_str().unwrap()]);
    assert!(p.worker().join("submitted").exists());
}

#[test]
fn forecast_choice_rejects_a_job_starting_after_the_probe() {
    for mode in ["script", "agent"] {
        let p = Pool::new();
        p.catalog(json!([{"name":"w1", "ssh":"w1", "max_jobs":4}]));
        if mode == "agent" {
            p.start();
        }
        p.fixed_worker_metrics();
        let ssh = p.root().join("ssh");
        let race = fs::read_to_string(&ssh).unwrap().replace(
            "exec /bin/sh",
            r#"case "$*" in
    *"stage 1"*) echo agent > "$HOME/transport" ;;
    *"exec sh -s"*) echo script > "$HOME/transport" ;;
    *) exec /bin/sh -c "$*" ;;
esac
jobs="$HOME/.local/state/fleet/jobs"
mkdir -p "$jobs"
date +%s > "$jobs/racing.starting"
date +%s > "$jobs/another.starting"
exec /bin/sh"#,
        );
        executable(&ssh, &race);
        if mode == "agent" {
            p.ok(&["daemon", "start"]);
            p.online();
        }
        let reply = p.get(
            &[
                "run",
                "--host",
                "w1",
                "--forecast-choice",
                "--",
                "touch submitted",
            ],
            75,
        );
        assert_eq!(reply["stage"], "launch");
        assert_eq!(reply["status"], "busy");
        assert_eq!(
            reply["error"],
            "FLEET_BUSY: the recommended worker must have no active or starting jobs (currently 2)"
        );
        assert_eq!(
            fs::read_to_string(p.worker().join("transport"))
                .unwrap()
                .trim(),
            mode
        );
        assert!(!p.worker().join("submitted").exists());
    }
}

fn pool() -> Pool {
    let p = Pool::new();
    p.catalog(json!([
        {"name":"w1", "aliases":["first"], "ssh":"w1", "max_jobs":1, "capabilities":["linux"],
         "min_free_disk_gb":0.001, "min_free_ram_gb":0.001, "busy_cpu_pct":100000.0},
        {"name":"w2", "ssh":"w2", "max_jobs":1, "capabilities":["macos"],
         "min_free_disk_gb":0.001, "min_free_ram_gb":0.001, "busy_cpu_pct":100000.0}
    ]));
    p
}

fn spawn(p: &Pool, options: &[&str], command: &str) -> Child {
    p.cmd(CLI)
        .args(["run", "--queue", "--bg", "--json", "--no-rex"])
        .args(options)
        .args(["--", command])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap()
}

fn answer(mut child: Child, code: i32) -> Value {
    eventually(|| child.try_wait().unwrap());
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn queued(p: &Pool, expected: usize) -> Vec<Value> {
    eventually(|| {
        let list = p.ok(&["queue"]);
        let queue = list["queue"].as_array().unwrap();
        (queue.len() == expected).then(|| queue.clone())
    })
}

#[test]
fn priorities_and_fifo_control_real_starts_without_blocking_a_different_worker() {
    let p = pool();
    let hold = p.launch("sleep 60");
    p.started(&hold);
    let start = |host, label, priority| {
        spawn(
            &p,
            &[
                "--host",
                host,
                "--label",
                label,
                "--priority",
                priority,
                "--wait-lock",
                "30",
            ],
            &format!(r#"echo {label} >> "$HOME/order""#),
        )
    };
    let low = start("first", "last", "low");
    queued(&p, 1);
    let first = start("w1", "a", "high");
    queued(&p, 2);
    let second = start("first", "b", "high");
    let list = queued(&p, 3);
    assert_eq!(
        list.iter()
            .map(|r| r["label"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["a", "b", "last"]
    );
    assert!(list.iter().all(|r| r["status"] == "waiting"));
    assert!(list.iter().all(|r| r["host"] == "w1"));
    // A lower priority automatic selection can use w2, even while w1 has a backlog.
    let other = p.ok(&[
        "run",
        "--queue",
        "--priority",
        "low",
        "--wait-lock",
        "10",
        "--",
        "true",
    ]);
    assert_eq!(other["host"], "w2");
    p.ok(&["kill", "w1", &hold]);
    for child in [first, second, low] {
        let job = answer(child, 0);
        assert_eq!(job["host"], "w1");
        p.ok(&["wait", "w1", job["job_id"].as_str().unwrap()]);
    }
    assert_eq!(
        fs::read_to_string(p.worker().join("order")).unwrap(),
        "a\nb\nlast\n"
    );
    queued(&p, 0);
}

#[test]
fn cancellation_is_catalog_local_and_waiting_tickets_do_not_store_commands() {
    let p = pool();
    let hold = p.launch("sleep 60");
    p.started(&hold);
    let child = spawn(
        &p,
        &["--need", "linux", "--project", "demo"],
        "touch private-command",
    );
    let list = queued(&p, 1);
    let row = &list[0];
    let id = row["id"].as_str().unwrap();
    assert_eq!(row["host"], "auto");
    assert_eq!(row["project"], "demo");
    assert_eq!(row["priority"], "normal");
    assert_eq!(row["timeout_s"], 600);
    assert_eq!(row["label"], "");
    let path = p.root().join("state/queue").join(format!("{id}.json"));
    assert!(!fs::read_to_string(path).unwrap().contains("private"));
    let other = p.root().join("other.json");
    fs::copy(p.root().join("hosts.json"), &other).unwrap();
    let other = other.to_str().unwrap();
    assert_eq!(p.ok(&["--config", other, "queue"])["queue"], json!([]));
    p.get(&["--config", other, "queue", "cancel", id], 1);
    p.get(&["queue", "cancel", "../hosts"], 1);
    let cancel = p.raw(&["queue", "cancel", id, "--json"], 0);
    assert_eq!(
        serde_json::from_slice::<Value>(&cancel.stdout).unwrap(),
        json!({"ok":true,"id":id,"status":"cancelled"})
    );
    let result = answer(child, 130);
    assert_eq!(result["stage"], "queue");
    assert_eq!(result["status"], "cancelled");
    assert_eq!(result["queue_id"], id);
    p.ok(&["kill", "w1", &hold]);
    assert!(!p.worker().join("private-command").exists());
    queued(&p, 0);
}

#[test]
fn expired_and_abandoned_requests_do_not_survive_the_waiting_process() {
    let p = pool();
    let hold = p.launch("sleep 60");
    p.started(&hold);
    let mut child = spawn(&p, &["--host", "w1"], "touch abandoned");
    queued(&p, 1);
    child.kill().unwrap();
    child.wait().unwrap();
    queued(&p, 0);
    let timeout = p.get(
        &[
            "run",
            "--host",
            "w1",
            "--queue",
            "--wait-lock",
            "1",
            "--",
            "touch expired",
        ],
        75,
    );
    assert_eq!(timeout["stage"], "queue");
    assert_eq!(timeout["status"], "busy");
    assert_eq!(timeout["queue_status"], "timeout");
    assert!(timeout["queue_id"].is_string());
    assert!(timeout.get("job_id").is_none());
    p.raw(&["run", "--priority", "high", "--", "true"], 2);
    p.raw(&["run", "--queue", "--join", "--", "true"], 2);
    p.raw(
        &["run", "--queue", "--force", "--host", "w1", "--", "true"],
        2,
    );
    p.raw(&["run", "--queue", "--priority", "urgent", "--", "true"], 2);
    p.get(&["run", "--queue", "--wait-lock", "0", "--", "true"], 1);
    p.ok(&["kill", "w1", &hold]);
    queued(&p, 0);
    assert!(!p.worker().join("abandoned").exists());
    assert!(!p.worker().join("expired").exists());
}

#[test]
fn desktop_launch_syncs_only_after_selection_and_retries_a_confirmed_refusal() {
    let p = pool();
    let hold = p.launch("sleep 60");
    p.started(&hold);
    fs::create_dir(p.root().join("project")).unwrap();
    fs::write(p.root().join("project/input"), "ready").unwrap();
    let ssh = include_str!("../fixtures/ssh.sh").replace(
        "export HOME=",
        r#"case "$*" in
    *"exec sh -s"*)
        if [ ! -f "$root/refused" ]; then
            cat >/dev/null
            touch "$root/refused"
            echo 'slots full' >&2
            exit 75
        fi ;;
esac
export HOME="#,
    );
    executable(&p.root().join("ssh"), &ssh);
    let rsync = p.root().join("rsync");
    executable(
        &rsync,
        r#"#!/bin/sh
[ "$1" != --version ] || exit 0
while [ "$#" -gt 2 ]; do shift; done
echo sync >> "$HOME/syncs"
case "$2" in
    w1:fleet-work/*) cp -R "$1." "$FLEET_FAKE_ROOT/w1/${2#w1:}" ;;
    *) exit 1 ;;
esac
"#,
    );
    let child = p
        .cmd(CLI)
        .env("FLEET_RSYNC", rsync)
        .args([
            "run",
            "--queue",
            "--priority",
            "normal",
            "--host",
            "w1",
            "--fast-single",
            "--sync",
            "project",
            "--bg",
            "--json",
            "--caller",
            "fleet-next",
            "--no-rex",
            "--",
            "test -f input",
        ])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    assert_eq!(queued(&p, 1)[0]["status"], "waiting");
    let syncs = p.root().join("syncs");
    assert!(!syncs.exists());
    p.ok(&["kill", "w1", &hold]);
    let job = answer(child, 0);
    assert_eq!(job["host"], "w1");
    assert_eq!(job["caller"], "fleet-next");
    p.ok(&["wait", "w1", job["job_id"].as_str().unwrap()]);
    assert!(p.worker().join("refused").exists());
    assert_eq!(fs::read_to_string(syncs).unwrap(), "sync\nsync\n");
    queued(&p, 0);
}

#[test]
fn a_submission_cannot_be_cancelled_or_repeated_after_an_uncertain_reply() {
    let p = pool();
    let ssh = include_str!("../fixtures/ssh.sh").replace(
        "export HOME=",
        r#"case "$*" in
    *"exec sh -s"*)
        cat >/dev/null
        echo attempt >> "$root/attempts"
        while [ -d "$root" ] && [ ! -e "$root/go" ]; do sleep 0.05; done
        exit 255 ;;
esac
export HOME="#,
    );
    executable(&p.root().join("ssh"), &ssh);
    let child = spawn(
        &p,
        &["--host", "w1", "--fast-single", "--caller", "fleet-next"],
        "true",
    );
    let attempts = p.worker().join("attempts");
    eventually(|| attempts.is_file().then_some(()));
    let list = queued(&p, 1);
    assert_eq!(list[0]["status"], "submitting");
    let id = list[0]["id"].as_str().unwrap();
    assert_eq!(p.get(&["queue", "cancel", id], 1)["ok"], false);
    fs::write(p.worker().join("go"), "").unwrap();
    let error = answer(child, 1);
    assert_eq!(error["queue_id"], id);
    assert_eq!(error["unconfirmed"], true);
    assert_eq!(error["host"], "w1");
    assert!(error["job_id"].is_string());
    assert_eq!(fs::read_to_string(attempts).unwrap(), "attempt\n");
    queued(&p, 0);
}

#[test]
fn a_large_request_leaves_an_idle_worker_available_for_smaller_jobs() {
    for (first, next) in [("auto", "first"), ("first", "auto")] {
        let p = pool();
        let large = spawn(
            &p,
            &[
                "--host",
                first,
                "--priority",
                "high",
                "--min-ram-gb",
                "1000000",
                "--wait-lock",
                "30",
            ],
            "touch too-large",
        );
        let tickets = queued(&p, 1);
        let small = p.ok(&[
            "run",
            "--host",
            next,
            "--need",
            "linux",
            "--priority",
            "low",
            "--queue",
            "--wait-lock",
            "7",
            "--",
            "true",
        ]);
        assert_eq!(small["host"], "w1");
        p.ok(&["queue", "cancel", tickets[0]["id"].as_str().unwrap()]);
        answer(large, 130);
        assert!(!p.worker().join("too-large").exists());
    }
}

#[test]
fn queue_timeout_reports_the_last_refusal_and_backs_off_remote_probes() {
    let p = pool();
    let output = p.raw(
        &[
            "run",
            "--queue",
            "--wait-lock",
            "2",
            "--min-ram-gb",
            "1000000",
            "--json",
            "--",
            "true",
        ],
        75,
    );
    assert!(output.stderr.is_empty(), "{output:?}");
    let timeout: Value = serde_json::from_slice(&output.stdout).unwrap();
    let cause = timeout["last_refusal"].as_str().unwrap();
    assert!(cause.contains("avail RAM"), "{timeout}");
    assert!(timeout["error"].as_str().unwrap().contains(cause));
    assert_eq!(timeout["queue_status"], "timeout");
    executable(
        &p.root().join("ssh"),
        "#!/bin/sh\necho probe >> \"$FLEET_FAKE_ROOT/probes\"\nexit 255\n",
    );
    let offline = p.raw(
        &[
            "run",
            "--queue",
            "--host",
            "first",
            "--wait-lock",
            "3",
            "--",
            "true",
        ],
        75,
    );
    let stderr = String::from_utf8_lossy(&offline.stderr);
    assert_eq!(stderr.matches("waiting up to").count(), 1, "{stderr}");
    assert!(stderr.contains("w1: offline"), "{stderr}");
    // First probe at 0s, then a 1s delay followed by 2s plus jitter.
    let probes = fs::read_to_string(p.root().join("workers/probes")).unwrap();
    assert!((1..=2).contains(&probes.lines().count()), "{probes}");
}

#[test]
fn a_temporary_catalog_error_keeps_the_ticket_but_never_authorizes_a_launch() {
    let p = pool();
    let path = p.root().join("hosts.json");
    let original = fs::read(&path).unwrap();
    let ssh = include_str!("../fixtures/ssh.sh").replace(
        "export HOME=",
        r#"if [ ! -e "$root/probed" ]; then
            touch "$root/probed"
            exit 255
        fi
        export HOME="#,
    );
    executable(&p.root().join("ssh"), &ssh);
    let mut child = spawn(
        &p,
        &["--need", "linux", "--wait-lock", "20"],
        "touch started",
    );
    let ticket = queued(&p, 1);
    eventually(|| p.worker().join("probed").is_file().then_some(()));
    // Interrupt at least one selection round, then restore the catalog.
    fs::write(&path, "[").unwrap();
    thread::sleep(Duration::from_millis(2200));
    assert!(child.try_wait().unwrap().is_none());
    assert!(!p.worker().join("started").exists());
    assert!(
        p.root()
            .join("state/queue")
            .join(format!("{}.json", ticket[0]["id"].as_str().unwrap()))
            .is_file()
    );
    fs::write(&path, &original).unwrap();
    let job = answer(child, 0);
    p.ok(&["wait", "w1", job["job_id"].as_str().unwrap()]);
    assert!(p.worker().join("started").exists());
    queued(&p, 0);
}

#[test]
fn waiting_for_a_named_resource_keeps_fifo_only_for_conflicting_requests() {
    for (first, next) in [("auto", "first"), ("first", "auto")] {
        let p = pool();
        p.catalog(json!([{
            "name":"w1", "aliases":["first"], "ssh":"w1", "max_jobs":3,
            "min_free_disk_gb":0.001, "min_free_ram_gb":0.001, "busy_cpu_pct":100000.0
        }]));
        let holder = p.ok(&[
            "run", "--host", "w1", "--lock", "db", "--bg", "--no-rex", "--", "sleep 60",
        ]);
        let id = holder["job_id"].as_str().unwrap();
        p.started(id);
        let a = spawn(
            &p,
            &["--host", first, "--lock", "db", "--lock", "cache"],
            r#"echo a >> "$HOME/order""#,
        );
        queued(&p, 1);
        // Only db is held on the worker. The queue must preserve A's place for cache too.
        let mut b = spawn(
            &p,
            &["--host", next, "--lock", "cache"],
            r#"echo b >> "$HOME/order""#,
        );
        queued(&p, 2);
        for extra in [&[][..], &["--lock", "build"]] {
            let mut args = vec!["run", "--queue", "--host", next, "--wait-lock", "7"];
            args.extend_from_slice(extra);
            args.extend(["--", "true"]);
            assert_eq!(p.ok(&args)["host"], "w1");
        }
        assert!(b.try_wait().unwrap().is_none());
        assert!(!p.worker().join("order").exists());

        // A whole-worker reservation still takes precedence over later independent work.
        let exclusive = spawn(&p, &["--host", "w1", "--exclusive"], "true");
        let tickets = queued(&p, 3);
        p.get(
            &[
                "run",
                "--queue",
                "--host",
                next,
                "--wait-lock",
                "1",
                "--",
                "true",
            ],
            75,
        );
        p.ok(&["queue", "cancel", tickets[2]["id"].as_str().unwrap()]);
        answer(exclusive, 130);
        p.ok(&["kill", "w1", id]);
        for child in [a, b] {
            let job = answer(child, 0);
            p.ok(&["wait", "w1", job["job_id"].as_str().unwrap()]);
        }
        assert_eq!(
            fs::read_to_string(p.worker().join("order")).unwrap(),
            "a\nb\n"
        );
        queued(&p, 0);
    }
}

#[test]
fn quitting_the_app_cancels_waiting_requests_but_preserves_submissions() {
    for submitting in [false, true] {
        let p = pool();
        let hold = if submitting {
            let ssh = include_str!("../fixtures/ssh.sh").replace(
                "export HOME=",
                r#"case "$*" in
    *"exec sh -s"*)
        touch "$root/submitting"
        while [ -d "$root" ] && [ ! -e "$root/go" ]; do sleep 0.05; done ;;
esac
export HOME="#,
            );
            executable(&p.root().join("ssh"), &ssh);
            None
        } else {
            let id = p.launch("sleep 40");
            p.started(&id);
            Some(id)
        };
        // A separate parent process plays the part of the app. Collect the reply
        // in a file so the test can inspect it after that process has exited.
        let script = r#"export FLEET_APP_QUEUE_PARENT=$$
"$1" run --host w1 --caller fleet-next --label pending --queue --bg --no-rex --json --wait-lock 30 -- 'echo once >> count' > result.json 2> stderr.log &
while [ -d "$HOME" ] && [ ! -f can-exit ]; do sleep 0.05; done
"#;
        let mut parent = p
            .cmd("/bin/sh")
            .args(["-c", script, "sim-app", CLI])
            .spawn()
            .unwrap();
        if submitting {
            eventually(|| p.worker().join("submitting").exists().then_some(()));
        }
        let ticket = queued(&p, 1);
        assert_eq!(
            ticket[0]["status"],
            if submitting { "submitting" } else { "waiting" }
        );
        fs::write(p.root().join("can-exit"), "").unwrap();
        assert!(parent.wait().unwrap().success());
        fs::write(p.worker().join("go"), "").unwrap();
        let reply = eventually(|| {
            serde_json::from_slice::<Value>(&fs::read(p.root().join("result.json")).ok()?).ok()
        });
        queued(&p, 0);
        if let Some(id) = hold {
            assert_eq!(reply["status"], "cancelled", "{reply}");
            assert_eq!(reply["queue_id"], ticket[0]["id"]);
            p.ok(&["kill", "w1", &id]);
            assert!(!p.worker().join("count").exists());
        } else {
            assert_eq!(reply["host"], "w1", "{reply}");
            p.ok(&[
                "wait",
                "w1",
                reply["job_id"].as_str().unwrap(),
                "--timeout",
                "10",
            ]);
            assert_eq!(
                fs::read_to_string(p.worker().join("count")).unwrap(),
                "once\n"
            );
        }
    }
}

fn desktop(p: &Pool, id: &str, restore: Option<&Value>) -> Child {
    desktop_at(p, id, "w1", restore)
}

fn desktop_at(p: &Pool, id: &str, host: &str, restore: Option<&Value>) -> Child {
    let mut cmd = p.cmd(CLI);
    cmd.env("FLEET_APP_QUEUE_PARENT", std::process::id().to_string())
        .env("FLEET_APP_QUEUE_ID", id)
        .args([
            "run",
            "--caller",
            "fleet-next",
            "--queue",
            "--host",
            host,
            "--label",
            "build",
            "--wait-lock",
            if restore.is_some() { "600" } else { "40" },
            "--bg",
            "--json",
            "--no-rex",
            "--",
            "echo private-command >> count",
        ]);
    if let Some(draft) = restore {
        cmd.env("FLEET_APP_QUEUE_RESTORE", draft.to_string());
    }
    cmd.stdout(Stdio::piped()).spawn().unwrap()
}

pub(super) fn draft(id: &str) -> QueueDraft {
    QueueDraft {
        id: id.into(),
        expires_at: 0,
        host: "w1".into(),
        label: "build".into(),
        priority: "normal".into(),
        groups: vec![],
        cwd: String::new(),
        sync_local_dir: None,
        locks: vec![],
        exclusive: false,
        bg: false,
        capture_changes: false,
        prefer_measured: false,
        forecast_choice: false,
    }
}

fn save(p: &Pool, pending: &[QueueDraft]) -> anyhow::Result<()> {
    use fleet_core::{FleetClient, monitor::Monitor};
    let root = p.root();
    let client = FleetClient::configured(
        Monitor::read_only(root.join("hosts.json"), root.join("ssh"), None),
        CLI.into(),
        std::env::var("PATH").unwrap(),
        [
            ("HOME", root.to_owned()),
            ("FLEET_CONFIG", root.join("hosts.json")),
            ("FLEET_STATE_DIR", root.join("state")),
            ("FLEET_SSH", root.join("ssh")),
            ("FLEET_RSYNC", root.join("disabled-rsync")),
        ]
        .into_iter()
        .map(|(key, value)| (key.into(), value.display().to_string()))
        .collect(),
    );
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(client.save_waiting(pending))
}

#[test]
fn desktop_keeps_a_restored_draft_when_the_worker_name_is_ambiguous() {
    use fleet_core::{monitor::timestamp, settings::drafts};
    let p = Pool::new();
    p.catalog(json!([
        {"name":"w1", "aliases":["w2"]},
        {"name":"w2", "aliases":["safe"]}
    ]));
    let catalog = p.root().join("hosts.json");
    let mut saved = draft("q-0101010101010101");
    saved.host = "safe".into();
    saved.expires_at = timestamp() as u64 + 120;
    drafts::insert(&catalog, saved.clone()).unwrap();

    let child = desktop_at(&p, "q-0202020202020202", "safe", Some(&json!(saved)));
    let reply = answer(child, 1);
    assert_eq!(reply["stage"], "queue");
    assert_eq!(reply["error"], "Ambiguous host: w2");
    assert!(drafts::load(&catalog).unwrap() == [saved]);
}

#[test]
fn desktop_033_can_choose_auto_and_consume_a_forecast_draft_once() {
    use fleet_core::{monitor::timestamp, settings::drafts};
    let p = Pool::new();
    p.fixed_worker_metrics();
    let catalog = p.root().join("hosts.json");
    let path = catalog.with_extension("queue-drafts.json");
    let mut forecast = draft("q-0707070707070707");
    forecast.forecast_choice = true;
    forecast.expires_at = timestamp() as u64 + 120;
    drafts::insert(&catalog, forecast.clone()).unwrap();
    // The old app returns the raw saved host after the user picks Auto.
    let raw = serde_json::from_slice::<Vec<Value>>(&fs::read(&path).unwrap())
        .unwrap()
        .remove(0);
    assert_eq!(raw["host"], "--forecast-choice=w1");
    assert!(raw.get("forecast_choice").is_none());
    let resume = |value: &Value| desktop_at(&p, "q-0808080808080808", "auto", Some(value));
    for (field, changed) in [
        ("label", json!("edited")),
        ("host", json!("w1")),
        ("forecast_choice", json!(false)),
        ("forecast_choice", json!(true)),
    ] {
        let mut invalid = raw.clone();
        invalid[field] = changed;
        assert!(
            !resume(&invalid)
                .wait_with_output()
                .unwrap()
                .status
                .success()
        );
        assert!(drafts::load(&catalog).unwrap() == [forecast.clone()]);
    }
    let job = answer(resume(&raw), 0);
    p.ok(&["wait", "w1", job["job_id"].as_str().unwrap()]);
    assert!(drafts::load(&catalog).unwrap().is_empty());
    let replay = desktop_at(&p, "q-0909090909090909", "auto", Some(&raw));
    assert!(!replay.wait_with_output().unwrap().status.success());
    assert_eq!(
        fs::read_to_string(p.worker().join("count")).unwrap(),
        "private-command\n"
    );
}

#[test]
fn desktop_saves_only_its_waiting_ticket_and_consumes_the_draft_once() {
    let p = pool();
    let hold = p.launch("sleep 60");
    p.started(&hold);
    let path = p.root().join("hosts.queue-drafts.json");
    let terminal = spawn(&p, &["--host", "w1", "--label", "build"], "true");
    let rows = queued(&p, 1);
    let other = rows[0]["id"].as_str().unwrap();
    assert!(save(&p, &[draft(other)]).is_err());
    assert!(!path.exists());
    let first = "q-0101010101010101";
    let caller = desktop(&p, first, None);
    let live = queued(&p, 2);
    assert_eq!(live[1]["id"], first);
    assert!(live[1].get("app_parent").is_none());
    let deadline = live[1]["queued_at"].as_u64().unwrap() + 40;
    // Refuse to overwrite an existing damaged file. The waiting caller retains its place.
    fs::write(&path, "broken").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(save(&p, &[draft(first)]).is_err());
    assert_eq!(queued(&p, 2), live);
    assert_eq!(fs::read_to_string(&path).unwrap(), "broken");
    fs::remove_file(&path).unwrap();
    save(&p, &[draft(first)]).unwrap();
    assert_eq!(answer(caller, 130)["status"], "cancelled");
    assert_eq!(queued(&p, 1)[0]["id"], other);
    let text = fs::read_to_string(&path).unwrap();
    assert!(!text.contains("private-command"));
    let saved = serde_json::from_str::<Value>(&text).unwrap()[0].clone();
    assert_eq!(saved["expires_at"], deadline);
    let next = "q-0202020202020202";
    let resumed = desktop(&p, next, Some(&saved));
    let live = queued(&p, 2);
    assert_eq!(live[1]["id"], next);
    assert_eq!(
        live[1]["queued_at"].as_u64().unwrap() + live[1]["timeout_s"].as_u64().unwrap(),
        deadline
    );
    assert!(
        serde_json::from_slice::<Vec<Value>>(&fs::read(&path).unwrap())
            .unwrap()
            .is_empty()
    );
    let replay = desktop(&p, "q-0303030303030303", Some(&saved));
    assert!(!replay.wait_with_output().unwrap().status.success());
    let mut expired = saved;
    expired["expires_at"] = json!(1);
    assert!(
        !desktop(&p, "q-0404040404040404", Some(&expired))
            .wait_with_output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(queued(&p, 2), live);
    p.ok(&["queue", "cancel", other]);
    answer(terminal, 130);
    p.ok(&["kill", "w1", &hold]);
    let job = answer(resumed, 0);
    p.ok(&["wait", "w1", job["job_id"].as_str().unwrap()]);
    assert_eq!(
        fs::read_to_string(p.worker().join("count")).unwrap(),
        "private-command\n"
    );
    assert!(save(&p, &[draft(next)]).is_err());
    queued(&p, 0);
}

#[test]
fn desktop_saves_waiting_tickets_together_or_keeps_both_in_place() {
    let p = pool();
    let hold = p.launch("sleep 60");
    p.started(&hold);
    let path = p.root().join("hosts.queue-drafts.json");
    let a = "q-0505050505050505";
    let b = "q-0606060606060606";
    let first = desktop(&p, a, None);
    queued(&p, 1);
    let second = desktop(&p, b, None);
    let live = queued(&p, 2);
    assert_eq!(live[0]["id"], a);
    assert_eq!(live[1]["id"], b);
    let mut sensitive = draft(b);
    sensitive.label = "run --token value".into();
    for invalid in [sensitive, draft("q-0000000000000000"), draft(a)] {
        assert!(save(&p, &[draft(a), invalid]).is_err());
        assert_eq!(queued(&p, 2), live);
        assert!(!path.exists());
    }
    // Force replace_file to fail after both tickets have moved. The exclusive
    // temporary file is named after the CLI pid, which we know before sending stdin.
    let pending = [draft(a), draft(b)];
    let mut failing = p
        .cmd(CLI)
        .env("FLEET_APP_QUEUE_DRAFT", "2")
        .args(["queue", "cancel", "desktop-drafts", "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let collision = p
        .root()
        .join(format!(".hosts.queue-drafts.json.tmp.{}", failing.id()));
    fs::write(&collision, "keep").unwrap();
    failing
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&pending).unwrap())
        .unwrap();
    assert!(!failing.wait_with_output().unwrap().status.success());
    assert_eq!(fs::read_to_string(collision).unwrap(), "keep");
    assert_eq!(queued(&p, 2), live);
    assert!(!path.exists());
    save(&p, &pending).unwrap();
    for child in [first, second] {
        assert_eq!(answer(child, 130)["status"], "cancelled");
    }
    queued(&p, 0);
    let saved: Vec<QueueDraft> = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved.len(), 2);
    assert_eq!(saved[0].id, a);
    assert_eq!(saved[1].id, b);
    p.ok(&["kill", "w1", &hold]);
    assert!(!p.worker().join("count").exists());
}
