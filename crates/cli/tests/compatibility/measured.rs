use super::*;

const CMD: &str = "true # private-argument";

fn setup(p: &Pool) {
    p.fixed_worker_metrics();
    p.catalog(json!([
        {"name":"w1", "ssh":"w1", "primary":true, "capabilities":["group:first"]},
        {"name":"w2", "ssh":"w2", "capabilities":["group:second"]}
    ]));
}

fn write_history(p: &Pool, worker: &str, seconds: i64, cmd: &str) {
    write_rows(
        p,
        worker,
        seconds,
        cmd,
        &json!({
            "comparison_settings":{"cache":false, "source":"worker", "keep":false}
        }),
    );
}

fn write_rows(p: &Pool, worker: &str, seconds: i64, cmd: &str, extra: &Value) {
    let state = p
        .root()
        .join("workers")
        .join(worker)
        .join(".local/state/fleet");
    fs::create_dir_all(&state).unwrap();
    let now = fleet_core::monitor::timestamp();
    let mut history = String::new();
    for i in [3, 2, 1] {
        let end = now - 100 * i;
        let mut row = json!({
            "project":"shop", "branch":"main", "worktree":"", "cwd":"", "cmd":cmd,
            "exclusive":false, "id":format!("old-{i}"), "started_at":end-seconds,
            "finished_at":end, "duration_s":seconds, "exit_code":0
        });
        row.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        history.push_str(&row.to_string());
        history.push('\n');
    }
    fs::write(state.join("history.jsonl"), history).unwrap();
}

fn run(p: &Pool, options: &[&str], cmd: &str) -> Value {
    let mut args = vec!["run", "--project", "shop", "--branch", "main", "--no-rex"];
    args.extend_from_slice(options);
    args.extend(["--", cmd]);
    p.ok(&args)
}

#[test]
fn opt_in_agrees_across_preview_foreground_and_background_without_an_agent() {
    for mode in ["--bg", "--quiet"] {
        let p = Pool::new();
        setup(&p);
        write_history(&p, "w1", 50, CMD);
        write_history(&p, "w2", 24, CMD);
        let ordinary = run(&p, &["--dry-run"], CMD);
        assert_eq!(ordinary["host"], "w1");
        assert_eq!(
            ordinary["pick_details"]["candidates"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert!(ordinary["pick_details"].get("measured").is_none());
        // Worker history alone cannot supply client-side timing measurements.
        // It must neither replace the standard selection nor leak task metadata.
        assert_eq!(
            ordinary["forecast"],
            json!({
                "workers":[{"host":"w1","estimate":null},{"host":"w2","estimate":null}],
                "recommended":null,"savings_ms":null
            })
        );
        assert!(
            !ordinary["pick_reason"]
                .as_str()
                .unwrap()
                .contains("measured")
        );
        let preview = run(
            &p,
            &["--host", "auto", "--prefer-measured", "--dry-run"],
            CMD,
        );
        assert_eq!(preview["host"], "w2", "{preview}");
        let details = &preview["pick_details"];
        assert_eq!(
            details["measured"],
            json!({"faster": {
                "standard_host": "w1", "standard_s": 50, "selected_s": 24
            }})
        );
        assert!(!details.to_string().contains("private-argument"));
        let reason = preview["pick_reason"].as_str().unwrap();
        assert!(reason.contains("measured=median 24s vs 50s"));
        assert!(!reason.contains("private-argument"));
        assert!(!reason.contains("shop"));
        let launch = run(&p, &["--prefer-measured", mode], CMD);
        assert_eq!(launch["host"], preview["host"], "{launch}");
        assert_eq!(launch["pick_reason"], reason);
        assert_eq!(launch["measured"], details["measured"]);
        assert!(launch.get("pick_details").is_none());
        assert!(launch.get("forecast").is_none());
        if mode == "--bg" {
            p.ok(&["wait", "w2", launch["job_id"].as_str().unwrap()]);
        } else {
            assert_eq!(launch["exit_code"], 0);
        }
    }
}

#[test]
fn sparse_wrong_or_truncated_history_never_changes_the_standard_pick() {
    let p = Pool::new();
    setup(&p);
    let preview = |extra: &[&str], cmd: &str| {
        let options = [&["--prefer-measured", "--dry-run"][..], extra].concat();
        let data = run(&p, &options, cmd);
        assert_eq!(data["host"], "w1", "{data}");
        data
    };
    write_history(&p, "w2", 24, CMD);
    let no_base = preview(&[], CMD);
    assert_eq!(no_base["pick_details"]["measured"], "standard");
    assert!(
        no_base["pick_reason"]
            .as_str()
            .unwrap()
            .contains("measured=standard pick")
    );
    write_history(&p, "w1", 50, CMD);
    preview(&["--cache"], CMD);
    preview(&["--cwd", "other"], CMD);
    preview(&[], "true # another-argument");
    preview(&["--group", "first", "--fallback-group", "second"], CMD);
    assert_eq!(preview(&["--host", "w1"], CMD)["pick_reason"], "explicit");
    // Legacy rows cannot prove which cache or profile settings applied.
    write_rows(&p, "w2", 24, CMD, &json!({}));
    preview(&[], CMD);
    let prefix = "ю".repeat(300);
    write_history(&p, "w1", 50, &prefix);
    write_history(&p, "w2", 24, &prefix);
    preview(&[], &prefix);
    preview(&[], &format!("{prefix}x"));
}

#[test]
fn automatic_dry_run_explains_exclusions_without_starting_or_copying_a_job() {
    let p = Pool::new();
    setup(&p);
    let never = "touch private-argument";
    let result = run(
        &p,
        &["--dry-run", "--group", "first", "--queue", "--bg"],
        never,
    );
    assert_eq!(result["host"], "w1");
    let rows = &result["pick_details"]["candidates"];
    assert_eq!(rows[0]["host"], "w1");
    assert!(rows[0]["outcome"]["eligible"]["score"].is_number());
    assert_eq!(
        rows[1],
        json!({"host":"w2","outcome":{"rejected":"outside_group"}})
    );
    assert!(!p.worker().join("private-argument").exists());
    assert!(result.get("queue_id").is_none());
    let rejected = p.get(
        &[
            "run",
            "--dry-run",
            "--need",
            "private-requirement",
            "--",
            never,
        ],
        1,
    );
    assert_eq!(rejected["stage"], "select");
    assert_eq!(rejected["dry_run"], true);
    let details = &rejected["pick_details"];
    assert_eq!(details["candidates"][0]["outcome"], "missing_requirements");
    assert_eq!(details["candidates"][1]["outcome"], "missing_requirements");
    assert!(!details.to_string().contains("private"));
}

#[test]
fn cache_and_cpu_hints_can_match_but_custom_environment_disables_measurements() {
    let p = Pool::new();
    setup(&p);
    let profile = p.root().join(".fleet.json");
    fs::write(&profile, r#"{"cache":true,"cpus":3}"#).unwrap();
    // Pinned, ordinary runs also provide evidence without an agent upgrade.
    run(&p, &["--host", "w1"], CMD);
    let status = p.ok(&["status", "w1", "--history", "1", "--no-rex"]);
    let settings = &status["hosts"][0]["history"][0]["comparison_settings"];
    assert_eq!(
        *settings,
        json!({"cache":true,"source":"worker","keep":false})
    );
    let extra = json!({"comparison_settings":settings,"cpus":3});
    write_rows(&p, "w1", 50, CMD, &extra);
    write_rows(&p, "w2", 24, CMD, &extra);
    let preview = || run(&p, &["--prefer-measured", "--dry-run"], CMD);
    assert_eq!(preview()["host"], "w2");
    fs::write(
        &profile,
        r#"{"cache":true,"cpus":3,"env":{"TOKEN":"private-setting"}}"#,
    )
    .unwrap();
    let custom = preview();
    assert_eq!(custom["host"], "w1");
    assert!(custom.get("comparison_settings").is_none());
    assert!(!custom.to_string().contains("private-setting"));
}

#[test]
fn shared_copies_and_unverified_git_paths_do_not_produce_comparison_history() {
    let r = SyncRepo::new();
    let p = &r.pool;
    setup(p);
    let run_copy = |extra: &[&str]| {
        let out = p
            .cmd(CLI)
            .env("FLEET_RSYNC", &r.rsync)
            .args([
                "run", "--json", "--host", "w1", "--no-rex", "--sync", "repo",
            ])
            .args(extra)
            .args(["--", "true"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let data = serde_json::from_slice::<Value>(&out.stdout).unwrap();
        assert_eq!(data["dirty"], false, "{data}");
        assert_eq!(data["job"]["dirty"], false, "{data}");
        data["job"].get("comparison_settings").is_some()
    };
    assert!(!run_copy(&[]));
    assert!(run_copy(&["--isolated"]));
    r.git(&["update-index", "--assume-unchanged", "one/active"]);
    let file = r.repo.join("one/active");
    fs::write(&file, "hidden change").unwrap();
    assert!(!run_copy(&["--isolated"]));
    fs::remove_file(file).unwrap();
    assert!(!run_copy(&["--isolated"]));
}

#[test]
fn isolated_git_runs_match_the_source_folder_and_commit_even_after_copy_cleanup() {
    let r = SyncRepo::new();
    let p = &r.pool;
    setup(p);
    let preview = |cwd: &str, extra: &[&str]| {
        let out = p
            .cmd(CLI)
            .env("FLEET_RSYNC", &r.rsync)
            .args([
                "run",
                "--dry-run",
                "--json",
                "--prefer-measured",
                "--project",
                "shop",
                "--branch",
                "main",
                "--sync",
                "repo",
                "--isolated",
                "--cwd",
                cwd,
            ])
            .args(extra)
            .args(["--", CMD])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let reference = ["--ref", "HEAD"];
    let plan = preview("one", &reference);
    assert_eq!(plan["host"], "w1");
    let mut copy = json!({
        "cwd":plan["cwd"], "isolated_cwd_key":plan["isolated_cwd_key"],
        "commit":plan["commit"], "dirty":false, "comparison_settings":plan["comparison_settings"]
    });
    write_rows(p, "w1", 50, CMD, &copy);
    write_rows(p, "w2", 24, CMD, &copy);
    assert_eq!(preview("one", &reference)["host"], "w2");
    assert_eq!(preview("one", &[])["host"], "w1");
    assert_eq!(preview("two", &reference)["host"], "w1");
    copy["comparison_settings"]["source"] = json!("git");
    write_rows(p, "w1", 50, CMD, &copy);
    write_rows(p, "w2", 24, CMD, &copy);
    fs::write(r.repo.join(".env.local"), "excluded").unwrap();
    assert_eq!(preview("one", &[])["host"], "w2");
    fs::write(r.repo.join("one/active"), "change").unwrap();
    assert_eq!(preview("one", &[])["host"], "w1");
    copy["comparison_settings"]["source"] = json!("ref");
    write_rows(p, "w1", 50, CMD, &copy);
    write_rows(p, "w2", 24, CMD, &copy);
    assert_eq!(preview("one", &reference)["host"], "w2");
    r.git(&["commit", "-qam", "new inputs"]);
    let current = preview("one", &reference);
    assert_eq!(current["host"], "w1");
    // The branch advances during the probe. Selection must not pin the old
    // revision before the normal archive step, even when it would win.
    r.git(&["branch", "moving", "HEAD~1"]);
    let ssh = p.root().join("ssh");
    let script = fs::read_to_string(&ssh).unwrap().replace(
        "probe=$(",
        r#"if [ "$host" = w1 ]; then
            git -C "$FLEET_FAKE_ROOT/../repo" branch -f moving HEAD || exit 1
        fi
        probe=$("#,
    );
    executable(&ssh, &script);
    assert_eq!(
        preview("one", &["--ref", "moving"])["commit"],
        current["commit"]
    );
    p.catalog(json!([
        {"name":"w1", "ssh":"w1", "primary":true},
        {"name":"w2", "ssh":"w2", "allowed_projects":[]}
    ]));
    assert_eq!(preview("one", &["--ref", "HEAD~1"])["host"], "w1");
}

#[test]
fn forecast_choice_without_an_estimate_runs_but_cannot_create_a_pair() {
    let p = Pool::new();
    setup(&p);
    let command = "sleep 1 # different-command";
    let auto = run(&p, &["--host", "auto"], command);
    assert_eq!(auto["host"], "w1");
    let chosen = run(&p, &["--host", "w2", "--forecast-choice"], command);
    assert_eq!(chosen["host"], "w2");
    assert_eq!(chosen["exit_code"], 0);
    let timing = p.ok(&["stats", "w2", "--job", chosen["job_id"].as_str().unwrap()]);
    assert_eq!(timing["result"], "success");
    assert!(timing["forecast_result"].is_null());
    let stats = p.ok(&["stats"]);
    assert_eq!(stats["analytics"]["accepted"], 2);
    assert!(stats["analytics"]["pick_comparison"].is_null());
}

fn restore_forecast_choice(p: &Pool, command: &str) {
    use fleet_core::{monitor::timestamp, settings::drafts};
    let catalog = p.root().join("hosts.json");
    let mut draft = super::queue::draft("q-0101010101010101");
    draft.host = "w2".into();
    draft.forecast_choice = true;
    draft.expires_at = timestamp() as u64 + 120;
    drafts::insert(&catalog, draft).unwrap();
    let raw = fs::read(catalog.with_extension("queue-drafts.json")).unwrap();
    let saved = serde_json::from_slice::<Vec<Value>>(&raw).unwrap();
    let output = p
        .cmd(CLI)
        .env("FLEET_APP_QUEUE_PARENT", std::process::id().to_string())
        .env("FLEET_APP_QUEUE_ID", "q-0202020202020202")
        .env("FLEET_APP_QUEUE_RESTORE", saved[0].to_string())
        .args([
            "run",
            "--caller",
            "fleet-next",
            "--queue",
            "--host",
            "w2",
            "--forecast-choice",
            "--project",
            "shop",
            "--branch",
            "main",
            "--no-rex",
            "--json",
            "--",
            command,
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(drafts::load(&catalog).unwrap().is_empty());
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    let timing = p.ok(&["stats", "w2", "--job", reply["job_id"].as_str().unwrap()]);
    assert_eq!(
        timing["forecast_result"]["estimate"]["samples"], 3,
        "{timing}"
    );
    assert!(p.ok(&["stats"])["analytics"]["pick_comparison"].is_null());
}

#[test]
fn stats_pairs_only_ordinary_auto_and_explicit_recommendations() {
    let p = Pool::new();
    setup(&p);
    let command = "sleep 1 # private-pick-comparison";
    // An ordinary named launch can teach a forecast without marking a choice.
    for _ in 0..3 {
        run(&p, &["--host", "w2"], command);
    }
    let auto = run(&p, &["--host", "auto"], command);
    assert_eq!(auto["host"], "w1");
    assert!(p.ok(&["stats"])["analytics"]["pick_comparison"].is_null());
    // The re-entered command has a forecast, but the draft omitted the original.
    // Only the fresh choice below can form a pair with the ordinary Auto launch.
    restore_forecast_choice(&p, command);
    let recommended = run(&p, &["--host", "w2", "--forecast-choice"], command);
    assert_eq!(recommended["host"], "w2");
    let total = |job: &Value| {
        let timing = p.ok(&[
            "stats",
            job["host"].as_str().unwrap(),
            "--job",
            job["job_id"].as_str().unwrap(),
        ]);
        timing["duration_s"].as_i64().unwrap() * 1000
            + ["select_ms", "wait_ms", "submit_ms"]
                .iter()
                .map(|&name| timing[name].as_i64().unwrap())
                .sum::<i64>()
    };
    let delta = total(&auto) - total(&recommended);
    let report = p.ok(&["stats"]);
    assert_eq!(
        report["analytics"]["pick_comparison"],
        json!({
            "samples":1, "auto_faster":u64::from(delta < -1000),
            "recommended_faster":u64::from(delta > 1000), "median_delta_ms":delta
        })
    );
    assert_eq!(report["analytics"]["accepted"], 6);
    assert!(!report.to_string().contains("private-pick-comparison"));
    assert!(p.ok(&["stats", "w1"])["analytics"]["pick_comparison"].is_null());
    let text = String::from_utf8(p.raw(&["stats"], 0).stdout).unwrap();
    assert!(text.contains(&format!("Median Auto minus recommended {delta:+} ms")));
    let periods = p.ok(&["stats", "--compare", "--days", "1"]);
    assert_eq!(
        periods["current"]["analytics"]["pick_comparison"],
        report["analytics"]["pick_comparison"]
    );
    assert!(periods["previous"]["analytics"]["pick_comparison"].is_null());

    // These are real launches too. Their provenance cannot be inferred from
    // old automatic/named counters, even if --prefer-measured picks w1.
    run(&p, &["--host", "w2"], CMD);
    run(&p, &["--host", "auto", "--prefer-measured"], CMD);
    run(&p, &["--host", "auto", "--join"], CMD);
    let path = fs::read_dir(p.root().join("state/daemon"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "sqlite3"))
        .unwrap();
    let db = rusqlite::Connection::open(path).unwrap();
    let markers: u64 = db
        .query_row("SELECT count(*) FROM pick_markers", [], |r| r.get(0))
        .unwrap();
    assert_eq!(markers, 2);
}
