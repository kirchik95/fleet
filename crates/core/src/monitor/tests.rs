use super::*;
use crate::{HostState, pick_auto_host_preview_for};
use serde_json::json;
use std::fs;

fn machine(name: &str) -> Machine {
    Machine {
        config: HostConfig {
            name: name.to_string(),
            ssh: name.to_string(),
            ..Default::default()
        },
        original: json!({"name":name}),
    }
}

fn probe(data: &str) -> Result<Reading> {
    let worker = machine("alpha");
    parse::reading(worker.initial(), &worker, data)
}

#[test]
fn reservations_and_exclusive_locks_are_not_free_capacity() {
    let mut row=probe("===META===\nCORES=8\nMemTotal: 10485760\nMemAvailable: 5242880\nDISK=80000000 0 70000000 10%\n===JOBS===\nSTARTING_COUNT=1").unwrap();
    assert_eq!(row.host.state, HostState::Light);
    assert_eq!(row.host.occupied_slots(), 1);
    assert_eq!(row.host.slots_label(), "1/2");
    let req = Requirements {
        exclusive: true,
        ..Default::default()
    };
    assert!(req.pick([&row.host]).is_err());
    assert!(Requirements::default().pick([&row.host]).is_ok());
    row.host.jobs.push(crate::FleetJob::default());
    assert!(Requirements::default().pick([&row.host]).is_err());
    let locked = probe("===META===\n===JOBS===\nEXCL_LOCK={\"pending\":true}").unwrap();
    assert_eq!(locked.host.state, HostState::Exclusive);
}

#[test]
fn stale_age_uses_uptime_and_keeps_protected_and_legacy_rows() {
    let mut worker = machine("test");
    worker.config.protected_containers.push("db".into());
    let row=parse::reading(worker.initial(),&worker,
        "===META===\n===DOCKER===\ndb|Up 9 days|9 days ago|postgres|abc\nnew|Up About an hour (healthy)|3 days ago|node\nstale|Up 24 hours|2 days ago|db|xyz").unwrap();
    assert_eq!(row.host.stale_containers.len(), 1);
    assert_eq!(row.host.stale_containers[0].name, "stale");
    assert_eq!(row.host.temp_containers()[0].age_hours, 1.0);
    assert_eq!(row.to_json()["containers"][1]["id"], "");
    assert_eq!(row.host.protected_containers()[0].name, "db");
}

#[test]
fn user_extensions_survive_wire_conversion() {
    let row=probe("===META===\nNOW=92\nLOAD=\n===JOBS===\nJOB={\"id\":\"a\",\"started_at\":96,\"custom\":17}\n===HIST===\n{\"id\":\"b\",\"extra\":{\"v\":1}}").unwrap();
    assert_eq!(row.host.load, &[0., 0., 0.]);
    let data = row.to_json();
    assert_eq!(
        data["jobs"][0],
        json!({"id":"a","custom":17,"elapsed_s":0,"started_at":96})
    );
    assert_eq!(data["history"][0]["extra"]["v"], 1);
    assert_eq!(data["history"][0]["host"], "alpha");
}

#[test]
fn inconsistent_probe_is_not_selectable() {
    for broken in [
        "===META===\nCORES=invalid",
        "===JOBS===\nSTARTING_COUNT=abc",
        "===JOBS===\nJOB={",
        "===JOBS===\nJOB={\"exclusive\":42}",
    ] {
        assert!(probe(broken).is_err());
    }
}

#[test]
fn preview_and_picker_agree_on_ties_preferences_and_warm_copies() {
    let mut first = machine("first").initial();
    first.reachable = true;
    first.state = HostState::Idle;
    first.disk_free_gb = 120.0;
    let mut second = first.clone();
    second.name = "second".into();
    second.capabilities.push("fast-single-core".into());
    let check = |rows: &[HostStatus], fast_single: bool, expected: &str| {
        let req = Requirements {
            fast_single,
            ..Default::default()
        };
        assert_eq!(req.pick(rows).unwrap().name, expected);
        assert_eq!(
            pick_auto_host_preview_for(rows, fast_single, false)
                .unwrap()
                .name,
            expected
        );
    };
    check(&[first.clone(), second.clone()], false, "first");
    check(&[first.clone(), second.clone()], true, "second");
    first.affinity = true;
    check(&[first.clone(), second.clone()], true, "first");
    // Ready images move the job like a warm directory does.
    first.affinity = false;
    second.images_ready = true;
    check(&[first.clone(), second.clone()], false, "second");
    assert!(selection_reason(&second).ends_with(", images=ready"));
    assert!(!selection_reason(&first).contains("images"));
}

#[test]
fn concurrent_startup_never_replaces_an_existing_catalog() {
    let home = tempfile::tempdir().unwrap();
    let monitor = Monitor::demo_at(home.path().to_path_buf());
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| assert_eq!(monitor.hosts().unwrap().len(), 3));
        }
    });
    fs::write(monitor.path(), r#"[{"name":"mine","custom":true}]"#).unwrap();
    assert_eq!(monitor.hosts().unwrap()[0].original["custom"], true);
    fs::write(monitor.path(), r#"[{"name":"a"},{"name":"A"}]"#).unwrap();
    assert!(monitor.hosts().is_err());
}

#[tokio::test]
async fn stream_preserves_source_indices_and_defers_only_an_exact_pair() {
    let root = tempfile::tempdir().unwrap();
    let m = Monitor::demo_at(root.path().to_path_buf());
    let query = Query {
        names: vec!["demo-slow".into(), "demo-linux".into(), "DEMO-LINUX".into()],
        deferred: vec![
            ("demo-linux".into(), "demo-linux".into()),
            ("demo-slow".into(), "old-ssh".into()),
        ],
        ..Default::default()
    };
    let mut poll = m.start(query).await.unwrap();
    let (index, first) = poll.next().await.unwrap().unwrap();
    assert_eq!(index, 1);
    assert_eq!(first.host.transport, "deferred");
    let (index, last) = poll.next().await.unwrap().unwrap();
    assert_eq!(index, 0);
    assert!(last.host.reachable);
    assert!(poll.next().await.unwrap().is_none());
}
