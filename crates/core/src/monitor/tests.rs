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
fn absent_cache_fields_are_unknown_and_never_change_selection() {
    let old = probe("===META===\nCORES=8\n===JOBS===\n").unwrap();
    let new = probe("===META===\nCORES=8\nIMAGE_CACHE=0\nCARGO_CACHE=1\n===JOBS===\n").unwrap();
    assert_eq!((old.cargo_cache, old.image_cache), (None, None));
    assert_eq!(
        (new.cargo_cache, new.image_cache),
        (Some(true), Some(false))
    );
    assert_eq!(old.to_json(), new.to_json());
    assert!(!new.host.images_ready);
}

#[test]
fn image_probe_distinguishes_missing_stamps_from_an_uncheckable_path() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let home = tempfile::tempdir().unwrap();
    let fleet = home.path().join(".local/state/fleet");
    let images = fleet.join("images");
    // Run the image part of the actual worker script without sampling this machine.
    let meta = transport::PROBE
        .split_once("echo \"===JOBS===\"")
        .unwrap()
        .0;
    let section = &meta[meta.find(r#"if [ -n "${IMG_SETS:-}" ]"#).unwrap()..];
    let check = |sets: &str| {
        let out = std::process::Command::new("/bin/sh")
            .args(["-c", section])
            .env_clear()
            .env("HOME", home.path())
            .env("IMG_SETS", sets)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let sets = "a b|c";
    assert_eq!(check(sets), "IMAGE_CACHE=0\n");
    fs::create_dir_all(fleet.parent().unwrap()).unwrap();
    symlink("missing-parent", &fleet).unwrap();
    assert_eq!(check(sets), "");
    fs::remove_file(&fleet).unwrap();
    fs::create_dir_all(&images).unwrap();
    assert_eq!(check(sets), "IMAGE_CACHE=0\n");
    fs::set_permissions(&fleet, fs::Permissions::from_mode(0o000)).unwrap();
    // A privileged test process can still search a mode-000 directory.
    if fs::metadata(&images).is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied) {
        assert_eq!(check(sets), "");
    }
    fs::set_permissions(&fleet, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(images.join("c"), "").unwrap();
    assert_eq!(check(""), "");
    assert_eq!(check(sets), "IMAGES=1\nIMAGE_CACHE=1\n");

    // A linked cache can still give the picker its usual IMAGES signal.
    fs::rename(&images, fleet.join("actual")).unwrap();
    symlink("actual", &images).unwrap();
    assert_eq!(check(sets), "IMAGES=1\n");
    fs::remove_file(&images).unwrap();
    symlink("dangling", &images).unwrap();
    assert_eq!(check(sets), "");
    fs::remove_file(&images).unwrap();
    fs::write(&images, "").unwrap();
    fs::set_permissions(&images, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(check(sets), "");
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

mod cargo_cache {
    use std::{
        fs,
        os::unix::fs::symlink,
        path::{Path, PathBuf},
        process::Command,
    };

    fn hint(home: &Path) -> String {
        // Match transport.rs: macOS sh parses the helper inside $(...).
        let output = Command::new("/bin/sh")
            .env_clear()
            .env("HOME", home)
            .env("PATH", home.join("empty-bin"))
            .arg("-c")
            .arg(concat!(
                "set -eu\nCARGO_HINT=$(\nPROJECT=demo\n",
                include_str!("cargo-cache.sh"),
                "\n)\nprintf '%s' \"$CARGO_HINT\"\n"
            ))
            .output()
            .unwrap();
        assert!(
            output.status.success() && output.stderr.is_empty(),
            "{output:?}"
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn lease(home: &Path, name: &str, pid: u32) -> PathBuf {
        let dir = home.join("fleet-cache/cargo-target/demo").join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.with_extension(format!("lease-{pid}")), "").unwrap();
        dir
    }

    const FREE: u32 = 2_147_483_647;

    #[test]
    fn free_profile_and_target_directories_signal_prior_use() {
        for layout in [
            "debug/deps",
            "release/deps",
            "ci/deps",
            "x86_64-unknown-linux-gnu/debug/deps",
            "aarch64-apple-darwin/ci/deps",
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let home = tmp.path().join("worker home");
            let dir = lease(&home, "build-A", FREE);
            assert_eq!(hint(&home), "0");
            fs::create_dir_all(dir.join(layout)).unwrap();
            assert_eq!(hint(&home), "1", "{layout}");
        }
    }

    #[test]
    fn busy_or_deep_directories_are_not_cache_evidence() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let busy = lease(home, "build-A", std::process::id());
        fs::create_dir_all(busy.join("target/ci/deps")).unwrap();
        let deep = lease(home, "build-B", FREE);
        fs::create_dir_all(deep.join("one/two/three/deps")).unwrap();
        assert_eq!(hint(home), "0");
    }

    #[test]
    fn links_at_each_depth_and_excess_entries_leave_the_hint_unknown() {
        for link in ["ci", "ci/deps", "target", "target/ci", "target/ci/deps"] {
            let tmp = tempfile::tempdir().unwrap();
            let home = tmp.path();
            let candidate = lease(home, "build-A", FREE).join(link);
            let outside = home.join("outside");
            fs::create_dir_all(outside.join("ci/deps")).unwrap();
            fs::create_dir_all(outside.join("deps")).unwrap();
            fs::create_dir_all(candidate.parent().unwrap()).unwrap();
            symlink(outside, candidate).unwrap();
            assert_eq!(hint(home), "", "{link}");
        }
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let dir = lease(home, "build-A", FREE);
        for i in 0..65 {
            fs::write(dir.join(format!("artifact-{i}")), "").unwrap();
        }
        assert_eq!(hint(home), "");
    }
}

#[tokio::test]
async fn rex_overlaps_only_for_previously_reachable_hosts_and_cancels_on_ssh_failure() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let events = dir.path().join("events.log");
    let fail_flag = dir.path().join("fail-ssh");
    let rex_marker = dir.path().join("rex-ran");
    let ssh = dir.path().join("ssh");
    let rex = dir.path().join("rex");
    let write_exec = |path: &Path, body: &str| {
        fs::write(path, body).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    };
    write_exec(
        &ssh,
        &format!(
            r#"#!/bin/sh
echo "ssh-start" >> '{events}'
if [ -f '{fail_flag}' ]; then
  sleep 0.1
  echo "ssh-fail" >> '{events}'
  echo "connection refused" >&2
  exit 255
fi
sleep 0.35
echo "ssh-end" >> '{events}'
printf '===META===\nCORES=4\nMemTotal: 8388608\nMemAvailable: 6291456\nDISK=100000000 0 80000000 20%%\n===JOBS===\nSTARTING_COUNT=0\n===PROCS===\n'
"#,
            events = events.display(),
            fail_flag = fail_flag.display()
        ),
    );
    write_exec(
        &rex,
        &format!(
            r#"#!/bin/sh
echo "rex-start" >> '{events}'
: > '{rex_marker}'
sleep 0.35
echo "rex-end" >> '{events}'
printf 'SESSION  WINDOW  ID  LABEL\ns1       w1      7   build\n'
"#,
            events = events.display(),
            rex_marker = rex_marker.display()
        ),
    );

    let catalog = dir.path().join("hosts.json");
    fs::write(&catalog, r#"[{"name":"w1","ssh":"w1","rex":"w1"}]"#).unwrap();
    let monitor = Monitor::read_only(catalog, ssh, Some(rex));
    let query = || Query {
        include_rex: true,
        ..Default::default()
    };

    // 1st poll: host not yet known reachable, so rex runs after ssh finishes.
    let rows = monitor.snapshot(query()).await.unwrap();
    assert!(rows[0].host.reachable);
    assert_eq!(rows[0].host.rex_blocks.len(), 1);
    let first_log: Vec<_> = fs::read_to_string(&events)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(first_log, ["ssh-start", "ssh-end", "rex-start", "rex-end"]);

    // 2nd poll: host was reachable, so ssh and rex overlap.
    fs::write(&events, "").unwrap();
    let rows = monitor.snapshot(query()).await.unwrap();
    assert!(rows[0].host.reachable);
    assert_eq!(rows[0].host.rex_blocks.len(), 1);
    assert!(
        rows[0].host.probe_ms >= 300,
        "probe_ms={}",
        rows[0].host.probe_ms
    );
    let second_log = fs::read_to_string(&events).unwrap();
    let ssh_end = second_log.find("ssh-end").unwrap();
    let rex_start = second_log.find("rex-start").unwrap();
    assert!(rex_start < ssh_end, "expected overlap:\n{second_log}");

    // 3rd poll: ssh fails -> rex started overlapping, was cancelled promptly, and never finished.
    fs::write(&events, "").unwrap();
    fs::write(&fail_flag, "1").unwrap();
    let rows = monitor.snapshot(query()).await.unwrap();
    assert!(!rows[0].host.reachable);
    tokio::time::sleep(Duration::from_millis(450)).await;
    let third_log = fs::read_to_string(&events).unwrap();
    assert!(
        third_log.contains("rex-start"),
        "expected rex to start overlapping:\n{third_log}"
    );
    assert!(
        !third_log.contains("rex-end"),
        "rex should have been cancelled:\n{third_log}"
    );

    // 4th poll: host is now known unreachable, so rex must not be spawned at all.
    fs::write(&events, "").unwrap();
    let _ = fs::remove_file(&rex_marker);
    let rows = monitor.snapshot(query()).await.unwrap();
    assert!(!rows[0].host.reachable);
    assert!(
        !rex_marker.exists(),
        "rex must not run for unreachable host"
    );
}
