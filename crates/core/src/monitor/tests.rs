use super::*;
use crate::HostState;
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
fn only_a_missing_or_empty_catalog_can_start_first_worker_setup() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("hosts.json");
    let monitor = Monitor::read_only(path.clone(), root.path().join("ssh"), None);
    let missing = monitor.hosts().unwrap_err();
    assert!(missing.is::<EmptyCatalog>());
    assert_eq!(
        missing.to_string(),
        format!(
            "No workers in {} yet. Add your first one: fleet hosts add SSH_ADDRESS",
            path.display()
        )
    );
    assert!(!path.exists());
    fs::write(&path, "[]").unwrap();
    assert!(monitor.hosts().unwrap_err().is::<EmptyCatalog>());
    for data in [
        "",
        "{",
        "null",
        r#"[{"name":""}]"#,
        r#"[{"name":"a"},{"name":"a"}]"#,
    ] {
        fs::write(&path, data).unwrap();
        assert!(!monitor.hosts().unwrap_err().is::<EmptyCatalog>(), "{data}");
    }
    fs::write(&path, r#"[{"name":"a"}]"#).unwrap();
    assert_eq!(monitor.hosts().unwrap().len(), 1);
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
fn picker_ranks_ties_preferences_and_warm_copies() {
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
fn groups_limit_selection_before_ranking_and_never_override_admission() {
    let mut home = machine("home").initial();
    home.reachable = true;
    home.disk_free_gb = 120.0;
    home.state = HostState::Busy;
    home.capabilities = vec!["group:home".into()];
    let mut office = home.clone();
    office.name = "office".into();
    office.state = HostState::Idle;
    office.capabilities = vec!["group:office".into(), "docker".into()];
    let mut req = Requirements::default();
    assert_eq!(req.pick([&office, &home]).unwrap().name, "office");
    req.groups.push("home".into());
    assert!(req.pick([&office]).is_err());
    assert!(!req.allows_group(&["home".into(), "group:home-2".into()]));
    req.groups.push("office".into());
    assert_eq!(req.pick([&office, &home]).unwrap().name, "home");
    req.needs.push("docker".into());
    assert_eq!(req.pick([&office, &home]).unwrap().name, "office");
    req.needs.clear();
    home.admission_blocked = Some("drain".into());
    assert_eq!(req.pick([&office, &home]).unwrap().name, "office");
    office.reachable = false;
    assert!(req.pick([&office, &home]).is_err());
    assert!(valid_groups(&req.groups));
    assert!(!valid_groups(&["home".into(), "home".into()]));
    assert!(!valid_groups(&["home,office".into()]));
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

#[test]
fn preview_and_picker_report_the_same_constraints_without_leaking_ssh_output() {
    let req = Requirements {
        needs: vec!["Docker".into(), "linux".into()],
        min_ram_gb: 8.,
        ..Default::default()
    };
    let mut previous = HostStatus {
        name: "preview".into(),
        reachable: true,
        state: HostState::Idle,
        capabilities: vec!["linux".into()],
        ..Default::default()
    };
    let check = |host: &HostStatus, expected: &str| {
        assert_eq!(req.evaluate(host).unwrap_err().to_string(), expected);
        assert_eq!(
            req.pick([host]).unwrap_err(),
            format!("preview: {expected}")
        );
    };
    check(&previous, "missing docker");
    previous.capabilities.push("docker".into());
    previous.min_free_disk_gb = 5.;
    check(&previous, "low disk 0.0G < 5.0G");
    previous.disk_free_gb = 5.;
    check(&previous, "avail RAM 0.0G < 8.0G");
    previous.ram_avail_gb = 16.;
    let mut chosen = previous.clone();
    chosen.name = "chosen".into();
    chosen.images_ready = true;
    let winner = req.pick([&previous, &chosen]).unwrap();
    assert_eq!(winner.name, "chosen");
    assert!(matches!(req.explain_change(winner, Some(&previous)),
        PickChange::Ranked { chosen, previous } if chosen < previous));
    previous.reachable = false;
    previous.error = Some("private SSH warning".into());
    check(&previous, "offline");
    assert_eq!(
        req.explain_change(&chosen, Some(&previous)),
        PickChange::Rejected(PickRejection::Offline)
    );
}
