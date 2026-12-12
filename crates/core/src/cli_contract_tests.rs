//! Contract tests for the Python reference or the Rust binary selected with FLEET_TEST_CLI.
//!
//! Each test runs the real CLI against two fake workers on this machine: a fake `ssh` runs the
//! "remote" command locally with HOME set to the worker directory. No network is used.
//!
//! The serde types use `#[serde(default)]`, so a renamed or removed CLI field still parses and
//! the app silently shows an empty value. The tests therefore compare field names: every field
//! that a Rust type serializes must be present in the raw CLI output.

use super::*;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

const WORKERS: [&str; 2] = ["w1", "w2"];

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
  *pcpu=*) echo 16.0 ;;
  *) exec /bin/ps "$@" ;;
esac
"#;

/// Fake `df`: a nearly full disk (5 GB free), so `fleet clean` reports a disk warning.
const FAKE_DF: &str = r#"#!/bin/sh
echo 'Filesystem 1024-blocks Used Available Capacity Mounted on'
echo 'fake 104857600 99614720 5242880 95% /'
"#;

/// Fake `mutagen`: one session with conflicts, so `fleet clean` reports a mutagen issue.
const FAKE_MUTAGEN: &str = r#"#!/bin/sh
echo 'Name: fleet-contract'
echo 'Status: Watching for changes'
echo 'Conflicts: 2'
"#;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Takes the fake `ssh` from the Python tests, so both test suites use one copy.
/// One change: fake tools in `$HOME/.fake` come first in PATH. Remote scripts put
/// `/opt/homebrew/bin` first themselves, so the fake `ssh` also edits that line in the command.
fn fake_ssh_script() -> String {
    let path = repo_root().join("cli/tests/test_fleet.py");
    let src = std::fs::read_to_string(&path).expect("read cli/tests/test_fleet.py");
    let start = src
        .find("FAKE_SSH = r\"\"\"")
        .expect("FAKE_SSH in test_fleet.py")
        + "FAKE_SSH = r\"\"\"".len();
    let len = src[start..].find("\"\"\"").expect("end of FAKE_SSH");
    let script = src[start..start + len].replace(
        "#!/bin/sh",
        r#"#!/bin/sh
export FLEET_FAKE_ROOT="$(dirname "$0")/workers""#,
    );
    let exec = r#"exec /bin/sh -c "$*""#;
    assert!(
        script.contains(exec),
        "FAKE_SSH no longer ends with `{exec}`"
    );
    script.replace(
        exec,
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
    root: PathBuf,
    client: FleetClient,
}

impl FakeFleet {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let name = format!(
            "fleet-contract-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let root = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();

        for w in WORKERS {
            write_exec(&root.join("workers").join(w).join(".fake/ps"), FAKE_PS);
            write_exec(
                &root.join("workers").join(w).join(".fake/docker"),
                FAKE_DOCKER,
            );
        }
        // Only w2 has a nearly full disk, so w1 stays a normal target for jobs.
        write_exec(&root.join("workers/w2/.fake/df"), FAKE_DF);
        write_exec(&root.join("bin/mutagen"), FAKE_MUTAGEN);
        write_exec(&root.join("fake-ssh"), &fake_ssh_script());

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
        let client = FleetClient {
            monitor: Monitor::read_only(root.join("hosts.json"), root.join("fake-ssh"), None),
            fleet_bin: std::env::var_os("FLEET_TEST_CLI")
                .map(PathBuf::from)
                .unwrap_or_else(|| repo_root().join("cli/reference.py")),
            enriched_path: format!("{}:{path}", s(root.join("bin"))),
            extra_env: vec![
                ("FLEET_CONFIG".into(), s(root.join("hosts.json"))),
                ("FLEET_SSH".into(), s(root.join("fake-ssh"))),
                ("FLEET_FAKE_ROOT".into(), s(root.join("workers"))),
                ("FLEET_STATE_DIR".into(), s(root.join("client-state"))),
                ("FLEET_SESSION".into(), "contract".into()),
                ("NO_COLOR".into(), "1".into()),
            ],
        };
        Self { root, client }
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
                    let mut cmd = std::process::Command::new(&self.client.fleet_bin);
                    cmd.env("PATH", &self.client.enriched_path)
                        .envs(self.client.extra_env.iter().map(|(k, v)| (k, v)))
                        .args(["kill", w, &id])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null());
                    let _ = cmd.status();
                }
            }
        }
        let _ = std::fs::remove_dir_all(&self.root);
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
        label: "contract".into(),
        cwd: String::new(),
        cmd: cmd.into(),
        bg: false,
        exclusive: false,
        fast_single: false,
        sync_local_dir: None,
    }
}

#[tokio::test]
async fn status_output_matches_rust_types() {
    let fleet = FakeFleet::new();
    // A finished job fills `history` on w2. A running job fills `jobs` on w1.
    fleet
        .raw_json(["run", "--host", "w2", "--json", "--", "echo done"])
        .await;
    let running = fleet
        .client
        .run_task(&task("w1", "sleep 30"))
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

    // The app code path accepts the same flags and output.
    let snap = fleet.client.fetch_status().await.expect("fetch_status");
    assert_eq!(snap.response.hosts.len(), WORKERS.len());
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
    let cli = fleet.raw_json(CLEAN_AUDIT_ARGS).await;
    for pointer in ["/stale_containers", "/disk_warnings", "/mutagen_issues"] {
        assert_non_empty("fleet clean", &cli, pointer);
    }
    let parsed: CleanAuditResponse = assert_contract("fleet clean", &cli, &[]);
    assert!(parsed.ok);
    assert!(!parsed.stale_containers[0].suggested_cmd.is_empty());

    let audit = fleet
        .client
        .fetch_clean_audit()
        .await
        .expect("fetch_clean_audit");
    assert_eq!(audit.disk_warnings[0].host, "w2");
    let issues = fleet.client.fetch_mutagen_issues().await.unwrap();
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].name, audit.mutagen_issues[0].name);
}

#[tokio::test]
async fn next_simulates_status_launch_stream_and_stop_in_a_private_home() {
    let fleet = FakeFleet::new();
    let mut client = FleetClient::discover();
    client.monitor = Monitor::demo_at(fleet.root.join(".config/fleet-next"));
    client.extra_env = vec![("HOME".into(), fleet.root.to_string_lossy().into_owned())];
    let snap = client.fetch_status().await.unwrap();
    assert!(snap.response.ok);
    assert_eq!(snap.response.hosts.len(), 3);
    for host in &snap.response.hosts {
        assert_eq!(host.transport, "simulation");
        assert!(host.reachable && host.cores > 0 && host.effective_disk_total_gb() > 0.0);
    }
    assert!(client.fetch_clean_audit().await.unwrap().ok);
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
async fn run_pick_sync_and_kill_match_rust_types() {
    let fleet = FakeFleet::new();
    let src = fleet.root.join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("a.txt"), "alpha\n").unwrap();
    let src_dir = src.to_string_lossy().into_owned();

    let pick: PickResponse = assert_contract(
        "fleet pick",
        &fleet.raw_json(["pick", "--json"]).await,
        &["error"],
    );
    assert!(pick.ok && !pick.host.is_empty());

    let target = format!("{}:~/fleet-work/contract-sync", pick.host);
    let sync: SyncResponse = assert_contract(
        "fleet sync",
        &fleet
            .raw_json(["sync", src_dir.as_str(), target.as_str(), "--json"])
            .await,
        &["error"],
    );
    assert!(sync.ok);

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
async fn dashboard_updates_without_any_python_executable() {
    let dir = tempfile::tempdir().unwrap();
    let mut client = FleetClient::discover();
    client.monitor = Monitor::demo_at(dir.path().to_path_buf());
    client.fleet_bin = dir.path().join("no-python");
    client.enriched_path.clear();
    let (tx, mut rx) = tokio::sync::mpsc::channel(4);
    client.stream_status(true, &[], tx).await.unwrap();
    let mut names = BTreeSet::new();
    while let Some((_, row)) = rx.recv().await {
        assert_eq!(row.transport, "simulation");
        names.insert(row.name);
    }
    assert_eq!(names.len(), 3);
    assert!(client.fetch_mutagen_issues().await.unwrap().is_empty());
}
