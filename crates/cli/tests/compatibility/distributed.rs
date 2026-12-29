use super::*;

fn project() -> Pool {
    let p = Pool::new();
    p.catalog(json!([
        {"name":"w1", "capabilities":["test-runtime","group:first"], "min_free_disk_gb":0.001},
        {"name":"w2", "capabilities":["test-runtime","group:second"], "min_free_disk_gb":0.001}
    ]));
    fs::create_dir(p.root().join("suite")).unwrap();
    fs::write(
        p.root().join("suite/.fleet.json"),
        r#"{"need":["test-runtime"]}"#,
    )
    .unwrap();
    executable(&p.root().join("rsync"), "#!/bin/sh\nexec rsync \"$@\"\n");
    p
}

fn invoke(p: &Pool, args: &[&str], code: i32) -> Value {
    let output = p
        .cmd(CLI)
        .env("FLEET_RSYNC", p.root().join("rsync"))
        .current_dir(p.root().join("suite"))
        .args(["test", "--json"])
        .args(args)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(code), "{args:?} {output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout).lines().count(), 1);
    serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("Bad JSON {output:?}"))
}

#[test]
fn each_test_target_learns_from_its_own_cache_observation() {
    let r = SyncRepo::new();
    let p = &r.pool;
    p.catalog(json!([
        {"name":"w1", "capabilities":["group:second"]},
        {"name":"w2", "capabilities":["group:first"]}
    ]));
    p.fixed_worker_metrics();
    let ssh = p.root().join("ssh");
    let script = fs::read_to_string(&ssh).unwrap().replace(
        "probe=$(",
        r#"case "$*" in *"HIST_N=50"*) echo observed >> "$HOME/probes" ;; *) echo unexpected >> "$HOME/probes" ;; esac
    probe=$("#,
    );
    executable(&ssh, &script);
    // fleet test inherits the equivalent of run --cache from the shared profile.
    fs::write(r.repo.join(".fleet.json"), r#"{"cache":true}"#).unwrap();
    fs::write(r.repo.join("Cargo.lock"), "").unwrap();
    r.git(&["add", ".fleet.json", "Cargo.lock"]);
    r.git(&["commit", "-qm", "cached targets"]);
    for host in ["w1", "w2"] {
        let bin = p
            .root()
            .join("workers")
            .join(host)
            .join(".local/share/mise/shims");
        fs::create_dir_all(&bin).unwrap();
        executable(&bin.join("cargo"), "#!/bin/sh\nexit 0\n");
    }
    let cache = p.worker().join("fleet-cache/cargo-target/repo");
    fs::create_dir_all(cache.join("build-test/debug/deps")).unwrap();
    fs::write(cache.join("build-test.lease-2147483647"), "").unwrap();
    let launch = || {
        let output = p
            .cmd(CLI)
            .env("FLEET_RSYNC", &r.rsync)
            .current_dir(&r.repo)
            .args([
                "test",
                "--json",
                "--target",
                "a",
                "--target",
                "b",
                "--group",
                "first",
                "--fallback-group",
                "second",
                "--",
                "sh",
                "-c",
                "sleep 1",
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    for _ in 0..3 {
        launch();
    }
    let report = launch();
    let path = fs::read_dir(p.root().join("state/daemon"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "sqlite3"))
        .unwrap();
    let db = rusqlite::Connection::open(path).unwrap();
    use fleet_core::monitor::daemon::statistics::CacheSignal;
    for (i, (host, signal)) in [("w2", CacheSignal::Missing), ("w1", CacheSignal::Present)]
        .into_iter()
        .enumerate()
    {
        let row = &report["targets"][i];
        assert_eq!(row["host"], host);
        let id = row["job_id"].as_str().unwrap();
        let state: u8 = db
            .query_row("SELECT state FROM forecast_cache WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(state, signal as u8);
        let stats = p.ok(&["stats", host, "--job", id]);
        assert_eq!(
            stats["forecast_result"]["estimate"]["samples"], 3,
            "{stats}"
        );
        let probes =
            fs::read_to_string(p.root().join("workers").join(host).join("probes")).unwrap();
        assert_eq!(probes, "observed\n".repeat(4));
    }
    let markers: u64 = db
        .query_row("SELECT count(*) FROM pick_markers", [], |r| r.get(0))
        .unwrap();
    assert_eq!(markers, 0);
}

#[test]
fn targets_run_concurrently_once_in_order_and_return_both_artifacts_after_failure() {
    let p = project();
    // Require both jobs to have started before either can finish.
    fs::write(
        p.root().join("suite/run.sh"),
        r#"set -eu
test "$#" = 1
printf '%s\n' "$1" >> "$HOME/targets"
printf '%s' "$1" > "$FLEET_OUT/target"
for i in 1 2 3 4 5 6 7 8 9 10 11 12; do
    if test -f "$HOME/../w1/targets" && test -f "$HOME/../w2/targets"; then break; fi
    sleep 1
done
test -f "$HOME/../w1/targets"
test -f "$HOME/../w2/targets"
echo 'running 1 test'
if test "$1" = bad; then
    echo 'test bad ... FAILED'
    echo 'test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out'
    exit 7
fi
echo 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out'
"#,
    )
    .unwrap();
    let targets = ["bad", "space; echo unexpected"];
    let result = invoke(
        &p,
        &[
            "--target",
            targets[0],
            "--target",
            targets[1],
            "--group",
            "first",
            "--fallback-group",
            "second",
            "--pull",
            "--",
            "sh",
            "run.sh",
        ],
        7,
    );
    assert_eq!(result["ok"], false);
    assert_eq!(result["targets"].as_array().unwrap().len(), 2);
    assert_eq!(result["tests"]["passed"], 1, "{result}");
    assert_eq!(result["tests"]["failed"], 1);
    assert_eq!(result["tests"]["failures"], json!(["bad"]));
    for (i, target) in targets.iter().enumerate() {
        let row = &result["targets"][i];
        let worker = ["w1", "w2"][i];
        assert_eq!(row["target"], *target);
        assert_eq!(row["host"], worker);
        assert_eq!(row["exit_code"], [7, 0][i]);
        assert_eq!(row["job"]["session"], "test-one");
        let id = row["job_id"].as_str().unwrap();
        let reread = p.get(&["wait", worker, id], [7, 0][i]);
        assert_eq!(reread["job_id"], id);
        let sent = p.root().join("workers").join(worker).join("targets");
        assert_eq!(fs::read_to_string(sent).unwrap(), format!("{target}\n"));
        let dest = Path::new(row["pulled"].as_str().unwrap());
        assert_eq!(fs::read_to_string(dest.join("target")).unwrap(), *target);
    }
}

#[test]
fn preview_requires_distinct_eligible_workers_and_rejects_duplicate_targets() {
    let p = project();
    let args = [
        "--target",
        "a",
        "--target",
        "b",
        "--dry-run",
        "--",
        "cargo",
        "test",
        "--test",
    ];
    let planned = invoke(&p, &args, 0);
    let rows = planned["targets"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_ne!(rows[0]["host"], rows[1]["host"]);
    assert_eq!(rows[1]["cmd"], "cargo test --test b");
    for row in rows {
        assert_eq!(row["sync"]["isolated"], true);
        assert_eq!(row["dry_run"], true);
        assert!(row.get("job_id").is_none());
    }
    assert!(planned.get("tests").is_none());
    let duplicate = invoke(&p, &["--target", "a", "--target", "a", "--", "true"], 2);
    assert_eq!(duplicate["stage"], "validate");
    let single = invoke(
        &p,
        &[
            "--target",
            "a",
            "--group",
            "first",
            "--dry-run",
            "--",
            "true",
        ],
        0,
    );
    assert_eq!(single["targets"][0]["host"], "w1");

    // Refuse to start even one job when a second eligible destination is missing.
    for catalog in [
        json!([{"name":"w1","capabilities":["test-runtime"]},{"name":"w2"}]),
        json!([{"name":"first","ssh":"w1","capabilities":["test-runtime"]},
              {"name":"second","ssh":"w1","capabilities":["test-runtime"]}]),
    ] {
        p.catalog(catalog);
        let fail = invoke(&p, &["--target", "a", "--target", "b", "--", "touch"], 1);
        assert_eq!(fail["stage"], "select");
        assert!(
            fail["error"]
                .as_str()
                .unwrap()
                .contains("distinct eligible workers"),
            "{fail}"
        );
    }
    for host in ["w1", "w2"] {
        assert!(
            !p.root()
                .join("workers")
                .join(host)
                .join("fleet-work")
                .exists()
        );
    }
}

#[test]
fn background_preview_preserves_isolation_and_pull_fails_before_sync() {
    let p = project();
    let preview = invoke(&p, &["--bg", "--target", "a", "--dry-run", "--", "echo"], 0);
    assert_eq!(preview["bg"], true);
    assert_eq!(preview["dry_run"], true);
    let row = &preview["targets"][0];
    assert_eq!(row["bg"], true);
    assert_eq!(row["sync"]["isolated"], true);
    assert!(row.get("job_id").is_none());
    let refused = invoke(&p, &["--bg", "--target", "a", "--pull", "--", "echo"], 2);
    assert_eq!(refused["ok"], false);
    assert_eq!(refused["stage"], "validate");
    assert!(refused["error"].as_str().unwrap().contains("--pull"));
    for host in ["w1", "w2"] {
        assert!(
            !p.root()
                .join("workers")
                .join(host)
                .join("fleet-work")
                .exists()
        );
    }
}

#[test]
fn background_receipts_arrive_before_either_result_and_allow_independent_waits() {
    let p = project();
    fs::write(
        p.root().join("suite/run.sh"),
        r#"set -eu
echo "$1" > "$HOME/started"
while [ -d "$HOME" ] && [ ! -f "$HOME/../../release" ]; do sleep 0.1; done
if [ "$1" = a ]; then exit 7; fi
"#,
    )
    .unwrap();
    let mut child = batch(&p, true);
    // Neither test can finish until we have the launch report.
    eventually(|| child.try_wait().unwrap());
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["ok"], true);
    assert_eq!(report["bg"], true);
    assert!(report.get("tests").is_none());
    assert_eq!(report["targets"].as_array().unwrap().len(), 2);
    fs::write(p.root().join("release"), "").unwrap();
    for (i, (host, target, exit)) in [("w1", "a", 7), ("w2", "b", 0)].into_iter().enumerate() {
        let row = &report["targets"][i];
        assert_eq!(row["target"], target);
        assert_eq!(row["host"], host);
        assert_eq!(row["ok"], true);
        assert_eq!(row["code"], 0);
        assert_eq!(row["launched_via"], "nohup");
        assert!(row.get("exit_code").is_none());
        let id = row["job_id"].as_str().unwrap();
        let result = p.get(&["wait", host, id, "--timeout", "8"], exit);
        assert_eq!(result["exit_code"], exit);
        assert_eq!(result["job_id"], id);
        let marker = p.root().join("workers").join(host).join("started");
        assert_eq!(fs::read_to_string(marker).unwrap().trim(), target);
    }
}

#[test]
fn background_lost_receipt_preserves_both_job_ids_and_never_resubmits() {
    let p = project();
    // The first worker starts the job, but the client never sees its receipt.
    let ssh = include_str!("../fixtures/ssh.sh").replace(
        r#"exec /bin/sh -c "$*""#,
        r#"case "$host:$*" in
    w1:*"exec sh -s"*)
        echo attempt >> "$HOME/attempts"
        /bin/sh -c "$*" 2>/dev/null || exit 1
        exit 255 ;;
esac
exec /bin/sh -c "$*""#,
    );
    executable(&p.root().join("ssh"), &ssh);
    let report = invoke(
        &p,
        &[
            "--bg",
            "--target",
            "a",
            "--target",
            "b",
            "--group",
            "first",
            "--fallback-group",
            "second",
            "--",
            "echo",
        ],
        1,
    );
    assert_eq!(report["ok"], false);
    assert_eq!(report["bg"], true);
    let rows = &report["targets"];
    assert_eq!(rows[0]["ok"], false);
    assert_eq!(rows[0]["unconfirmed"], true);
    assert_eq!(rows[0]["diagnostic"]["kind"], "launch_unconfirmed");
    assert_eq!(rows[1]["ok"], true);
    for (i, host) in ["w1", "w2"].into_iter().enumerate() {
        let id = rows[i]["job_id"].as_str().unwrap();
        assert_eq!(rows[i]["host"], host);
        assert_eq!(p.ok(&["wait", host, id, "--timeout", "8"])["job_id"], id);
    }
    assert_eq!(
        fs::read_to_string(p.worker().join("attempts")).unwrap(),
        "attempt\n"
    );
}

#[test]
fn sync_failure_keeps_the_other_target_and_does_not_invent_test_totals() {
    let p = project();
    executable(
        &p.root().join("rsync"),
        r#"#!/bin/sh
for arg do
    case "$arg" in w1:*) echo interrupted >&2; exit 23;; esac
done
exec rsync "$@"
"#,
    );
    let response = invoke(
        &p,
        &[
            "--target",
            "a",
            "--target",
            "b",
            "--group",
            "first",
            "--fallback-group",
            "second",
            "--",
            "echo",
        ],
        1,
    );
    let rows = response["targets"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["stage"], "sync");
    assert_eq!(rows[0]["rsync_exit"], 23);
    assert!(rows[0]["error"].as_str().unwrap().contains("interrupted"));
    assert!(rows[0].get("job_id").is_none());
    assert_eq!(rows[1]["host"], "w2");
    assert_eq!(rows[1]["exit_code"], 0);
    assert!(rows[1]["job_id"].is_string());
    assert!(response.get("tests").is_none());
}

#[test]
fn refusal_and_lost_receipt_use_the_same_diagnostics_as_run() {
    for (ssh_code, code) in [(75, 75), (255, 1)] {
        let p = project();
        let ssh = include_str!("../fixtures/ssh.sh")
            .replace(
                "export HOME=",
                r#"case "$*" in
    *"exec sh -s"*)
        cat >/dev/null
        echo "$host" >> "$FLEET_FAKE_ROOT/attempts"
        echo 'submission failed' >&2
        exit FAKE_RC ;;
esac
export HOME="#,
            )
            .replace("FAKE_RC", &ssh_code.to_string());
        executable(&p.root().join("ssh"), &ssh);
        let response = invoke(
            &p,
            &["--target", "a", "--group", "first", "--", "echo"],
            code,
        );
        let row = &response["targets"][0];
        assert_eq!(row["host"], "w1");
        assert_eq!(row["stage"], "launch");
        assert_eq!(row["code"], code);
        assert!(row.get("exit_code").is_none());
        assert_eq!(
            fs::read_to_string(p.root().join("workers/attempts")).unwrap(),
            "w1\n"
        );
        if code == 75 {
            assert_eq!(row["status"], "busy");
            assert!(row.get("job_id").is_none());
        } else {
            assert_eq!(row["unconfirmed"], true);
            let id = row["job_id"].as_str().unwrap();
            assert_eq!(row["diagnostic"]["kind"], "launch_unconfirmed");
            assert_eq!(
                row["diagnostic"]["next_step"],
                format!("fleet wait w1 {id} --json")
            );
        }
    }
}

fn batch(p: &Pool, background: bool) -> std::process::Child {
    p.cmd(CLI)
        .env("FLEET_RSYNC", p.root().join("rsync"))
        .current_dir(p.root().join("suite"))
        .args(["test", "--json"])
        .args(background.then_some("--bg"))
        .args([
            "--target",
            "a",
            "--target",
            "b",
            "--group",
            "first",
            "--fallback-group",
            "second",
            "--",
            "sh",
            "run.sh",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn interrupt(child: &mut std::process::Child, signal: i32) {
    assert!(child.try_wait().unwrap().is_none());
    // SAFETY: this is our own unreaped CLI, never the surrounding process group.
    assert_eq!(unsafe { libc::kill(child.id() as i32, signal) }, 0);
}

fn interrupted_batch(mut child: std::process::Child, code: i32) -> Value {
    eventually(|| child.try_wait().unwrap());
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(code), "{out:?}");
    let payload: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(payload["interrupted"], true);
    assert_eq!(payload["code"], code);
    let rows = &payload["targets"];
    assert_eq!(rows.as_array().unwrap().len(), 2);
    for (i, host) in ["w1", "w2"].into_iter().enumerate() {
        assert_eq!(rows[i]["host"], host);
        // An accepted background job keeps its successful receipt across a signal.
        if payload["bg"] == true && rows[i]["job_id"].is_string() {
            assert_eq!(rows[i]["ok"], true, "{payload}");
            assert_eq!(rows[i]["code"], 0, "{payload}");
        } else {
            assert_eq!(rows[i]["code"], code, "{payload}");
        }
    }
    rows.clone()
}

#[test]
fn a_signal_cancels_pending_copies_and_handles_every_started_target() {
    for (signal, code, background) in [
        (libc::SIGINT, 130, false),
        (libc::SIGTERM, 143, false),
        (libc::SIGHUP, 129, false),
        (libc::SIGINT, 130, true),
    ] {
        let p = project();
        // On HUP both copies are still waiting. Otherwise only w2 is waiting.
        if signal == libc::SIGHUP {
            fs::write(p.root().join("hold-first"), "").unwrap();
        }
        executable(
            &p.root().join("rsync"),
            r#"#!/bin/sh
root=$(dirname "$0")
for arg do
    case "$arg" in
      w1:*) test -e "$root/hold-first" || break ;;
      w2:*) ;;
      *) continue ;;
    esac
    touch "$root/copy-${arg%%:*}"
    n=0
    while [ -d "$root" ] && [ ! -f "$root/release" ]; do
        n=$((n+1))
        test "$n" -lt 400 || exit 23
        sleep 0.05
    done
    break
done
exec rsync "$@"
"#,
        );
        fs::write(
            p.root().join("suite/run.sh"),
            r#"set -eu
echo "$1" > "$HOME/started"
n=0
while [ -d "$HOME" ] && [ ! -f "$HOME/../../release" ]; do
    n=$((n+1))
    test "$n" -lt 300 || exit 23
    sleep 0.1
done
"#,
        )
        .unwrap();
        let mut child = batch(&p, background);
        let before_first = signal == libc::SIGHUP;
        let marker = if before_first {
            p.root().join("copy-w1")
        } else {
            p.worker().join("started")
        };
        eventually(|| (marker.exists() && p.root().join("copy-w2").exists()).then_some(()));
        interrupt(&mut child, signal);
        let rows = interrupted_batch(child, code);
        fs::write(p.root().join("release"), "").unwrap();
        assert_eq!(rows[1]["stage"], "sync");
        assert!(rows[1].get("job_id").is_none());
        assert!(!p.root().join("workers/w2/started").exists());
        if before_first {
            assert_eq!(rows[0]["stage"], "sync");
            assert!(rows[0].get("job_id").is_none());
        } else {
            let id = rows[0]["job_id"].as_str().unwrap();
            if background {
                assert_eq!(rows[0]["launched_via"], "nohup");
            } else {
                assert_eq!(rows[0]["stage"], "wait");
            }
            if signal == libc::SIGINT && !background {
                let status = p.ok(&["status", "w1", "--history", "1"]);
                assert_eq!(status["hosts"][0]["history"][0]["id"], id);
                assert!(
                    status["hosts"][0]["history"][0]["exit_code"]
                        .as_u64()
                        .unwrap()
                        > 0
                );
            } else {
                p.ok(&["wait", "w1", id, "--timeout", "8"]);
            }
        }
    }
}

#[test]
fn interrupted_submission_keeps_the_receipt_even_if_it_arrives_after_the_signal() {
    let p = project();
    // Hold the staged receipt on w2 until w1 has acknowledged the interrupt.
    let ssh = include_str!("../fixtures/ssh.sh").replace(
        r#"exec /bin/sh -c "$*""#,
        r#"case "$host:$*" in
    w2:*"exec sh -s"*)
        /bin/sh -c "$*" 2>"$HOME/receipt" || exit 1
        touch "$HOME/staged"
        n=0
        while [ -d "$HOME" ] && [ ! -f "$HOME/release" ]; do
            n=$((n+1))
            test "$n" -lt 400 || exit 23
            sleep 0.05
        done
        cat "$HOME/receipt" >&2
        exit 0 ;;
esac
exec /bin/sh -c "$*""#,
    );
    executable(&p.root().join("ssh"), &ssh);
    fs::write(
        p.root().join("suite/run.sh"),
        "echo start >> \"$HOME/started\"\nsleep 30\n",
    )
    .unwrap();
    let mut child = batch(&p, false);
    let second = p.root().join("workers/w2");
    eventually(|| {
        (p.worker().join("started").exists()
            && second.join("staged").exists()
            && second.join("started").exists())
        .then_some(())
    });
    interrupt(&mut child, libc::SIGINT);
    let mut line = String::new();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    stderr.read_line(&mut line).unwrap();
    assert!(line.contains("killed") && line.contains("w1"), "{line}");
    fs::write(second.join("release"), "").unwrap();
    let rows = interrupted_batch(child, 130);
    for (i, host) in ["w1", "w2"].into_iter().enumerate() {
        let id = rows[i]["job_id"].as_str().unwrap();
        let state = p.ok(&["status", host, "--history", "1"]);
        let previous = &state["hosts"][0]["history"][0];
        assert_eq!(previous["id"], id);
        assert!(previous["exit_code"].as_u64().unwrap() > 0);
        assert_eq!(
            fs::read_to_string(p.root().join("workers").join(host).join("started")).unwrap(),
            "start\n"
        );
    }
}
