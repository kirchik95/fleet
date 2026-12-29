//! Match the real CLI against the app's public models using two local workers.
//!
//! Each test runs the real CLI against two fake workers on this machine: a fake `ssh` runs the
//! "remote" command locally with HOME set to the worker directory. No network is used.
//!
//! The serde types use `#[serde(default)]`, so a renamed or removed CLI field still parses and
//! the app silently shows an empty value. The tests therefore compare field names: every field
//! that a Rust type serializes must be present in the raw CLI output.

use fleet_core::{
    CleanAuditResponse, FleetClient, HostStatus, RunTaskRequest, RunTaskResponse, monitor::Monitor,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;

const WORKERS: [&str; 2] = ["w1", "w2"];

#[derive(Serialize, Deserialize)]
struct FleetStatusResponse {
    ok: bool,
    timestamp: i64,
    hosts: Vec<HostStatus>,
}

/// Fake `docker`: one old container, an empty job filter, and one `system df` row.
const FAKE_DOCKER: &str = r#"#!/bin/sh
case "$1 $2" in
  "ps --format") echo 'fleet-contract-old|Up 3 days|3 days ago|alpine:3|aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa' ;;
  "system df") printf 'Images\t1GB\t512MB (50%%)\n' ;;
esac
exit 0
"#;

/// Keep process fixtures independent of the test machine's load and process visibility.
const FAKE_PS: &str = r#"#!/bin/sh
case "$*" in
  *pid=,pcpu=*) echo '420 16.0 0.1 00:01 cargo cargo test' ;;
  *) exec /bin/ps "$@" ;;
esac
"#;

/// Both volumes are synthetic. Free space on the machine running the test can vary.
fn fake_df(row: &str) -> String {
    format!(
        "#!/bin/sh\necho 'Filesystem 1024-blocks Used Available Capacity Mounted on'\necho 'fake 104857600 {row} /'\n"
    )
}

/// Fake `mutagen`: one session with conflicts, so `fleet clean` reports a mutagen issue.
const FAKE_MUTAGEN: &str = r#"#!/bin/sh
echo 'Name: fleet-contract'
echo 'Status: Watching for changes'
echo 'Conflicts: 2'
"#;

fn fake_ssh_script() -> String {
    include_str!("fixtures/ssh.sh").replace(
        r#"exec /bin/sh -c "$*""#,
        r#"export PATH="$HOME/.fake:$PATH"
cmd=$(printf '%s' "$*" | sed 's#/opt/homebrew/bin:/usr/local/bin:#$HOME/.fake:&#g')
exec /bin/sh -c "$cmd""#,
    )
}

fn write_exec(path: &Path, body: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// Two fake workers and a `FleetClient` that talks to them. Drop stops jobs and removes files.
struct FakeFleet {
    _dir: tempfile::TempDir,
    root: PathBuf,
    client: FleetClient,
}

impl FakeFleet {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();

        for w in WORKERS {
            write_exec(&root.join("workers").join(w).join(".fake/ps"), FAKE_PS);
            write_exec(
                &root.join("workers").join(w).join(".fake/docker"),
                FAKE_DOCKER,
            );
        }
        // Only w2 has a nearly full disk, so w1 stays a normal target for jobs.
        write_exec(
            &root.join("workers/w1/.fake/df"),
            &fake_df("41943040 62914560 40%"),
        );
        write_exec(
            &root.join("workers/w2/.fake/df"),
            &fake_df("99614720 5242880 95%"),
        );
        write_exec(&root.join("bin/mutagen"), FAKE_MUTAGEN);
        write_exec(&root.join("fake-ssh"), &fake_ssh_script());
        write_exec(&root.join("fake-rsync"), "#!/bin/sh\nexec rsync \"$@\"\n");

        let hosts: Vec<Value> = WORKERS
            .iter()
            .enumerate()
            .map(|(i, w)| {
                serde_json::json!({
                    "name": w, "ssh": w, "primary": i == 0, "os": "linux", "arch": "x86_64",
                    "capabilities": ["linux"], "max_jobs": 1, "busy_cpu_pct": 100000.0,
                    "min_free_ram_gb": 0.0, "min_free_disk_gb": 0.0, "overflow_priority": i + 1,
                })
            })
            .collect();
        std::fs::write(root.join("hosts.json"), serde_json::to_vec(&hosts).unwrap()).unwrap();

        let path = std::env::var("PATH").unwrap_or_default();
        let s = |p: PathBuf| p.to_string_lossy().into_owned();
        let client = FleetClient::configured(
            Monitor::read_only(root.join("hosts.json"), root.join("fake-ssh"), None),
            PathBuf::from(env!("CARGO_BIN_EXE_fleet")),
            format!("{}:{path}", s(root.join("bin"))),
            vec![
                ("HOME".into(), s(root.clone())),
                ("FLEET_CONFIG".into(), s(root.join("hosts.json"))),
                ("FLEET_SSH".into(), s(root.join("fake-ssh"))),
                ("FLEET_RSYNC".into(), s(root.join("fake-rsync"))),
                ("FLEET_STATE_DIR".into(), s(root.join("client-state"))),
                ("FLEET_SESSION".into(), "contract".into()),
                ("NO_COLOR".into(), "1".into()),
            ],
        );
        Self {
            _dir: dir,
            root,
            client,
        }
    }

    /// Runs `fleet` with `args` and returns its stdout as JSON. Fails on a non-zero exit code.
    async fn raw_json<I, S>(&self, args: I) -> Value
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        let out = self.client.fleet_cmd().args(args).output().await.unwrap();
        assert!(
            out.status.success(),
            "fleet failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "fleet printed invalid JSON ({e}): {}",
                String::from_utf8_lossy(&out.stdout)
            )
        })
    }
}

impl Drop for FakeFleet {
    fn drop(&mut self) {
        // Stop background jobs, or their `sleep` outlives the test.
        for w in WORKERS {
            let jobs = self
                .root
                .join("workers")
                .join(w)
                .join(".local/state/fleet/jobs");
            for entry in std::fs::read_dir(jobs).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|e| e == "json") {
                    let id = path.file_stem().unwrap().to_string_lossy().into_owned();
                    let mut cmd = self.client.fleet_cmd().into_std();
                    cmd.args(["kill", w, &id])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null());
                    let _ = cmd.status();
                }
            }
        }
    }
}

/// Adds to `out` the paths of fields that `rust` has and `cli` does not.
/// Array items share one path (`hosts[].jobs`), so a field is reported once.
fn collect_missing(rust: &Value, cli: &Value, path: &str, out: &mut BTreeSet<String>) {
    match (rust, cli) {
        (Value::Object(r), Value::Object(c)) => {
            for (key, rv) in r {
                let p = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                match c.get(key) {
                    Some(cv) => collect_missing(rv, cv, &p, out),
                    None => {
                        out.insert(p);
                    }
                }
            }
        }
        (Value::Array(r), Value::Array(c)) => {
            for (rv, cv) in r.iter().zip(c) {
                collect_missing(rv, cv, &format!("{path}[]"), out);
            }
        }
        _ => {}
    }
}

/// Parses `cli` into `T` and fails if `T` has fields that the CLI did not send.
/// `optional` lists the paths that the CLI sends only in some cases, for example `error`.
fn assert_contract<T: DeserializeOwned + Serialize>(
    what: &str,
    cli: &Value,
    optional: &[&str],
) -> T {
    let parsed: T = serde_json::from_value(cli.clone())
        .unwrap_or_else(|e| panic!("{what}: Rust types cannot parse the CLI output: {e}"));
    let mut missing = BTreeSet::new();
    collect_missing(
        &serde_json::to_value(&parsed).unwrap(),
        cli,
        "",
        &mut missing,
    );
    missing.retain(|p| !optional.contains(&p.as_str()));
    assert!(
        missing.is_empty(),
        "{what}: Rust expects fields that the CLI did not send: {missing:?}\nCLI output: {cli:#}"
    );
    parsed
}

/// Fails if the array at `pointer` is empty: an empty array checks no item fields.
fn assert_non_empty(what: &str, cli: &Value, pointer: &str) {
    let len = cli
        .pointer(pointer)
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    assert!(
        len > 0,
        "{what}: `{pointer}` is empty, its item fields are not checked"
    );
}

fn host_index(cli: &Value, name: &str) -> usize {
    cli["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .position(|h| h["name"] == name)
        .unwrap_or_else(|| panic!("host {name} not in the status output"))
}

fn task(host: &str, cmd: &str) -> RunTaskRequest {
    RunTaskRequest {
        host: host.into(),
        groups: Vec::new(),
        label: "contract".into(),
        cwd: String::new(),
        cmd: cmd.into(),
        bg: false,
        exclusive: false,
        locks: Vec::new(),
        sync_local_dir: None,
        capture_changes: false,
        queue_priority: None,
        prefer_measured: false,
        forecast_choice: false,
    }
}

#[tokio::test]
async fn measured_auto_reports_a_standard_choice_and_never_uses_a_standalone_sync() {
    let fleet = FakeFleet::new();
    let source = fleet.root.join("catalog");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("input.txt"), "test").unwrap();
    let mut request = task("auto", "cat input.txt");
    request.prefer_measured = true;
    request.sync_local_dir = Some(source.to_string_lossy().into_owned());
    request.cwd = "~/custom".into();
    let error = fleet.client.run_task(&request).await.unwrap_err();
    assert!(error.to_string().contains("empty worker folder"));
    for worker in WORKERS {
        assert!(
            !fleet
                .root
                .join("workers")
                .join(worker)
                .join("custom")
                .exists()
        );
    }
    request.cwd.clear();
    let job = fleet.client.run_task(&request).await.unwrap();
    assert!(job.ok && !job.job_id.is_empty() && WORKERS.contains(&job.host.as_str()));
    assert!(matches!(
        job.measured,
        Some(fleet_core::cli::MeasuredPick::Standard)
    ));
    assert!(
        job.pick_reason
            .as_deref()
            .is_some_and(|s| s.contains("measured=standard pick"))
    );
}

#[tokio::test]
async fn dashboard_can_cancel_an_actual_waiting_cli_request_and_keep_the_active_job() {
    use std::time::Duration;
    let fleet = FakeFleet::new();
    let client = &fleet.client;
    assert!(client.queue().await.unwrap().is_empty());
    let active = client.run_task(&task("w1", "sleep 30")).await.unwrap();
    let mut request = task("w1", "echo queued");
    request.queue_priority = Some("high".into());
    assert!(client.preview(&request).contains("--queue --priority high"));
    let pending = client.run_task(&request);
    tokio::pin!(pending);
    let cancel = async {
        loop {
            if let Some(ticket) = client.queue().await.unwrap().first() {
                assert_eq!(ticket.status, "waiting");
                assert_eq!(ticket.host, "w1");
                assert_eq!(ticket.priority, "high");
                assert_eq!(ticket.label, "contract");
                client.cancel_queued(&ticket.id).await.unwrap();
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(12), async {
        tokio::join!(&mut pending, cancel)
    })
    .await
    .expect("waiting CLI must reply after cancellation");
    assert_eq!(
        result
            .unwrap_err()
            .downcast_ref::<fleet_core::cli::QueueEnd>(),
        Some(&fleet_core::cli::QueueEnd::Cancelled)
    );
    assert!(client.queue().await.unwrap().is_empty());
    client.kill_job("w1", &active.job_id).await.unwrap();
}

#[tokio::test]
async fn status_output_matches_rust_types() {
    let fleet = FakeFleet::new();
    // A finished job fills `history` on w2. A running job fills `jobs` on w1.
    fleet
        .raw_json(["run", "--host", "w2", "--json", "--", "echo done"])
        .await;
    let mut request = task("w1", "sleep 30");
    request.locks.push("test-service".into());
    let running = fleet
        .client
        .run_task(&request)
        .await
        .expect("run_task through the app code");

    let cli = fleet
        .raw_json([
            "status",
            "--json",
            "--timeout",
            "6",
            "--history",
            "12",
            "--rex",
        ])
        .await;
    let w1 = host_index(&cli, "w1");
    let w2 = host_index(&cli, "w2");
    for pointer in [
        format!("/hosts/{w1}/jobs"),
        format!("/hosts/{w2}/history"),
        format!("/hosts/{w1}/containers"),
        format!("/hosts/{w1}/stale_containers"),
        format!("/hosts/{w1}/active_procs"),
    ] {
        assert_non_empty("fleet status", &cli, &pointer);
    }
    let parsed: FleetStatusResponse = assert_contract("fleet status", &cli, &[]);
    assert!(parsed.ok);
    assert_eq!(parsed.hosts[w1].jobs[0].id, running.job_id);
    assert_eq!(parsed.hosts[w1].jobs[0].locks, request.locks);

    let snap = fleet.client.fetch_status().await.expect("fetch_status");
    assert_eq!(snap.hosts.len(), WORKERS.len());
    assert!(snap.history().iter().any(|j| j.host == "w2"));

    let (tx, mut rx) = tokio::sync::mpsc::channel(WORKERS.len());
    let deferred = [("w2".into(), "w2".into())];
    fleet
        .client
        .stream_status(true, &deferred, tx)
        .await
        .unwrap();
    let mut names = BTreeSet::new();
    while let Some((pos, status)) = rx.recv().await {
        assert_eq!(status.name, WORKERS[pos]);
        assert_eq!(status.reachable, pos == 0);
        assert_eq!(status.transport == "deferred", pos == 1);
        names.insert(status.name);
    }
    assert_eq!(names.len(), WORKERS.len());
}

#[tokio::test]
async fn clean_audit_output_matches_rust_types() {
    let fleet = FakeFleet::new();
    let cli = fleet.raw_json(["clean", "--json", "--timeout", "6"]).await;
    for pointer in ["/stale_containers", "/disk_warnings", "/mutagen_issues"] {
        assert_non_empty("fleet clean", &cli, pointer);
    }
    let parsed: CleanAuditResponse = assert_contract("fleet clean", &cli, &[]);
    assert!(parsed.ok);
    assert!(!parsed.stale_containers[0].suggested_cmd.is_empty());
    assert_eq!(parsed.disk_warnings.len(), 1);
    assert_eq!(parsed.disk_warnings[0].host, "w2");
    let issues = fleet.client.fetch_mutagen_issues().await.unwrap();
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].name, parsed.mutagen_issues[0].name);
}

#[tokio::test]
async fn app_project_settings_round_trip_and_limit_auto_sync_into_a_custom_directory() {
    let fleet = FakeFleet::new();
    let project = fleet.root.join("repo");
    std::fs::create_dir(&project).unwrap();
    for (name, paths) in [("w1", vec![]), ("w2", vec![project.clone()])] {
        let current = fleet.client.worker_settings(name, None).await.unwrap();
        let mut next = current.clone();
        next.allowed_projects = Some(paths);
        let saved = fleet
            .client
            .worker_settings(name, Some((&current, &next, None)))
            .await
            .unwrap();
        assert_eq!(saved.allowed_projects, next.allowed_projects);
        assert_ne!(saved.revision, current.revision);
    }
    let mut request = task("auto", "true");
    request.cwd = "~/fleet-work/allowed".into();
    request.sync_local_dir = Some(project.to_str().unwrap().into());
    let job = fleet.client.run_task(&request).await.unwrap();
    assert_eq!(job.host, "w2");
    assert!(!fleet.root.join("workers/w1/fleet-work").exists());
    let current = fleet.client.worker_settings("w1", None).await.unwrap();
    let mut reset = current.clone();
    reset.allowed_projects = None;
    let restored = fleet
        .client
        .worker_settings("w1", Some((&current, &reset, None)))
        .await
        .unwrap();
    assert_eq!(restored.allowed_projects, None);
}

#[tokio::test]
async fn run_pick_sync_and_kill_match_rust_types() {
    let fleet = FakeFleet::new();
    let src = fleet.root.join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("a.txt"), "alpha\n").unwrap();
    let src_dir = src.to_string_lossy().into_owned();

    let pick = fleet.raw_json(["pick", "--json"]).await;
    let host = pick["host"].as_str().unwrap();
    assert!(pick["ok"] == true && !host.is_empty());

    let target = format!("{host}:~/fleet-work/contract-sync");
    let sync = fleet
        .raw_json(["sync", src_dir.as_str(), target.as_str(), "--json"])
        .await;
    assert_eq!(sync["ok"], true);

    let run: RunTaskResponse = assert_contract(
        "fleet run --bg",
        &fleet
            .raw_json([
                "run", "--host", "w2", "--bg", "--no-rex", "--json", "--", "sleep 30",
            ])
            .await,
        &["error"],
    );
    assert!(run.ok && !run.launched_via.is_empty());

    // The app code path: pick a host, sync into an explicit dir, run there, then kill the job.
    let mut req = task("auto", "cat a.txt; sleep 30");
    req.cwd = "~/fleet-work/contract-app".into();
    req.sync_local_dir = Some(src_dir);
    let started = fleet
        .client
        .run_task(&req)
        .await
        .expect("run_task with sync");
    assert!(!started.job_id.is_empty() && !started.host.is_empty());
    fleet
        .client
        .kill_job(&started.host, &started.job_id)
        .await
        .expect("kill_job");
}

#[tokio::test]
async fn next_simulates_status_launch_stream_and_stop_in_a_private_home() {
    let fleet = tempfile::tempdir().unwrap();
    let client = FleetClient::configured(
        Monitor::demo_at(fleet.path().join(".config/fleet-next")),
        PathBuf::from(env!("CARGO_BIN_EXE_fleet-next-rs")),
        std::env::var("PATH").unwrap(),
        vec![("HOME".into(), fleet.path().to_string_lossy().into_owned())],
    );
    let snap = client.fetch_status().await.unwrap();
    assert_eq!(snap.hosts.len(), 3);
    for host in &snap.hosts {
        assert_eq!(host.transport, "simulation");
        assert!(host.reachable && host.cores > 0 && host.effective_disk_total_gb() > 0.0);
    }
    let clean = client
        .fleet_cmd()
        .args(["clean", "--json"])
        .output()
        .await
        .unwrap();
    assert!(clean.status.success());
    let audit: CleanAuditResponse = serde_json::from_slice(&clean.stdout).unwrap();
    assert!(audit.ok);
    let job = client
        .run_task(&task("demo-mac", "echo test"))
        .await
        .unwrap();
    assert_eq!(job.launched_via, "simulation");
    client.kill_job(&job.host, &job.job_id).await.unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    client
        .stream_logs(&job.host, &job.job_id, 80, tx)
        .await
        .unwrap();
    let mut text = String::new();
    while let Some(chunk) = rx.recv().await {
        text.push_str(&chunk);
    }
    assert!(text.contains("[simulation] stopped"), "{text}");
}

#[tokio::test]
async fn failed_json_pick_preserves_container_diagnostics() {
    let fleet = FakeFleet::new();
    let out = fleet
        .client
        .fleet_cmd()
        .args(["pick", "--json", "--need", "macos"])
        .output()
        .await
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let failure: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(failure["ok"], false);
    for worker in WORKERS {
        let host = &failure["hosts"][host_index(&failure, worker)];
        for field in ["containers", "stale_containers"] {
            assert_eq!(
                host[field][0]["name"], "fleet-contract-old",
                "{worker} {field}"
            );
        }
    }
}

#[tokio::test]
async fn dashboard_forecast_does_not_pin_a_worker_that_filled_up_before_launch() {
    use fleet_core::monitor::{PickChange, PickRejection};
    let fleet = FakeFleet::new();
    let first = fleet
        .client
        .run_task(&task("w1", "sleep 30"))
        .await
        .unwrap();
    assert!(first.pick_change.is_none());
    let response = fleet
        .client
        .run_task_with_preview(&task("auto", "sleep 30"), Some("w1"))
        .await
        .unwrap();
    assert_eq!(response.host, "w2");
    assert_eq!(
        response.pick_change,
        Some(PickChange::Rejected(PickRejection::Slots {
            used: 1,
            max: 1
        }))
    );
    assert!(!response.job_id.is_empty());
}
