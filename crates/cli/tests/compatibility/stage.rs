//! Dedicated SSH submission for an exclusive job. Observe transport choices without
//! copying any commands, stage envelopes, or monitor traffic into the trace.
use super::*;

fn traced() -> Pool {
    let p = Pool::new();
    let ssh = include_str!("../fixtures/ssh.sh")
        .replace(
            r#"exec /bin/sh -c "$*""#,
            r#"
case "$*" in
    *"stage 1 exclusive @@version@@"*)
        echo exclusive >> "$HOME/submissions"
        if [ -f "$HOME/lose-ack" ]; then
            /bin/sh -c "$*" 2>/dev/null || exit 23
            code=$(cat "$HOME/lose-ack")
            if [ "$code" = 78 ]; then
                marker=$(printf '%s\n' "$*" | sed -n 's/.*\(__FLEET__ NO_EXCLUSIVE_STAGE [0-9a-f]*\).*/\1/p')
                printf 'warning: %s\n%s extra\n%s \n' "$marker" "$marker" "$marker" >&2
            fi
            exit "$code"
        elif [ -f "$HOME/warnings" ]; then
            echo "SSH banner" >&2
            /bin/sh -c "$*"
            code=$?
            echo "SSH warning" >&2
            exit "$code"
        elif [ -f "$HOME/interrupted" ]; then
            /bin/sh -c "$*" || exit 23
            exit "$(cat "$HOME/interrupted")"
        fi ;;
    *"stage 1"*) echo plain >> "$HOME/submissions" ;;
    *"exec sh -s"*) echo script >> "$HOME/submissions" ;;
esac
exec /bin/sh -c "$*""#,
        )
        .replace("@@version@@", env!("CARGO_PKG_VERSION"));
    executable(&p.root().join("ssh"), &ssh);
    p.start();
    p
}

fn start_daemon(p: &Pool) {
    p.ok(&["daemon", "start"]);
    assert_eq!(
        p.online()["workers"][0]["agent_version"],
        env!("CARGO_PKG_VERSION")
    );
}

fn submissions(p: &Pool) -> String {
    fs::read_to_string(p.worker().join("submissions")).unwrap()
}

fn replace_agent(p: &Pool, body: &str) {
    let agent = p.worker().join(".local/share/fleet/agent/fleet-agent");
    let new = agent.with_extension("replacement");
    executable(
        &new,
        &format!(
            "#!/bin/sh\nagent='{}'\n{body}\nexec \"$agent\" \"$@\"\n",
            AGENT
        ),
    );
    fs::rename(new, agent).unwrap();
}

#[test]
fn current_exclusive_stage_reserves_the_worker_and_releases_it_on_stop() {
    let p = traced();
    start_daemon(&p);
    let job = p.ok(&[
        "run",
        "--host",
        "w1",
        "--bg",
        "--no-rex",
        "--exclusive",
        "--",
        "sleep 30",
    ]);
    let id = job["job_id"].as_str().unwrap();
    p.started(id);
    assert_eq!(submissions(&p), "exclusive\n");
    let lock = p.state().join("exclusive.lock");
    assert_eq!(fs::read_to_string(lock.join("job_id")).unwrap(), id);
    let blocked = p.get(&["run", "--host", "w1", "--", "touch repeated"], 75);
    assert_eq!(blocked["status"], "busy");
    assert!(!p.worker().join("repeated").exists());
    p.ok(&["kill", "w1", id]);
    eventually(|| (!lock.exists()).then_some(()));
    // A named lock must still ship the matching admission script.
    p.ok(&["run", "--host", "w1", "--lock", "db", "--", "true"]);
    assert!(submissions(&p).ends_with("script\n"));
    let interrupted = p.get(
        &[
            "run",
            "--host",
            "w1",
            "--exclusive",
            "--",
            "sh -c 'kill -INT $$; echo survived'",
        ],
        130,
    );
    assert!(!interrupted["tail"].as_str().unwrap().contains("survived"));
    assert!(submissions(&p).ends_with("script\nexclusive\n"));
    eventually(|| (!lock.exists()).then_some(()));
}

#[test]
fn old_stage_one_monitor_uses_the_bundled_script_for_exclusive_only() {
    let p = traced();
    // Keep the stage 1 hello and a valid current snapshot but report a previous version.
    replace_agent(
        &p,
        r#"
if [ "$1" = stream ]; then
    unset FLEET_WIRE_ZLIB FLEET_WIRE_LZ4 FLEET_WIRE_TAIL
    "$agent" "$@" | while IFS= read -r line; do
        printf '%s\n' "$line" | sed 's/"version":"[^"]*"/"version":"0.0.1"/'
    done
    exit 0
fi"#,
    );
    p.ok(&["daemon", "start"]);
    let status = p.online();
    assert_eq!(status["workers"][0]["rpc"], true);
    assert_eq!(status["workers"][0]["agent_version"], "0.0.1");
    p.ok(&[
        "run",
        "--host",
        "w1",
        "--exclusive",
        "--",
        "echo exclusive >> count",
    ]);
    p.ok(&["run", "--host", "w1", "--", "echo plain >> count"]);
    assert_eq!(submissions(&p), "script\nplain\n");
    assert_eq!(
        fs::read_to_string(p.worker().join("count")).unwrap(),
        "exclusive\nplain\n"
    );
}

#[test]
fn changing_the_ssh_target_invalidates_exclusive_stage_support() {
    let p = traced();
    start_daemon(&p);
    p.catalog(json!([{"name":"w1","ssh":"w2"}]));
    p.ok(&[
        "run",
        "--host",
        "w1",
        "--exclusive",
        "--",
        "echo once >> count",
    ]);
    let target = p.root().join("workers/w2");
    assert_eq!(
        fs::read_to_string(target.join("submissions")).unwrap(),
        "script\n"
    );
    assert_eq!(fs::read_to_string(target.join("count")).unwrap(), "once\n");
    assert!(!p.worker().join("submissions").exists());
}

#[test]
fn replacing_the_executable_before_the_probe_sends_only_one_job() {
    let p = traced();
    start_daemon(&p);
    fs::write(p.worker().join("warnings"), "").unwrap();
    // The existing relay still reports the expected version. The installed file
    // is older, or has the same version but incompatible templates.
    for (index, probe) in [
        "exit 1",
        "echo 'fleet-agent 0.0.1 stage 1 exclusive'; exit 0",
        r#""$agent" "$@" | sed 's/ [a-f0-9]*$/ different/'; exit 0"#,
    ]
    .into_iter()
    .enumerate()
    {
        replace_agent(
            &p,
            &format!(
                r#"
if [ "$1" = --version ]; then
    if read -r line || [ -n "$line" ]; then touch "$HOME/leaked"; fi
    {probe}
fi
if [ "$1" = stage ]; then touch "$HOME/unchecked"; exit 1; fi"#
            ),
        );
        p.ok(&[
            "run",
            "--host",
            "w1",
            "--exclusive",
            "--",
            "echo once >> count",
        ]);
        assert_eq!(submissions(&p), "exclusive\nscript\n".repeat(index + 1));
        assert_eq!(
            fs::read_to_string(p.worker().join("count")).unwrap(),
            "once\n".repeat(index + 1)
        );
        assert!(!p.worker().join("unchecked").exists());
        assert!(!p.worker().join("leaked").exists());
    }
}

#[test]
fn replacement_after_the_probe_never_replays_an_unconfirmed_submission() {
    let p = traced();
    start_daemon(&p);
    // The probe still succeeds, but a different agent handles the submission.
    // Older binaries accept exactly "stage 1".
    replace_agent(
        &p,
        r#"
if [ "$1" = stage ] && [ "$#" != 2 ]; then
    echo "unsupported arguments" >&2
    exit 1
fi"#,
    );
    let result = p.get(
        &[
            "run",
            "--host",
            "w1",
            "--exclusive",
            "--wait-lock",
            "2",
            "--",
            "touch repeated",
        ],
        1,
    );
    assert_eq!(result["unconfirmed"], true, "{result}");
    assert_eq!(result["host"], "w1");
    assert!(result["job_id"].is_string());
    assert_eq!(submissions(&p), "exclusive\n");
    assert!(!p.worker().join("repeated").exists());
    assert!(!p.state().join("exclusive.lock").exists());
}

#[test]
fn lost_exclusive_ack_never_retries_even_with_a_temporary_failure_code() {
    for code in ["75", "78", "255"] {
        let p = traced();
        start_daemon(&p);
        fs::write(p.worker().join("lose-ack"), code).unwrap();
        let reply = p.get(
            &[
                "run",
                "--host",
                "w1",
                "--exclusive",
                "--no-rex",
                "--wait-lock",
                "2",
                "--",
                "echo once >> count",
            ],
            1,
        );
        assert_eq!(reply["unconfirmed"], true, "{reply}");
        assert_eq!(reply["host"], "w1");
        if code == "78" {
            let error = reply["error"].as_str().unwrap();
            assert!(
                error.contains("warning: __FLEET__ NO_EXCLUSIVE_STAGE "),
                "{reply}"
            );
        }
        let id = reply["job_id"].as_str().unwrap();
        assert_eq!(p.ok(&["wait", "w1", id])["status"], "finished");
        assert_eq!(submissions(&p), "exclusive\n");
        assert_eq!(
            fs::read_to_string(p.worker().join("count")).unwrap(),
            "once\n"
        );
    }
}

#[test]
fn interruption_after_staging_preserves_the_job_id_without_replaying() {
    let p = traced();
    start_daemon(&p);
    for (index, code) in ["124", "129", "130", "143"].into_iter().enumerate() {
        fs::write(p.worker().join("interrupted"), code).unwrap();
        let reply = p.get(
            &[
                "run",
                "--host",
                "w1",
                "--exclusive",
                "--bg",
                "--no-rex",
                "--",
                "echo once >> count",
            ],
            1,
        );
        assert_eq!(reply["unconfirmed"], true, "{reply}");
        assert_eq!(reply["host"], "w1");
        let id = reply["job_id"].as_str().unwrap();
        assert_eq!(p.ok(&["wait", "w1", id])["status"], "finished");
        eventually(|| (!p.state().join("exclusive.lock").exists()).then_some(()));
        assert_eq!(submissions(&p), "exclusive\n".repeat(index + 1));
        assert_eq!(
            fs::read_to_string(p.worker().join("count")).unwrap(),
            "once\n".repeat(index + 1)
        );
    }
}

#[test]
fn a_late_exclusive_owner_is_busy_and_keeps_its_lock() {
    let p = traced();
    start_daemon(&p);
    // Simulate both a losing mkdir and a mkdir that reports success to two
    // callers. In the latter case the competing pending_ts link wins.
    executable(
        &p.root().join("bin/mkdir"),
        r#"#!/bin/sh
if [ "$1" = "$HOME/.local/state/fleet/exclusive.lock" ]; then
    /bin/mkdir "$1" || exit 1
    echo other > "$1/job_id"
    echo 123 > "$1/pending_ts"
    exit "$(cat "$HOME/mkdir-code")"
fi
exec /bin/mkdir "$@""#,
    );
    for code in ["1", "0"] {
        fs::write(p.worker().join("mkdir-code"), code).unwrap();
        let reply = p.get(
            &["run", "--host", "w1", "--exclusive", "--", "touch repeated"],
            75,
        );
        assert_eq!(reply["status"], "busy", "{reply}");
        assert!(
            reply["error"].as_str().unwrap().contains("FLEET_LOCKED:"),
            "{reply}"
        );
        let lock = p.state().join("exclusive.lock");
        assert_eq!(fs::read_to_string(lock.join("job_id")).unwrap(), "other\n");
        assert_eq!(
            fs::read_to_string(lock.join("pending_ts")).unwrap(),
            "123\n"
        );
        assert!(!p.worker().join("repeated").exists());
        fs::rename(lock, p.state().join(format!("owner-{code}"))).unwrap();
    }
    assert_eq!(submissions(&p), "exclusive\nexclusive\n");
}

fn exclusive_payload() -> Value {
    json!({"meta":{"id":"fixture","exclusive":true},"command":"touch repeated",
        "max_jobs":2,"force":false,"detach":false,"work":"","remove":false,"cache":false,"timeout":0,"env":{}})
}

#[test]
fn interruption_before_starting_releases_only_this_admissions_reservation() {
    for (signal, other_owner) in [
        (libc::SIGTERM, false),
        (libc::SIGHUP, true),
        (libc::SIGINT, false),
    ] {
        let p = Pool::new();
        executable(
            &p.root().join("bin/mkdir"),
            r#"#!/bin/sh
if [ "$2" = "$HOME/.local/state/fleet/out" ]; then
    touch "$HOME/paused"
    exec /bin/sleep 15
fi
exec /bin/mkdir "$@""#,
        );
        let mut child = p
            .cmd(AGENT)
            .args(["stage", "1", "exclusive", env!("CARGO_PKG_VERSION")])
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(exclusive_payload().to_string().as_bytes())
            .unwrap();
        eventually(|| p.root().join("paused").exists().then_some(()));
        let state = p.root().join(".local/state/fleet");
        let lock = state.join("exclusive.lock");
        assert_eq!(fs::read_to_string(lock.join("job_id")).unwrap(), "fixture");
        if other_owner {
            fs::rename(&lock, state.join("expired")).unwrap();
            fs::create_dir(&lock).unwrap();
            fs::write(lock.join("job_id"), "another").unwrap();
            fs::write(lock.join("pending_ts"), "123").unwrap();
        }
        // SAFETY: this is our own paused agent. It has not been reaped yet.
        assert_eq!(unsafe { libc::kill(child.id() as i32, signal) }, 0);
        let reply = child.wait_with_output().unwrap();
        assert_eq!(reply.status.code(), Some(128 + signal), "{reply:?}");
        assert!(!String::from_utf8_lossy(&reply.stderr).contains("__FLEET__ STAGED"));
        assert!(!state.join("admit.lock").exists());
        assert!(!state.join("jobs/fixture.starting").exists());
        assert_eq!(lock.exists(), other_owner);
        if other_owner {
            assert_eq!(fs::read_to_string(lock.join("job_id")).unwrap(), "another");
            assert_eq!(fs::read_to_string(lock.join("pending_ts")).unwrap(), "123");
        }
    }
}

#[test]
fn exclusive_stage_rejects_mismatched_versions_and_incompatible_envelopes() {
    let p = Pool::new();
    let run = |version: &str, payload: &Value| {
        let mut child = p
            .cmd(AGENT)
            .args(["stage", "1", "exclusive", version])
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let _ = child
            .stdin
            .take()
            .unwrap()
            .write_all(payload.to_string().as_bytes());
        let reply = child.wait_with_output().unwrap();
        assert_eq!(reply.status.code(), Some(1), "{reply:?}");
        assert!(!p.root().join(".local/state/fleet/exclusive.lock").exists());
        String::from_utf8(reply.stderr).unwrap()
    };
    let spec = exclusive_payload();
    assert!(run("0.0.1", &spec).contains("Incompatible exclusive stage version"));
    for (field, value) in [
        ("meta", json!({"id":"fixture","exclusive":false})),
        (
            "meta",
            json!({"id":"fixture","exclusive":true,"locks":["db"]}),
        ),
        ("force", json!(true)),
        ("capture_excludes", json!(["target"])),
    ] {
        let mut invalid = spec.clone();
        invalid[field] = value;
        assert!(
            run(env!("CARGO_PKG_VERSION"), &invalid).contains("Invalid exclusive stage request")
        );
    }
}
