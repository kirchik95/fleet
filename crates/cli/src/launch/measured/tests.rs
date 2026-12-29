use super::*;
use serde_json::json;

#[test]
fn improvement_must_be_stable_material_and_non_overlapping() {
    let beats = |candidate, baseline| {
        Sample::stable(candidate)
            .unwrap()
            .beats(&Sample::stable(baseline).unwrap())
    };
    assert!(beats([20, 19, 21], [25, 24, 26]));
    assert!(!beats([20; 3], [24; 3])); // less than 5 seconds
    assert!(!beats([16; 3], [20; 3])); // 20%, but only 4 seconds
    assert!(!beats([81; 3], [101; 3])); // over 5 seconds, under 20%
    assert!(!beats([50; 3], [50; 3]));
    assert!(!beats([50; 3], [30; 3]));
    assert!(!beats([40, 35, 44], [44, 50, 56]));
    assert!(Sample::stable([40, 50, 60]).is_some());
    for times in [[39, 50, 50], [50, 50, 61], [0; 3]] {
        assert!(Sample::stable(times).is_none());
    }
}

#[test]
fn only_three_recent_distinct_complete_successes_count() {
    let now = 2_000_000;
    let meta = json!({"project":"lib","branch":"dev","worktree":"test","cmd":"cargo test","exclusive":false,
        "comparison_settings":{"cache":true,"source":"worker","keep":false}});
    let task = Workload {
        meta: &meta,
        directory: Directory::Exact("src"),
        commit: None,
    };
    let job = |id: &str, end: i64| {
        let mut row = meta.clone();
        row.as_object_mut().unwrap().extend(
            json!({
                "id":id, "cwd":"src", "host":"a", "duration_s":50,
                "started_at":end-50, "finished_at":end, "exit_code":0
            })
            .as_object()
            .unwrap()
            .clone(),
        );
        row
    };
    let valid = [
        job("one", now - 300),
        job("two", now - 200),
        job("three", now - 100),
    ];
    let sample = |rows: &[Value]| task.sample("a", rows, now);
    assert_eq!(sample(&valid).unwrap().median, 50);
    assert!(sample(&valid[..2]).is_none());
    // A subsecond success has equal start and finish timestamps, even when
    // the client recorded a nonzero submission time.
    let mut instant = job("instant", now);
    instant["started_at"] = json!(now);
    instant["duration_s"] = json!(0);
    let mut mixed = valid.to_vec();
    mixed.push(instant);
    assert!(sample(&mixed).is_none());
    assert!(task.history_ids("a", &mixed, now).is_none());
    mixed[3]["started_at"] = json!(now - 400);
    mixed[3]["finished_at"] = json!(now - 400);
    assert_eq!(sample(&mixed).unwrap().median, 50);
    assert_eq!(
        task.history_ids("a", &mixed, now).unwrap(),
        ["three", "two", "one"]
    );
    let mut ahead = valid.clone();
    ahead[2] = job("three", now + 2);
    assert_eq!(sample(&ahead).unwrap().median, 50);
    assert_eq!(task.history_ids("a", &ahead, now).unwrap().len(), 3);
    ahead[2] = job("three", now + 6);
    assert!(sample(&ahead).is_none());
    assert!(task.history_ids("a", &ahead, now).is_none());
    // A different project can distort even one of the three most recent runs.
    // Ending exactly at a start, or starting at an end, does not overlap.
    let alongside = |start: i64, end: i64| {
        let mut rows = valid.to_vec();
        rows.push(
            json!({"host":"a","project":"other","id":"build","exit_code":1,
            "started_at":start, "finished_at":end}),
        );
        sample(&rows)
    };
    assert!(alongside(now - 300, now - 250).is_some());
    assert!(alongside(now - 301, now - 250).is_none());
    assert!(alongside(now - 300, now - 249).is_none());
    assert!(alongside(now - 240, now - 210).is_none());
    assert!(alongside(now - 400, now).is_none());
    assert!(alongside(now - 110, now + 60).is_none());
    for (field, invalid) in [
        ("id", json!("three")),
        ("host", json!("other")),
        ("exit_code", json!(1)),
        ("timed_out", json!(true)),
        ("failed_stage", json!("setup")),
        ("stopped", json!(true)),
        ("artifact_error", json!(true)),
        ("duration_s", json!(0)),
        ("started_at", json!(i64::MIN)),
        ("setup_s", json!(5)),
        ("finished_at", json!(now + 1)),
        ("project", json!("other")),
        ("branch", json!("other")),
        ("worktree", json!("other")),
        ("cwd", json!("elsewhere")),
        ("cmd", json!("cargo build")),
        ("cpus", json!(4)),
        ("exclusive", json!(true)),
        ("locks", json!(["gpu"])),
        ("timeout_s", json!(10)),
        ("capture_changes", json!(true)),
        (
            "comparison_settings",
            json!({"cache":false, "source":"worker", "keep":false}),
        ),
    ] {
        let mut rows = valid.clone();
        rows[1][field] = invalid;
        assert!(sample(&rows).is_none(), "{field}");
    }
    for field in [
        "exit_code",
        "cwd",
        "started_at",
        "finished_at",
        "duration_s",
        "comparison_settings",
    ] {
        let mut rows = valid.clone();
        rows[0].as_object_mut().unwrap().remove(field);
        assert!(sample(&rows).is_none(), "{field}");
    }
    let mut stale = valid.clone();
    stale[0] = job("stale", now - MAX_AGE - 1);
    assert!(sample(&stale).is_none());

    let mut rows = valid.to_vec();
    let mut failed = job("failed", now);
    failed["exit_code"] = json!(1);
    // Even if the worker returned unordered entries, a recent failure vetoes the sample.
    rows.insert(0, failed);
    assert!(sample(&rows).is_none());
    rows[0]["finished_at"] = json!(now - 300);
    rows.rotate_left(1);
    assert!(sample(&rows).is_none());
    rows.rotate_right(1);
    rows[0]["finished_at"] = json!(now - 500);
    assert!(sample(&rows).is_some());
}

#[test]
fn history_ids_match_the_workload_and_veto_recent_failures_before_local_lookup() {
    let meta = json!({"project":"lib","cmd":"test","comparison_settings":{"cache":false,"source":"worker","keep":false}});
    let task = Workload {
        meta: &meta,
        directory: Directory::Exact("src"),
        commit: None,
    };
    let now = 5_000_000;
    let job = |id: &str, age: i64| {
        let mut row = meta.clone();
        row["id"] = id.into();
        row["host"] = "a".into();
        row["cwd"] = "src".into();
        row["started_at"] = json!(now - age - 15);
        row["finished_at"] = json!(now - age);
        row["duration_s"] = json!(15);
        row["exit_code"] = json!(0);
        row
    };
    let ids = |rows: &[Value]| task.history_ids("a", rows, now);
    let mut valid = vec![
        job("one", 800_000),
        job("three", 10),
        job("two", 100),
        job("old", 3_000_000),
    ];
    assert_eq!(ids(&valid).unwrap(), ["three", "two", "one"]);
    for (field, value) in [
        ("exit_code", json!(1)),
        ("stopped", json!(true)),
        ("duration_s", json!(0)),
        ("host", json!("different")),
        ("id", json!("../other")),
        ("id", json!("three")),
    ] {
        let mut bad = valid.clone();
        bad[2][field] = value;
        assert!(ids(&bad).is_none(), "{field}");
    }
    let mut different = job("other", 300);
    different["cmd"] = json!("different");
    valid.push(different);
    assert_eq!(ids(&valid).unwrap(), ["three", "two", "one"]);
    valid[4]["started_at"] = json!(now - 800_010);
    assert!(ids(&valid).is_none());
    let mut capped: Vec<_> = (0..55)
        .map(|i| job(&format!("j{i}"), (55 - i) * 100))
        .collect();
    assert_eq!(ids(&capped).unwrap().len(), HISTORY);
    capped[51]["exit_code"] = json!(1);
    assert_eq!(ids(&capped).unwrap(), ["j54", "j53", "j52"]);
}

#[test]
fn copies_require_the_same_folder_and_clean_revision() {
    let meta = json!({"project":"repo", "cmd":"true"});
    let task = Workload {
        meta: &meta,
        directory: Directory::Isolated("source-and-folder"),
        commit: Some("abc".into()),
    };
    let mut row = json!({
        "project":"repo", "cmd":"true", "cwd":"/home/w/fleet-work/repo-123456-abcd/src",
        "isolated_cwd_key":"source-and-folder", "commit":"abc", "dirty":false
    });
    assert!(task.matches(&row));
    row["cwd"] = json!("/home/w/fleet-work/repo-234567-efab/src");
    assert!(task.matches(&row));
    for (field, value) in [
        ("isolated_cwd_key", json!("different")),
        ("dirty", json!(true)),
        ("commit", json!("other")),
    ] {
        let mut other = row.clone();
        other[field] = value;
        assert!(!task.matches(&other));
    }
    row.as_object_mut().unwrap().remove("isolated_cwd_key");
    assert!(!task.matches(&row));
}

#[test]
fn measurements_never_override_admission_or_warm_inputs() {
    let req = Requirements {
        groups: vec!["home".into(), "spare".into()],
        locks: vec!["db".into()],
        needs: vec!["linux".into()],
        min_ram_gb: 4.0,
        fast_single: true,
        ..Default::default()
    };
    let base = HostStatus {
        name: "a".into(),
        ssh: "a".into(),
        reachable: true,
        state: HostState::Idle,
        cores: 4,
        cpu_pct: Some(5.0),
        load: vec![0.4],
        capabilities: vec![
            "group:home".into(),
            "linux".into(),
            "fast-single-core".into(),
        ],
        os: "linux".into(),
        arch: "x86_64".into(),
        ram_avail_gb: 8.0,
        max_jobs: 2,
        images_ready: true,
        affinity: true,
        ..Default::default()
    };
    let other = HostStatus {
        name: "b".into(),
        ssh: "b".into(),
        ..base.clone()
    };
    assert!(peer(&req, &base, &other));
    let blocked = |edit: fn(&mut HostStatus)| {
        let mut h = other.clone();
        edit(&mut h);
        assert!(!peer(&req, &base, &h), "{h:?}");
    };
    blocked(|h| h.reachable = false);
    blocked(|h| h.admission_blocked = Some("paused".into()));
    blocked(|h| h.exclusive_lock = Some(json!({})));
    blocked(|h| h.starting_jobs = 1);
    blocked(|h| h.starting_jobs = 2);
    blocked(|h| {
        h.jobs.push(fleet_core::FleetJob {
            locks: vec!["db".into()],
            ..Default::default()
        })
    });
    blocked(|h| h.state = HostState::Busy);
    blocked(|h| h.cores = 0);
    blocked(|h| h.cpu_pct = None);
    blocked(|h| h.cpu_pct = Some(15.1));
    blocked(|h| h.load = vec![0.81]);
    blocked(|h| {
        h.active_procs.push(fleet_core::ActiveProc {
            pcpu: 40.1,
            ..Default::default()
        })
    });
    let scaled = HostStatus {
        cores: 8,
        load: vec![1.6],
        cpu_pct: Some(15.0),
        active_procs: vec![fleet_core::ActiveProc {
            pcpu: 80.0,
            ..Default::default()
        }],
        ..other.clone()
    };
    assert!(peer(&req, &base, &scaled));
    blocked(|h| h.ram_avail_gb = 3.0);
    blocked(|h| h.capabilities[0] = "group:spare".into());
    blocked(|h| h.capabilities[1] = "other".into());
    blocked(|h| h.capabilities[2] = "other".into());
    blocked(|h| h.os = "macos".into());
    blocked(|h| h.arch = "arm64".into());
    blocked(|h| h.affinity = false);
    blocked(|h| h.images_ready = false);
    blocked(|h| h.ssh = "a".into());
}

#[test]
fn private_settings_and_unversioned_copies_are_not_comparable() {
    let plain = Profile::default();
    assert_eq!(
        settings(&plain, None, false).unwrap(),
        json!({"cache":false,"source":"worker","keep":false})
    );
    let git = CopyPlan {
        git: true,
        isolated: true,
        ..Default::default()
    };
    assert!(settings(&plain, Some(&git), false).is_some());
    for data in [
        json!({"env":{"KEY":"private"}}),
        json!({"resource_env":["ID"]}),
        json!({"setup":"private"}),
        json!({"images":[{"name":"test"}]}),
    ] {
        let profile: Profile = serde_json::from_value(data).unwrap();
        assert!(settings(&profile, Some(&git), false).is_none());
    }
    for copy in [
        CopyPlan {
            isolated: true,
            ..Default::default()
        },
        CopyPlan {
            git: true,
            ..Default::default()
        },
        CopyPlan {
            git: true,
            isolated: true,
            include_env: true,
            ..Default::default()
        },
        CopyPlan {
            git: true,
            isolated: true,
            excludes: vec!["private".into()],
            ..Default::default()
        },
    ] {
        assert!(settings(&plain, Some(&copy), false).is_none());
    }
}
