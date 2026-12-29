use super::super::{CopyPlan, Profile};
use super::*;
use fleet_core::monitor::daemon::statistics::TimeEstimate;

fn plan() -> Plan {
    Plan {
        req: Requirements::default(),
        command: "cargo test".into(),
        cwd: "src".into(),
        profile: Profile::default(),
        meta: json!({"project":"demo", "branch":"main", "worktree":"", "cmd":"cargo test", "exclusive":false}),
        copy: None,
        cache_probe: Default::default(),
        custom_env: false,
        keep: false,
    }
}

#[tokio::test]
async fn key_matches_actual_launch_and_ignores_labels_and_sessions() {
    let mut p = plan();
    let expected = key(&p).await.unwrap();
    p.meta["label"] = json!("anything");
    p.meta["session"] = json!("new-session");
    assert_eq!(launched_key(&p, &p.meta), Some(expected));
    assert_eq!(key(&p).await, Some(expected));
    assert!(launched_key(&p, &json!({"dirty":false})).is_none());
    for edit in [
        (|p: &mut Plan| p.command.push_str(" --release")) as fn(&mut Plan),
        |p| p.cwd.push_str("/web"),
        |p| p.meta["branch"] = json!("dev"),
        |p| p.meta["project"] = json!("elsewhere"),
        |p| p.meta["cpus"] = json!(2),
        |p| p.meta["locks"] = json!(["gpu"]),
        |p| p.profile.cache = true,
    ] {
        let mut other = plan();
        edit(&mut other);
        assert_ne!(key(&other).await.unwrap(), expected);
    }
    for text in ["cargo test --token private", "echo PASSWORD=private"] {
        p.command = text.into();
        assert!(key(&p).await.is_none());
    }
    p.command = "x".repeat(300);
    assert!(key(&p).await.is_none());
    p.command = "cargo test".into();
    p.custom_env = true;
    assert!(key(&p).await.is_none());
}

#[tokio::test]
async fn cache_probe_only_requests_applicable_non_private_project_slugs() {
    let mut p = plan();
    p.profile.cache = true;
    let dir = tempfile::tempdir().unwrap();
    p.copy = Some(CopyPlan {
        local: dir.path().to_owned(),
        git: true,
        isolated: true,
        ..Default::default()
    });
    crate::project::git(dir.path(), &["init", "-q"])
        .await
        .unwrap();
    assert_eq!(
        CacheProbe::new(&p).await.observed(None),
        CacheState::default()
    );
    std::fs::write(dir.path().join("Cargo.lock"), "").unwrap();
    crate::project::git(dir.path(), &["add", "-f", "Cargo.lock"])
        .await
        .unwrap();
    p.meta["project"] = json!("two words");
    assert_eq!(
        CacheProbe::new(&p).await.cargo_project.as_deref(),
        Some("two-words")
    );
    assert_eq!(
        CacheProbe::new(&p).await.observed(None).cargo,
        CacheSignal::Unknown
    );
    p.meta["project"] = json!("--token private");
    assert!(CacheProbe::new(&p).await.cargo_project.is_none());
    p.keep = true;
    assert_eq!(
        CacheProbe::new(&p).await.observed(None),
        CacheState::default()
    );
    p.keep = false;
    p.copy.as_mut().unwrap().isolated = false;
    assert_eq!(
        CacheProbe::new(&p).await.observed(None),
        CacheState::default()
    );
    p.profile.images = serde_json::from_value(json!([{"name":"tests"}])).unwrap();
    assert_eq!(
        CacheProbe::new(&p).await.observed(None).images,
        CacheSignal::Unknown
    );
}

#[tokio::test]
async fn cache_probe_isolates_hidden_locks_and_nested_image_repositories() {
    use crate::project::git;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q"]).await.unwrap();
    std::fs::create_dir(root.join("lib")).unwrap();
    std::fs::write(root.join("Dockerfile"), "FROM scratch\n").unwrap();
    std::fs::write(root.join("lib/source"), "source").unwrap();
    std::fs::write(root.join("Cargo.lock"), "lock").unwrap();
    git(root, &["add", "-f", "."]).await.unwrap();
    let mut p = plan();
    p.profile.cache = true;
    p.profile.images = serde_json::from_value(json!([{"name":"tests","inputs":["lib"]}])).unwrap();
    p.copy = Some(CopyPlan {
        local: root.to_owned(),
        git: true,
        isolated: true,
        ..Default::default()
    });
    let ordinary = CacheProbe::new(&p).await;
    assert!(!ordinary.image_sets.is_empty());
    assert_eq!(ordinary.cargo_project.as_deref(), Some("demo"));
    git(root, &["update-index", "--skip-worktree", "Cargo.lock"])
        .await
        .unwrap();
    let hidden = CacheProbe::new(&p).await;
    assert_eq!(hidden.image_sets, ordinary.image_sets);
    assert!(hidden.cargo_project.is_none());
    assert_eq!(hidden.observed(None).cargo, CacheSignal::Unknown);

    git(root, &["update-index", "--no-skip-worktree", "Cargo.lock"])
        .await
        .unwrap();
    let nested = root.join("lib/embedded");
    std::fs::create_dir(&nested).unwrap();
    git(&nested, &["init", "-q"]).await.unwrap();
    std::fs::write(nested.join("file"), "nested").unwrap();
    let ambiguous = CacheProbe::new(&p).await;
    assert!(ambiguous.image_sets.is_empty());
    assert_eq!(ambiguous.observed(None).images, CacheSignal::Unknown);
    assert_eq!(ambiguous.cargo_project.as_deref(), Some("demo"));

    std::fs::remove_file(root.join("Cargo.lock")).unwrap();
    let missing = CacheProbe::new(&p).await;
    assert!(missing.cargo_project.is_none());
    assert_eq!(missing.observed(None).cargo, CacheSignal::NotApplicable);
    assert_eq!(missing.observed(None).images, CacheSignal::Unknown);
}

#[tokio::test]
async fn cache_query_reuses_stamps_for_waits_and_keeps_failed_git_probes_unknown() {
    let mut p = plan();
    let dir = tempfile::tempdir().unwrap();
    let dockerfile = dir.path().join("Dockerfile");
    std::fs::write(&dockerfile, "FROM scratch").unwrap();
    p.profile.images = serde_json::from_value(json!([{"name":"tests"}])).unwrap();
    p.copy = Some(CopyPlan {
        local: dir.path().to_owned(),
        ..Default::default()
    });
    let (_, first) = super::super::cache_query([&p]).await;
    assert!(!first.image_sets.is_empty());
    std::fs::write(&dockerfile, "FROM scratch\n# changed").unwrap();
    let (_, repeat) = super::super::cache_query([&p]).await;
    assert_eq!(first.image_sets, repeat.image_sets);
    assert_ne!(first.image_sets, CacheProbe::new(&p).await.image_sets);
    p.copy.as_mut().unwrap().git = true;
    let failed = CacheProbe::new(&p).await;
    assert!(failed.image_sets.is_empty());
    assert_eq!(failed.observed(None).images, CacheSignal::Unknown);
}

#[tokio::test]
async fn isolated_ref_and_shared_git_have_distinct_keys_without_hashing_an_env() {
    let mut p = plan();
    let sha = "a".repeat(40);
    let mut copy = CopyPlan {
        local: "/tmp/one/app".into(),
        remote: "~/fleet-work/app".into(),
        reference: "main".into(),
        isolated: true,
        ..Default::default()
    };
    copy.pinned.set(sha.clone()).unwrap();
    p.copy = Some(copy);
    let meta = json!({"commit":sha,"dirty":false});
    let archived = key(&p).await.unwrap();
    assert_eq!(launched_key(&p, &meta), Some(archived));
    assert!(launched_key(&p, &json!({"commit":sha,"dirty":true})).is_none());
    assert!(launched_key(&p, &json!({"commit":sha})).is_none());
    assert_ne!(
        launched_key(&p, &json!({"commit":"b".repeat(40),"dirty":false})),
        Some(archived)
    );
    copy = p.copy.take().unwrap();
    copy.reference.clear();
    copy.git = true;
    copy.isolated = false;
    p.copy = Some(copy);
    let shared = launched_key(&p, &meta).unwrap();
    assert_ne!(shared, archived);
    p.copy.as_mut().unwrap().local = "/tmp/two/app".into();
    assert_ne!(launched_key(&p, &meta).unwrap(), shared);
    p.copy.as_mut().unwrap().local = "/tmp/one/app".into();
    p.profile.setup = "make prepare".into();
    let setup = launched_key(&p, &meta).unwrap();
    assert_ne!(setup, shared);
    p.profile.images = serde_json::from_value(json!([{"name":"tests"}])).unwrap();
    assert_ne!(launched_key(&p, &meta).unwrap(), setup);
    p.profile.setup = "boot --password private".into();
    assert!(launched_key(&p, &meta).is_none());
    p.profile.setup.clear();
    p.copy.as_mut().unwrap().include_env = true;
    assert!(launched_key(&p, &meta).is_none());
}

fn host(name: &str) -> HostStatus {
    HostStatus {
        name: name.into(),
        ssh: name.into(),
        reachable: true,
        state: HostState::Idle,
        cores: 4,
        cpu_pct: Some(5.),
        load: vec![0.4],
        os: "macos".into(),
        arch: "arm64".into(),
        capabilities: vec!["group:first".into()],
        max_jobs: 2,
        ..Default::default()
    }
}

fn estimate(name: &str, total: u64) -> WorkerForecast {
    WorkerForecast {
        host: name.into(),
        cache_state: None,
        statistics_unavailable: false,
        estimate: Some(TimeEstimate {
            samples: 3,
            total_ms: total,
            low_ms: total,
            high_ms: total,
            select_ms: 100,
            wait_ms: 0,
            sync_ms: Some(800),
            submit_ms: 100,
            worker_ms: total - 1000,
            setup_ms: None,
        }),
    }
}

#[test]
fn savings_require_faster_work_even_without_selection_and_queue_delays() {
    let timing = |name: &str, worker_ms: u64, select_ms: u64, wait_ms: u64| {
        let mut row = estimate(name, worker_ms + select_ms + wait_ms + 900);
        let e = row.estimate.as_mut().unwrap();
        e.worker_ms = worker_ms;
        e.select_ms = select_ms;
        e.wait_ms = wait_ms;
        row
    };
    let named = timing("b", 14_000, 100, 0);
    assert_eq!(named.savings_over(&timing("a", 14_000, 5_100, 0)), None);
    assert_eq!(named.savings_over(&timing("a", 14_000, 100, 5_000)), None);
    assert_eq!(named.savings_over(&timing("a", 18_000, 5_100, 0)), None);
    assert_eq!(
        timing("b", 30_000, 100, 0).savings_over(&timing("a", 35_000, 10_100, 0)),
        None
    );
    assert_eq!(
        named.savings_over(&timing("a", 19_000, 5_100, 0)),
        Some(5_000)
    );
    let mut base = timing("a", 24_000, 100, 0);
    assert_eq!(
        timing("b", 14_000, 5_100, 0).savings_over(&base),
        Some(5_000)
    );
    base.estimate.as_mut().unwrap().sync_ms = Some(u64::MAX);
    assert_eq!(named.savings_over(&base), None);
}

#[test]
fn occupied_workers_cannot_trigger_an_alternative() {
    let req = Requirements::default();
    for edit in [
        (|h: &mut HostStatus| h.starting_jobs = 1) as fn(&mut HostStatus),
        |h| h.jobs.push(Default::default()),
        |h| h.state = HostState::Busy,
    ] {
        for (selected_busy, other_busy) in [(true, false), (false, true), (true, true)] {
            let mut selected = host("a");
            let mut other = host("b");
            if selected_busy {
                edit(&mut selected);
            }
            if other_busy {
                edit(&mut other);
            }
            let forecast = rank(
                &req,
                &selected,
                vec![
                    (&selected, estimate("a", 25_000)),
                    (&other, estimate("b", 15_000)),
                ],
            )
            .unwrap();
            assert_eq!((forecast.recommended, forecast.savings_ms), (None, None));
        }
    }
}

#[test]
fn ranking_only_advises_on_stable_and_material_savings_for_peers() {
    let req = Requirements {
        groups: vec!["first".into(), "reserve".into()],
        ..Default::default()
    };
    let selected = host("a");
    let other = host("b");
    let base = estimate("a", 25_000);
    let fast = estimate("b", 20_000);
    let predict = |b: &HostStatus, timing: WorkerForecast| {
        rank(
            &req,
            &selected,
            vec![(&selected, base.clone()), (b, timing)],
        )
        .unwrap()
    };
    let choice = predict(&other, fast.clone());
    assert_eq!(choice.recommended.as_deref(), Some("b"));
    assert_eq!(choice.savings_ms, Some(5_000));
    assert_eq!(choice.workers.len(), 2);
    assert_eq!(selected.name, "a");
    for edit in [
        (|h: &mut HostStatus| h.images_ready = true) as fn(&mut HostStatus),
        |h| h.affinity = true,
        |h| h.starting_jobs = 1,
        |h| h.capabilities[0] = "group:reserve".into(),
        |h| h.load[0] = 2.0,
        |h| h.os = "linux".into(),
        |h| h.arch = "x86_64".into(),
    ] {
        let mut mismatch = other.clone();
        edit(&mut mismatch);
        let forecast = predict(&mismatch, fast.clone());
        assert_eq!((forecast.recommended, forecast.savings_ms), (None, None));
    }
    for edit in [
        (|e: &mut TimeEstimate| e.samples = 2) as fn(&mut TimeEstimate),
        |e| e.low_ms = 15_999,
        |e| e.high_ms = 24_001,
        |e| e.sync_ms = None,
    ] {
        let mut timing = fast.clone();
        edit(timing.estimate.as_mut().unwrap());
        assert!(predict(&other, timing).recommended.is_none());
    }
    assert!(predict(&other, estimate("b", 20_001)).recommended.is_none());
    assert!(
        predict(
            &other,
            WorkerForecast {
                host: "b".into(),
                ..Default::default()
            }
        )
        .recommended
        .is_none()
    );
    let mut overlap = base.clone();
    overlap.estimate.as_mut().unwrap().low_ms = 20_000;
    assert_eq!(fast.savings_over(&overlap), None);
    assert_eq!(fast.savings_over(&WorkerForecast::default()), None);
    let fastest = host("c");
    let many = rank(
        &req,
        &selected,
        vec![
            (&selected, base),
            (&other, fast),
            (&fastest, estimate("c", 14_000)),
        ],
    )
    .unwrap();
    assert_eq!(many.recommended.as_deref(), Some("c"));
    assert_eq!(many.savings_ms, Some(11_000));
}
