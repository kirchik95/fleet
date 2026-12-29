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
fn ignored_cargo_lock_is_not_a_cache_input_until_tracked() {
    let r = SyncRepo::new();
    let p = &r.pool;
    p.fixed_worker_metrics();
    fs::write(r.repo.join(".git/info/exclude"), "Cargo.lock\n").unwrap();
    fs::write(r.repo.join("Cargo.lock"), "ignored").unwrap();
    let predict = || {
        p.ok(&[
            "predict",
            "--sync",
            "repo",
            "--isolated",
            "--cache",
            "--",
            "true",
        ])
    };
    let ignored = predict();
    let worker = &ignored["forecast"]["workers"][0];
    assert_eq!(worker["host"], "w1", "{ignored}");
    assert!(worker["cache_state"].is_null(), "{ignored}");
    r.git(&["add", "-f", "Cargo.lock"]);
    r.git(&["commit", "-qm", "tracked lockfile"]);
    let tracked = predict();
    assert_eq!(
        tracked["forecast"]["workers"][0]["cache_state"]["cargo"], "missing",
        "{tracked}"
    );
}

#[test]
fn image_cache_matches_synced_inputs_despite_ignored_files() {
    let r = SyncRepo::new();
    let p = &r.pool;
    p.fixed_worker_metrics();
    p.catalog(json!([{"name":"w1", "ssh":"w1", "capabilities":["docker"]}]));
    p.fake_docker();
    fs::create_dir(r.repo.join("lib")).unwrap();
    for (name, body) in [
        ("Dockerfile", "FROM scratch\n"),
        ("Gemfile", "original"),
        ("lib/a.rb", "a"),
        ("lib/keep me.dev", "tracked despite ignore"),
        ("lib/.env", "excluded by sync"),
        (".gitignore", "lib/*.dev\n"),
        (
            ".fleet.json",
            r#"{"images":[{"name":"ci","inputs":["Gemfile","lib"]}]}"#,
        ),
    ] {
        fs::write(r.repo.join(name), body).unwrap();
    }
    r.git(&["add", "-f", "."]);
    r.git(&["commit", "-qm", "image inputs"]);
    fs::write(r.repo.join("lib/temp.dev"), "ignored").unwrap();
    assert!(r.git(&["status", "--porcelain"]).is_empty());
    let args = [
        "--sync",
        "repo",
        "--isolated",
        "--",
        "test ! -e lib/temp.dev && test ! -e lib/.env && test -f 'lib/keep me.dev' && sleep 1",
    ];
    let predict = || p.ok(&[&["predict"][..], &args].concat())["forecast"]["workers"][0].clone();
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
        let done = p.ok(&["wait", "w1", id]);
        assert_eq!(done["exit_code"], 0, "{done}");
    };
    assert_eq!(predict()["cache_state"]["images"], "missing");
    run();
    assert_eq!(predict()["cache_state"]["images"], "present");
    let shared = p.ok(&["predict", "--sync", "repo", "--", "true"]);
    assert_eq!(
        shared["forecast"]["workers"][0]["cache_state"]["images"], "present",
        "{shared}"
    );
    run();
    run();
    assert!(
        predict()["estimate"].is_null(),
        "the cold build must not count as a warm run"
    );
    fs::remove_file(r.repo.join("lib/temp.dev")).unwrap();
    run();
    let warm = predict();
    assert_eq!(warm["cache_state"]["images"], "present", "{warm}");
    assert_eq!(warm["estimate"]["samples"], 3, "{warm}");
    assert_eq!(
        fs::read_to_string(p.worker().join("builds"))
            .unwrap()
            .lines()
            .count(),
        1
    );
}

#[test]
fn cache_observation_is_unknown_when_head_changes_during_selection() {
    check_image_change_during_selection(false);
}

#[test]
fn cache_observation_is_unknown_when_dockerfile_is_restored_at_same_head() {
    check_image_change_during_selection(true);
}

fn check_image_change_during_selection(restore: bool) {
    use fleet_core::monitor::daemon::statistics::CacheSignal;
    let r = SyncRepo::new();
    let p = &r.pool;
    p.fixed_worker_metrics();
    p.catalog(json!([{"name":"w1", "ssh":"w1", "capabilities":["docker"]}]));
    p.fake_docker();
    fs::create_dir(r.repo.join("lib")).unwrap();
    for (name, body) in [
        ("Dockerfile", "FROM scratch\n"),
        ("Gemfile", "original"),
        ("lib/a.rb", "a"),
        (
            ".fleet.json",
            r#"{"cache":true,"images":[{"name":"ci","inputs":["Gemfile","lib"]}]}"#,
        ),
    ] {
        fs::write(r.repo.join(name), body).unwrap();
    }
    r.git(&["add", "."]);
    r.git(&["commit", "-qm", "image inputs"]);
    let head = r.git(&["rev-parse", "HEAD"]);
    // The first worker probe runs after the local stamps were calculated,
    // but before Fleet enumerates the files for the actual sync.
    let (change, command) = if restore {
        fs::write(r.repo.join("Dockerfile"), "FROM scratch\n# uncommitted\n").unwrap();
        assert_eq!(r.git(&["status", "--porcelain"]), b" M Dockerfile\n");
        (
            r#"git -C "$repo" restore -- Dockerfile || exit 1"#,
            "grep -qx 'FROM scratch' Dockerfile && ! grep -q uncommitted Dockerfile",
        )
    } else {
        (
            r#"if [ ! -f "$repo/Cargo.lock" ]; then
      printf '# updated\n' >> "$repo/Dockerfile"
      touch "$repo/Cargo.lock"
      git -C "$repo" add -f Cargo.lock Dockerfile || exit 1
      git -C "$repo" -c user.name=Test -c user.email=test@example.invalid commit -qm updated || exit 1
    fi"#,
            "test -f Cargo.lock && grep -q updated Dockerfile",
        )
    };
    let ssh = p.root().join("ssh");
    let script = fs::read_to_string(&ssh).unwrap().replace(
        "probe=$(",
        &format!("repo=\"$FLEET_FAKE_ROOT/../repo\"\n{change}\nprobe=$("),
    );
    executable(&ssh, &script);
    let bin = p.worker().join(".local/share/mise/shims");
    executable(&bin.join("cargo"), "#!/bin/sh\nexit 0\n");
    let job = p.ok(&[
        "--rsync-bin",
        r.rsync.to_str().unwrap(),
        "run",
        "--host",
        "auto",
        "--sync",
        "repo",
        "--isolated",
        "--no-rex",
        "--",
        command,
    ]);
    assert_eq!(job["exit_code"], 0, "{job}");
    assert!(r.git(&["status", "--porcelain"]).is_empty());
    assert_eq!(r.git(&["rev-parse", "HEAD"]) == head, restore);
    let path = fs::read_dir(p.root().join("state/daemon"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|path| path.extension().is_some_and(|ext| ext == "sqlite3"))
        .unwrap();
    let db = rusqlite::Connection::open(path).unwrap();
    let (state, absent): (u8, bool) = db.query_row(
        "SELECT state,estimate IS NULL FROM forecast_cache JOIN job_forecasts USING(worker,id,at) WHERE id=?",
        [job["job_id"].as_str().unwrap()], |row| Ok((row.get(0)?, row.get(1)?)),
    ).unwrap();
    assert_eq!(state >> 2, CacheSignal::Unknown as u8);
    if !restore {
        assert_eq!(state & 3, CacheSignal::Unknown as u8);
    }
    assert!(absent);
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
