use super::*;
use fleet_core::{
    HistoryJob,
    monitor::{
        daemon::{
            Endpoint,
            statistics::{Launch, Outcome},
        },
        timestamp,
    },
    settings::templates::{TaskTemplate, save},
};

const CMD: &str = "touch private-command";

fn public_output(p: &Pool, output: &Output) {
    for bytes in [&output.stdout, &output.stderr] {
        let text = String::from_utf8_lossy(bytes);
        assert!(
            !text.contains("private") && !text.contains(p.root().to_str().unwrap()),
            "{text}"
        );
    }
}

#[test]
fn predict_respects_profile_and_access_before_the_only_probe_and_never_copies() {
    let p = Pool::new();
    p.fixed_worker_metrics();
    let ssh = p.root().join("ssh");
    let script = fs::read_to_string(&ssh).unwrap().replace(
        "host=\"$1\"",
        "host=\"$1\"\necho \"$host\" >> \"$FLEET_FAKE_ROOT/contacts\"",
    );
    executable(&ssh, &script);
    executable(
        &p.root().join("bin/rsync"),
        "#!/bin/sh\ntouch \"$HOME/copied\"\nexit 99\n",
    );
    let source = p.root().join("private-repo");
    fs::create_dir(&source).unwrap();
    fs::write(
        source.join(".fleet.json"),
        json!({
            "need":["private-toolchain"], "env":{"PRIVATE_KEY":"private-value"},
            "setup":"touch private-setup", "timout":10, "locks":["private-db"]
        })
        .to_string(),
    )
    .unwrap();
    p.catalog(json!([
        {"name":"w1", "ssh":"private-denied", "allowed_projects":[],
            "capabilities":["private-toolchain","group:home"]},
        {"name":"w2", "ssh":"w2", "allowed_projects":[source],
            "capabilities":["private-toolchain","group:spare"]},
        {"name":"w3", "ssh":"private-missing", "capabilities":["group:home"]}
    ]));
    let output = p.raw(
        &[
            "predict",
            "--host",
            "auto",
            "--sync",
            "private-repo",
            "--isolated",
            "--group",
            "home",
            "--fallback-group",
            "spare",
            "--lock",
            "other",
            "--label",
            "private-task",
            "--bg",
            "--json",
            "--",
            CMD,
        ],
        0,
    );
    public_output(&p, &output);
    assert!(output.stderr.is_empty());
    let data: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(data["ok"], true);
    assert_eq!(data["host"], "w2");
    assert_eq!(data.as_object().unwrap().len(), 4);
    assert!(data.get("forecast").is_some());
    let rows = data["pick_details"]["candidates"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert!(rows.contains(&json!({"host":"w1","outcome":{"rejected":"project"}})));
    assert!(rows.contains(&json!({"host":"w3","outcome":"missing_requirements"})));
    assert_eq!(
        fs::read_to_string(p.root().join("workers/contacts")).unwrap(),
        "w2\n"
    );
    assert!(!p.root().join("copied").exists());
    assert!(!p.root().join("state").exists());
    for name in ["w1", "w2"] {
        let worker = p.root().join("workers").join(name);
        assert!(!worker.join("private-command").exists());
        assert!(!worker.join("private-setup").exists());
        assert!(!worker.join("fleet-work").exists());
        assert!(!worker.join(".local/state/fleet/jobs").exists());
    }
}

#[test]
fn predict_rejects_launch_modes_and_validates_the_merged_template() {
    let p = Pool::new();
    p.fixed_worker_metrics();
    let task = TaskTemplate {
        name: "private-template".into(),
        host: "w2".into(),
        group: Some("home".into()),
        cwd: String::new(),
        sync_local_dir: None,
        locks: vec!["private-db".into()],
        exclusive: false,
        bg: false,
        command: Some(CMD.into()),
    };
    save(&p.root().join("hosts.json"), &[], &[task]).unwrap();
    let start = &["--json", "predict"][..];
    for flags in [
        &["--template", "private-template"][..],
        &["--host", "w1"],
        &["--join"],
        &["--host", "auto", "--template", "private-template", "--join"],
        &["--queue", "--priority", "high"],
        &["--wait-lock", "60"],
        &["--force"],
        &["--prefer-measured"],
        &["--tail", "4"],
        &["--pull"],
        &["--dry-run=false"],
        &["--lock", "private-db", "--exclusive"],
        &["--sync", "private-missing"],
        &["--min-ram-gb", "private-invalid"],
    ] {
        let result = p.raw(&[start, flags, &["--", CMD]].concat(), 2);
        public_output(&p, &result);
        assert_eq!(
            serde_json::from_slice::<Value>(&result.stdout).unwrap()["ok"],
            false
        );
    }
    let omitted = p.raw(&["predict", "--template", "private-template"], 2);
    public_output(&p, &omitted);
    public_output(&p, &p.raw(&["predict", CMD], 2));
    assert!(!p.root().join("state").exists());
    let override_host = [
        "predict",
        "--template",
        "private-template",
        "--host",
        "auto",
        "--fallback-group",
        "spare",
        "--",
        CMD,
        "--join",
        "--host",
        "w2",
    ];
    p.catalog(json!([
        {"name":"w1", "capabilities":["group:home"]},
        {"name":"w2", "capabilities":["group:other"]}
    ]));
    let reply = p.ok(&override_host);
    assert_eq!(reply["host"], "w1");
    assert!(!reply.to_string().contains("private"));
    let denied = p.get(&["predict", "--need", "private-capability", "--", CMD], 1);
    assert_eq!(denied["ok"], false);
    assert_eq!(
        denied["pick_details"]["candidates"][0]["outcome"],
        "missing_requirements"
    );
    assert!(!denied.to_string().contains("private"));
    assert!(!p.worker().join("private-command").exists());
    assert!(!p.root().join("state").exists());
}

#[test]
fn prediction_errors_do_not_quote_paths_ssh_or_project_values() {
    let p = Pool::new();
    p.catalog(json!([{"name":"w1","ssh":"private-user@internal.example"}]));
    let args = ["predict", "--project", "private-app", "--", CMD];
    for prefix in [&["--json"][..], &[]] {
        let out = p.raw(&[prefix, &args].concat(), 1);
        public_output(&p, &out);
    }
    fs::write(
        p.root().join(".fleet.json"),
        r#"{"env":{"private-invalid":"private-value"}}"#,
    )
    .unwrap();
    public_output(&p, &p.raw(&args, 2));
    assert!(!p.root().join("state").exists());
}

fn history(p: &Pool, now: i64, comparable: bool) {
    let catalog = p.root().join("hosts.json");
    let endpoint = Endpoint::new(&p.root().join("state"), &catalog, &p.root().join("ssh"));
    for host in fleet_core::load_host_configs_from(&catalog).unwrap() {
        let seconds = if host.name == "w1" { 50 } else { 24 };
        let dir = p
            .root()
            .join("workers")
            .join(&host.name)
            .join(".local/state/fleet");
        fs::create_dir_all(&dir).unwrap();
        let mut history = String::new();
        for i in [3, 2, 1] {
            let end = now - 100 * i;
            let mut row = json!({
                "id":format!("old-{i}"), "host":host.name, "cmd":CMD,
                "project":"private-app", "branch":"main", "worktree":"", "cwd":"",
                "exclusive":false, "exit_code":0, "started_at":end-seconds,
                "finished_at":end, "duration_s":seconds
            });
            if comparable {
                row["comparison_settings"] = json!({"cache":false,"source":"worker","keep":false});
            } else {
                let job: HistoryJob = serde_json::from_value(row.clone()).unwrap();
                let launch = Launch {
                    select: Duration::from_millis(100),
                    submit: Some(Duration::from_millis(50)),
                    ..Default::default()
                };
                endpoint
                    .record_launch(
                        Some(&host),
                        Some(&job.id),
                        "user",
                        Outcome::Accepted,
                        &launch,
                    )
                    .unwrap();
                endpoint.record_result(&host, &job, None).unwrap();
            }
            history.push_str(&row.to_string());
            history.push('\n');
        }
        fs::write(dir.join("history.jsonl"), history).unwrap();
    }
}

#[test]
fn predict_keeps_auto_and_needs_matching_metadata_to_recommend_a_faster_worker() {
    let p = Pool::new();
    p.fixed_worker_metrics();
    p.catalog(json!([{"name":"w1","primary":true},{"name":"w2"}]));
    let args = &["--project", "private-app", "--branch", "main", "--", CMD][..];
    let predict = [&["predict"][..], args].concat();
    let now = timestamp();
    history(&p, now, false);
    let db = fs::read_dir(p.root().join("state/daemon"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|f| f.extension().is_some_and(|ext| ext == "sqlite3"))
        .unwrap();
    let before = fs::read(&db).unwrap();
    let legacy = p.ok(&predict);
    assert_eq!(legacy["host"], "w1");
    assert!(legacy["forecast"]["recommended"].is_null());
    let text = p.raw(&predict, 0);
    public_output(&p, &text);
    assert!(
        String::from_utf8(text.stdout)
            .unwrap()
            .contains("No comparable run times")
    );

    history(&p, now, true);
    let result = p.ok(&predict);
    assert!(!result.to_string().contains("private"));
    assert_eq!(result["host"], "w1");
    let forecast = &result["forecast"];
    assert_eq!(forecast["recommended"], "w2", "{result}");
    assert_eq!(forecast["savings_ms"], 26_000);
    let workers = forecast["workers"].as_array().unwrap();
    assert_eq!(workers.len(), 2);
    for row in workers {
        let expected = if row["host"] == "w1" { 50_150 } else { 24_150 };
        assert_eq!(row["estimate"]["samples"], 3);
        assert_eq!(row["estimate"]["total_ms"], expected);
        assert!(row.get("statistics_unavailable").is_none());
    }
    let text = p.raw(&predict, 0);
    public_output(&p, &text);
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.contains("Auto would choose w1") && text.contains("w2 could save 26.0 s"));
    assert_eq!(fs::read(&db).unwrap(), before);
    let dry = p.ok(&[&["run", "--dry-run"][..], args].concat());
    for field in ["host", "forecast", "pick_details"] {
        assert_eq!(result[field], dry[field], "{field}");
    }
}

#[test]
fn unreadable_local_statistics_do_not_change_auto_or_leak_details() {
    let p = Pool::new();
    p.fixed_worker_metrics();
    p.catalog(json!([{"name":"w1","primary":true},{"name":"w2"}]));
    let args = &["--project", "private-app", "--branch", "main", "--", CMD][..];
    let predict = [&["predict"][..], args].concat();
    let empty = p.ok(&predict);
    for row in empty["forecast"]["workers"].as_array().unwrap() {
        assert!(row["estimate"].is_null() && row.get("statistics_unavailable").is_none());
    }
    history(&p, timestamp(), false);
    let db = fs::read_dir(p.root().join("state/daemon"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|f| f.extension().is_some_and(|ext| ext == "sqlite3"))
        .unwrap();
    // This fixture owns the database. A damaged header makes the read error
    // deterministic without a race between a lock holder and a child process.
    // On Linux the log can hold every record of a small store. Leave nothing readable.
    let _ = fs::remove_file(db.with_extension("sqlite3-wal"));
    fs::write(&db, "private-invalid-header".repeat(20)).unwrap();
    let report = p.ok(&predict);
    assert_eq!(report["host"], empty["host"]);
    assert!(report["forecast"]["recommended"].is_null());
    assert!(!report.to_string().contains("private"));
    let workers = report["forecast"]["workers"].as_array().unwrap();
    assert_eq!(workers.len(), 2);
    for row in workers {
        assert_eq!(
            *row,
            json!({"host":row["host"],"estimate":null,"statistics_unavailable":true})
        );
    }
    let out = p.raw(&predict, 0);
    public_output(&p, &out);
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(text.matches("local statistics unavailable").count(), 2);
    assert!(!text.contains("insufficient history") && !text.contains("No comparable"));
    let dry = p.ok(&[&["run", "--dry-run"][..], args].concat());
    assert_eq!(dry["forecast"], report["forecast"]);
    assert_eq!(dry["host"], report["host"]);
}
