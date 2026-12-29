use super::*;

#[test]
fn named_isolated_cargo_runs_teach_only_the_observed_cache_state() {
    let r = SyncRepo::new();
    let p = &r.pool;
    p.fixed_worker_metrics();
    fs::write(r.repo.join("Cargo.lock"), "").unwrap();
    r.git(&["add", "Cargo.lock"]);
    r.git(&["commit", "-qm", "cargo"]);
    // No installation of Cargo is needed. Leave the leased directories empty.
    let bin = p.worker().join(".local/share/mise/shims");
    fs::create_dir_all(&bin).unwrap();
    executable(&bin.join("cargo"), "#!/bin/sh\nexit 0\n");
    let args = [
        "--project",
        "test-cache",
        "--sync",
        "repo",
        "--isolated",
        "--cache",
        "--",
        "sleep 1 # private-command",
    ];
    let predict = || p.ok(&[&["predict"][..], &args].concat());
    let run = || {
        let reply = p.ok(&[
            &[
                "--rsync-bin",
                r.rsync.to_str().unwrap(),
                "run",
                "--host",
                "w1",
                "--no-rex",
                "--bg",
            ][..],
            &args,
        ]
        .concat());
        let id = reply["job_id"].as_str().unwrap();
        p.ok(&["wait", "w1", id]);
        id.to_owned()
    };
    let cache = p.worker().join("fleet-cache/cargo-target/test-cache");
    let first = predict();
    assert_eq!(
        first["forecast"]["workers"][0]["cache_state"],
        json!({"cargo":"missing","images":"not_applicable"})
    );
    assert!(!cache.exists());
    assert!(!first.to_string().contains("private-command"));
    for _ in 0..3 {
        run();
    }
    let cold = predict();
    let estimate = &cold["forecast"]["workers"][0]["estimate"];
    assert_eq!(estimate["samples"], 3, "{cold}");
    let occupied = cache.join(format!("build-test.lease-{}", std::process::id()));
    fs::create_dir_all(cache.join("build-test/debug/deps")).unwrap();
    fs::write(&occupied, "").unwrap();
    assert_eq!(
        predict()["forecast"]["workers"][0]["cache_state"]["cargo"],
        "missing"
    );
    let free = cache.join("build-test.lease-2147483647");
    fs::rename(&occupied, &free).unwrap();
    let warm = predict();
    assert_eq!(warm["host"], cold["host"]);
    let worker = &warm["forecast"]["workers"][0];
    assert_eq!(worker["cache_state"]["cargo"], "present");
    assert!(worker["estimate"].is_null());
    assert!(free.exists());
    fs::remove_file(free).unwrap();
    let id = run();
    let result = p.ok(&["stats", "w1", "--job", &id]);
    assert_eq!(
        result["forecast_result"]["estimate"]["total_ms"], estimate["total_ms"],
        "{result}"
    );
}

#[test]
fn profile_image_stamps_are_observed_during_the_single_selection_probe() {
    use sha2::{Digest, Sha256};
    let r = SyncRepo::new();
    let p = &r.pool;
    p.fixed_worker_metrics();
    p.catalog(json!([{"name":"w1", "ssh":"w1", "capabilities":["docker"]}]));
    let ssh = p.root().join("ssh");
    let script = fs::read_to_string(&ssh).unwrap().replace(
        "host=\"$1\"",
        "host=\"$1\"\necho probe >> \"$FLEET_FAKE_ROOT/contacts\"",
    );
    executable(&ssh, &script);
    let body = b"FROM scratch\n";
    fs::write(r.repo.join("Dockerfile"), body).unwrap();
    fs::write(
        r.repo.join(".fleet.json"),
        r#"{"images":[{"name":"private-image"}]}"#,
    )
    .unwrap();
    r.git(&["add", "Dockerfile", ".fleet.json"]);
    r.git(&["commit", "-qm", "images"]);
    let predict = || p.ok(&["predict", "--sync", "repo", "--isolated", "--", "true"]);
    let missing = predict();
    assert_eq!(
        missing["forecast"]["workers"][0]["cache_state"],
        json!({"cargo":"not_applicable","images":"missing"})
    );
    let stamps = p.state().join("images");
    fs::create_dir_all(&stamps).unwrap();
    let hex = |body: &[u8]| -> String {
        Sha256::digest(body)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    };
    let sha = hex(body);
    let hash = hex(format!("x86_64\nDockerfile\n{sha}  -\n").as_bytes());
    fs::write(
        stamps.join(format!("private-image_fleet-{}", &hash[..16])),
        "",
    )
    .unwrap();
    let ready = predict();
    assert_eq!(
        ready["forecast"]["workers"][0]["cache_state"]["images"], "present",
        "{ready}"
    );
    assert!(!ready.to_string().contains("private-image"));
    assert_eq!(
        fs::read_to_string(p.root().join("workers/contacts"))
            .unwrap()
            .lines()
            .count(),
        2
    );
}

#[test]
fn archived_images_learn_by_revision_without_using_worktree_stamps() {
    let r = SyncRepo::new();
    let p = &r.pool;
    p.fixed_worker_metrics();
    p.catalog(json!([{"name":"w1", "ssh":"w1", "capabilities":["docker"]}]));
    p.fake_docker();
    fs::create_dir(r.repo.join("lib")).unwrap();
    fs::write(r.repo.join("Dockerfile"), "FROM scratch\n").unwrap();
    fs::write(r.repo.join("Gemfile"), "original").unwrap();
    fs::write(r.repo.join("lib/a.rb"), "a").unwrap();
    fs::write(
        r.repo.join(".fleet.json"),
        r#"{"images":[{"name":"ci","inputs":["Gemfile","lib"]}]}"#,
    )
    .unwrap();
    r.git(&["add", "."]);
    r.git(&["commit", "-qm", "image inputs"]);
    let args = ["--sync", "repo", "--ref", "HEAD", "--", "sleep 1"];
    let predict = || p.ok(&[&["predict"][..], &args].concat());
    let run = || {
        let reply = p.ok(&[
            &[
                "--rsync-bin",
                r.rsync.to_str().unwrap(),
                "run",
                "--host",
                "w1",
                "--no-rex",
                "--bg",
            ][..],
            &args,
        ]
        .concat());
        let id = reply["job_id"].as_str().unwrap();
        p.ok(&["wait", "w1", id]);
        id.to_owned()
    };
    for _ in 0..3 {
        run();
    }
    // The local image inputs no longer describe the committed revision.
    fs::write(r.repo.join("Gemfile"), "uncommitted").unwrap();
    let report = predict();
    let worker = &report["forecast"]["workers"][0];
    assert_eq!(report["host"], "w1", "{report}");
    assert!(worker["cache_state"].is_null(), "{report}");
    assert_eq!(worker["estimate"]["samples"], 3, "{report}");
    let id = run();
    let result = p.ok(&["stats", "w1", "--job", &id]);
    let saved = &result["forecast_result"]["estimate"];
    assert_eq!(saved["samples"], 3, "{result}");
    assert_eq!(
        saved["total_ms"], worker["estimate"]["total_ms"],
        "{result}"
    );
    assert_eq!(
        fs::read_to_string(p.worker().join("builds"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    r.git(&["commit", "-qam", "change the committed input"]);
    assert!(predict()["forecast"]["workers"][0]["estimate"].is_null());
}

// Drop the worker history before predicting. Only the local, command-free
// index can associate these completed jobs with this request.
#[test]
fn accepted_launches_teach_a_local_estimate_without_picking_a_different_host() {
    let p = Pool::new();
    p.fixed_worker_metrics();
    let command = "sleep 1 # forecast_probe_42";
    let common = ["--project", "shop", "--branch", "main"];
    let launch = || {
        let reply = p.ok(&[
            &["run", "--host", "w1", "--bg", "--no-rex"][..],
            &common,
            &["--", command],
        ]
        .concat());
        let id = reply["job_id"].as_str().unwrap();
        p.ok(&["wait", "w1", id]);
    };
    let predict = |cmd: &str| p.ok(&[&["predict"][..], &common, &["--", cmd]].concat());
    for _ in 0..3 {
        launch();
    }
    fs::write(p.state().join("history.jsonl"), "").unwrap();
    let report = predict(command);
    assert_eq!(report["host"], "w1", "{report}");
    let row = &report["forecast"]["workers"][0];
    assert_eq!(row["host"], "w1", "{report}");
    assert_eq!(row["estimate"]["samples"], 3, "{report}");
    assert!(row["estimate"]["sync_ms"].is_null());
    assert!(row["estimate"]["total_ms"].as_u64().unwrap() >= 1000);
    assert!(!report.to_string().contains("forecast_probe_42"));
    assert!(predict("sleep 2")["forecast"]["workers"][0]["estimate"].is_null());
    // Repeated previews do not become attempts or measurements.
    assert_eq!(p.ok(&["stats", "w1"])["analytics"]["accepted"], 3);
}
