//! End-to-end tests use real Rust binaries, disposable worker homes and a local SSH double.

use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
#[path = "compatibility/clone_base.rs"]
mod clone_base;
#[path = "compatibility/commit_base.rs"]
mod commit_base;
#[path = "compatibility/copies.rs"]
mod copies;
#[path = "compatibility/distributed.rs"]
mod distributed;
#[path = "compatibility/forward.rs"]
mod forward;
#[path = "compatibility/measured.rs"]
mod measured;

const CLI: &str = env!("CARGO_BIN_EXE_fleet");
const AGENT: &str = env!("CARGO_BIN_EXE_fleet-agent");
const DEMO: &str = env!("CARGO_BIN_EXE_fleet-next-rs");
#[path = "compatibility/forecast_learning.rs"]
mod forecast_learning;
#[path = "compatibility/large_pool.rs"]
mod large_pool;
#[path = "compatibility/mcp.rs"]
mod mcp;
#[path = "compatibility/predict.rs"]
mod predict;
#[path = "compatibility/queue.rs"]
mod queue;
#[path = "compatibility/restored.rs"]
mod restored;
#[path = "compatibility/skill_distributed.rs"]
mod skill_distributed;
#[path = "compatibility/stage.rs"]
mod stage;
#[path = "compatibility/templates.rs"]
mod templates;
#[path = "compatibility/unreachable.rs"]
mod unreachable;

fn executable(path: &Path, script: &str) {
    fs::write(path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

struct Pool(tempfile::TempDir);
impl Pool {
    fn new() -> Self {
        // Keep socket names below the macOS Unix-domain socket path limit.
        let tmp = tempfile::Builder::new()
            .prefix("f4-")
            .tempdir_in(Path::new("/tmp").canonicalize().unwrap())
            .unwrap();
        let root = tmp.path();
        for host in ["w1", "w2"] {
            fs::create_dir_all(root.join("workers").join(host)).unwrap();
        }
        fs::create_dir(root.join("bin")).unwrap();
        let identity = "[user]\nname = Test\nemail = test@example.invalid\n";
        fs::write(root.join(".gitconfig"), identity).unwrap();
        executable(&root.join("ssh"), include_str!("fixtures/ssh.sh"));
        for program in ["python", "python3"] {
            executable(
                &root.join("bin").join(program),
                "#!/bin/sh\ntouch \"$FLEET_FAKE_ROOT/interpreter\"\nexit 98\n",
            );
        }
        let pool = Self(tmp);
        pool.catalog(
            json!([{"name":"w1","ssh":"w1","max_jobs":2,"primary":true,"capabilities":["linux"]}]),
        );
        pool
    }
    fn root(&self) -> &Path {
        self.0.path()
    }
    fn catalog(&self, value: Value) {
        fs::write(self.root().join("hosts.json"), value.to_string()).unwrap();
    }
    fn worker(&self) -> PathBuf {
        self.root().join("workers/w1")
    }
    fn state(&self) -> PathBuf {
        self.worker().join(".local/state/fleet")
    }
    fn cmd(&self, bin: &str) -> Command {
        let r = self.root();
        let mut c = Command::new(bin);
        c.env_clear()
            .current_dir(r)
            .env("HOME", r)
            .env(
                "PATH",
                format!("{}/bin:{}", r.display(), std::env::var("PATH").unwrap()),
            )
            .env("FLEET_CONFIG", r.join("hosts.json"))
            .env("FLEET_STATE_DIR", r.join("state"))
            .env("FLEET_FAKE_ROOT", r.join("workers"))
            .env("FLEET_SSH", r.join("ssh"))
            .env("FLEET_SESSION", "test-one")
            .env("DOCKER_HOST", "unix:///nonexistent-fleet-tests.sock");
        c
    }
    fn raw(&self, args: &[&str], code: i32) -> Output {
        let output = self.cmd(CLI).args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(code), "{args:?} {output:?}");
        output
    }
    fn get(&self, args: &[&str], code: i32) -> Value {
        let result = self.raw(&[&["--json"], args].concat(), code);
        serde_json::from_slice(&result.stdout).unwrap_or_else(|_| panic!("Bad JSON {result:?}"))
    }
    fn ok(&self, args: &[&str]) -> Value {
        self.get(args, 0)
    }
    fn isolated_sync(&self, repo: &Path, target: &str, rsync: &Path) -> Value {
        let repo = repo.to_str().unwrap();
        let out = self
            .cmd(CLI)
            .env("FLEET_RSYNC", rsync)
            .args(["--json", "sync", repo, target, "--git", "--isolated"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    }
    /// Stands in for Docker on both workers. A file per tag is the image store.
    /// The runner searches this directory first, ahead of a real Docker on the test machine.
    fn fake_docker(&self) {
        for worker in ["w1", "w2"] {
            let bin = self
                .root()
                .join("workers")
                .join(worker)
                .join(".local/share/mise/shims");
            fs::create_dir_all(&bin).unwrap();
            executable(
                &bin.join("docker"),
                r#"#!/bin/sh
store="$HOME/docker-images"
mkdir -p "$store"
case "$1 $2" in
  "image inspect")
    for last; do :; done
    test -f "$store/$last" || exit 1
    case "$*" in *Size*) echo 2048000 ;; esac ;;
  "image rm") rm "$store/$3" ;;
  "build -f")
    test -f "$3" || exit 9
    for last; do :; done
    test -f "$last/Gemfile" && test -f "$last/lib/a.rb" && test ! -e "$last/secret" || exit 8
    echo build >> "$HOME/builds"
    : > "$store/$5" ;;
  *) exit 7 ;;
esac
"#,
            );
        }
    }
    /// Two probes on the test runner can see different load and active processes.
    /// Keep the worker's own image stamps, affinity and job records, but fix its capacity and load.
    fn fixed_worker_metrics(&self) {
        let ssh = include_str!("fixtures/ssh.sh").replace(
            "exec /bin/sh",
            r#"case "$*" in
  *"===META==="*)
    probe=$(/bin/sh -c "$*") || exit $?
    printf '%s\n' "$probe" | awk '
      /^===META===$/ {
        print
        print "CORES=8\nCPU_SUM=0\nLOAD=0.25 0.25 0.25"
        print "MemTotal: 16777216\nMemAvailable: 8388608"
        print "DISK=67108864 33554432 33554432 50%"
        next
      }
      /^===JOBS===$/ { jobs = 1 }
      /^===PROCS===$/ { print; exit }
      jobs || /^(NOW|IMAGES|AFFINITY|CARGO_CACHE|IMAGE_CACHE)=/ { print }
    '
    exit $? ;;
esac
exec /bin/sh"#,
        );
        executable(&self.root().join("ssh"), &ssh);
    }
    fn install(&self) {
        let s = self.ok(&["agent", "install", "w1", "--binary", AGENT]);
        assert_eq!(s["installed_version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(s["running"], false);
    }
    fn start(&self) -> Value {
        self.install();
        let a = self.ok(&["agent", "start", "w1"]);
        assert_eq!(a["running"], true);
        assert_eq!(a["protocol"], "1");
        a
    }
    fn online(&self) -> Value {
        eventually(|| {
            let d = self.ok(&["daemon", "status"]);
            (d["workers"][0]["connected"] == true).then_some(d)
        })
    }
    fn launch(&self, cmd: &str) -> String {
        self.ok(&["run", "--host", "w1", "--bg", "--no-rex", "--", cmd])["job_id"]
            .as_str()
            .unwrap()
            .into()
    }
    /// Wait until the runner records its process group.
    fn started(&self, id: &str) {
        let group = self.state().join(format!("jobs/{id}.pgid"));
        eventually(|| group.is_file().then_some(()));
    }
    /// Hold each new runner after it claims its start marker and before it publishes its PID.
    /// A runner that outlives its test sees that its home is gone and ends.
    fn hold_runners(&self) {
        let shims = self.worker().join(".local/share/mise/shims");
        fs::create_dir_all(&shims).unwrap();
        executable(
            &shims.join("mktemp"),
            concat!(
                "#!/bin/sh\ncase \"$1\" in */jobs/*)\n  touch \"$HOME/claimed\"\n",
                "  while [ -d \"$HOME\" ] && [ ! -f \"$HOME/go\" ]; do sleep 0.05; done;;\nesac\n",
                "exec /usr/bin/mktemp \"$@\"\n"
            ),
        );
    }
    fn launch_held(&self, cmd: &str) -> String {
        let home = self.worker();
        let _ = fs::remove_file(home.join("claimed"));
        let _ = fs::remove_file(home.join("go"));
        let id = self.launch(cmd);
        eventually(|| home.join("claimed").exists().then_some(()));
        id
    }
    /// Let a held runner continue and wait until it ends.
    fn release(&self, id: &str) {
        fs::write(self.worker().join("go"), "").unwrap();
        let script = format!("{id}.run.sh");
        eventually(|| {
            let list = self
                .cmd("ps")
                .args(["-axww", "-o", "command="])
                .output()
                .unwrap();
            (!String::from_utf8_lossy(&list.stdout).contains(&script)).then_some(())
        });
    }
}
fn eventually<T>(action: impl FnMut() -> Option<T>) -> T {
    eventually_within(14, action)
}
fn eventually_within<T>(secs: u64, mut action: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        if let Some(v) = action() {
            return v;
        }
        assert!(Instant::now() < deadline, "Condition did not become true");
        thread::sleep(Duration::from_millis(100));
    }
}
impl Drop for Pool {
    fn drop(&mut self) {
        let _ = self.cmd(CLI).args(["daemon", "stop"]).output();
        for host in ["w1", "w2"] {
            let dir = self.root().join("workers").join(host);
            let bin = dir.join(".local/share/fleet/agent/fleet-agent");
            if bin.is_file() {
                let _ = Command::new(bin).env("HOME", dir).arg("stop").output();
            }
        }
        if !thread::panicking() {
            assert!(
                !self.root().join("workers/interpreter").exists(),
                "Unexpected interpreter invocation"
            );
        }
    }
}

#[test]
fn worker_project_policy_pins_paths_and_preserves_catalog_edits() {
    let p = Pool::new();
    p.catalog(json!([{"name":"w1", "custom":42}, {"name":"w2"}]));
    let source = p.root().join("source tree");
    fs::create_dir(&source).unwrap();
    symlink(&source, p.root().join("shortcut")).unwrap();
    let original = p.ok(&["policy", "w1"]);
    let rule = p.ok(&[
        "policy",
        "w1",
        "--allow-project",
        "shortcut",
        "--allow-project",
        "source tree",
        "--allow-project",
        "bin",
    ]);
    assert_eq!(
        rule["settings"]["allowed_projects"],
        json!([source, p.root().join("bin")])
    );
    let stale = original["settings"]["revision"].as_str().unwrap();
    p.get(
        &["policy", "w1", "--projects", "all", "--revision", stale],
        1,
    );
    p.get(&["policy", "w1", "--allow-project", "missing"], 1);
    let saved = p.ok(&["policy", "w1", "--slots", "3"]);
    assert_eq!(
        saved["settings"]["allowed_projects"],
        rule["settings"]["allowed_projects"]
    );
    let closed = p.ok(&["policy", "w1", "--projects", "none"]);
    assert_eq!(closed["settings"]["allowed_projects"], json!([]));
    p.ok(&["policy", "w1", "--projects", "all"]);
    let rows = p.ok(&["hosts"]);
    assert!(rows["hosts"][0].get("allowed_projects").is_none());
    assert_eq!(rows["hosts"][0]["custom"], 42);
    assert_eq!(rows["hosts"][0]["max_jobs"], 3);
    assert!(rows["hosts"][1].get("allowed_projects").is_none());
}

#[test]
fn project_rules_block_sync_before_ssh_even_with_a_matching_label() {
    let p = Pool::new();
    let allowed = p.root().join("allowed/repo");
    let private = p.root().join("private/repo");
    fs::create_dir_all(&allowed).unwrap();
    fs::create_dir_all(&private).unwrap();
    symlink(&private, allowed.join("link")).unwrap();
    p.catalog(json!([
        {"name":"w1","aliases":["alias"],"allowed_projects":[allowed]},
        {"name":"w2","allowed_projects":[]}
    ]));
    let trap = p.root().join("never");
    executable(&trap, "#!/bin/sh\ntouch \"$HOME/contacted\"\nexit 99\n");
    for args in [
        "run --host alias --sync private/repo --project repo -- true",
        "run --sync private/repo --no-profile --wait-lock 2 -- true",
        "run --host w1 --force --sync allowed/repo/link --isolated -- true",
        "run --host auto --sync private/repo --ref HEAD --dry-run -- true",
        "sync private/repo alias:~/fleet-work/repo --delete --force",
        "sync allowed/repo/link w1 --git",
        "sync private/repo w1 --ref HEAD",
        "sync allowed/repo w2 --dry-run",
    ] {
        let out = p
            .cmd(CLI)
            .env("FLEET_SSH", &trap)
            .env("FLEET_RSYNC", &trap)
            .arg("--json")
            .args(args.split_ascii_whitespace())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{args:?} {out:?}");
        let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(
            reply["error"]
                .as_str()
                .unwrap()
                .contains("allowed_projects"),
            "{reply}"
        );
        assert!(!p.root().join("contacted").exists(), "{args:?}");
    }
}

#[test]
fn revocation_during_directory_preparation_prevents_the_push() {
    let p = Pool::new();
    fs::create_dir(p.root().join("repo")).unwrap();
    fs::write(p.root().join("repo/private"), "private").unwrap();
    let mock = include_str!("fixtures/ssh.sh").replace(
        "host=\"$1\"",
        r#"host="$1"
printf '%s' '[{"name":"w1","allowed_projects":[]}]' > "$FLEET_CONFIG""#,
    );
    executable(&p.root().join("ssh"), &mock);
    let spy = p.root().join("spy-rsync");
    executable(
        &spy,
        "#!/bin/sh\n[ \"$1\" = --version ] || touch \"$HOME/pushed\"\n",
    );
    let out = p
        .cmd(CLI)
        .env("FLEET_RSYNC", spy)
        .args(["--json", "sync", "repo", "w1"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("allowed_projects"));
    assert!(!p.root().join("pushed").exists());
}

#[test]
fn auto_only_probes_permitted_workers_and_rechecks_join_after_revocation() {
    let r = SyncRepo::new();
    let p = &r.pool;
    p.catalog(json!([
        {"name":"w1","primary":true,"capabilities":["group:home"],"allowed_projects":[]},
        {"name":"w2","capabilities":["group:office"],"allowed_projects":[r.repo],"min_free_disk_gb":0,"min_free_ram_gb":0,"busy_cpu_pct":100000}
    ]));
    executable(
        &p.root().join("ssh"),
        &include_str!("fixtures/ssh.sh").replace(
            "host=\"$1\"",
            "host=\"$1\"\ntouch \"$FLEET_FAKE_ROOT/$host/probed\"",
        ),
    );
    symlink(&r.repo, p.root().join("shortcut")).unwrap();
    let launch = || {
        p.cmd(CLI)
            .env("FLEET_RSYNC", &r.rsync)
            .args([
                "--json",
                "run",
                "--sync",
                "shortcut",
                "--ref",
                "HEAD",
                "--join",
                "--bg",
                "--group",
                "home",
                "--fallback-group",
                "office",
                "--no-rex",
                "--",
                "sleep 20",
            ])
            .output()
            .unwrap()
    };
    let out = launch();
    assert!(out.status.success(), "{out:?}");
    let job: Value = serde_json::from_slice(&out.stdout).unwrap();
    let id = job["job_id"].as_str().unwrap();
    assert_eq!(job["host"], "w2");
    assert!(!p.worker().join("probed").exists());
    assert!(p.root().join("workers/w2/probed").exists());
    assert!(
        Path::new(job["cwd"].as_str().unwrap())
            .join("one/active")
            .is_file()
    );
    eventually(|| {
        p.root()
            .join(format!("workers/w2/.local/state/fleet/jobs/{id}.pgid"))
            .is_file()
            .then_some(())
    });
    assert_eq!(
        p.ok(&["policy", "w2", "--projects", "none"])["settings"]["allowed_projects"],
        json!([])
    );
    let refused = launch();
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    assert!(String::from_utf8_lossy(&refused.stdout).contains("allowed_projects"));
    p.ok(&["kill", "w2", id]);
}

#[test]
fn policy_guards_pinned_jobs_and_preserves_catalog_and_existing_jobs() {
    let p = Pool::new();
    p.catalog(json!([{"name":"w1","custom":42,"min_free_disk_gb":0.001},{"name":"w2","min_free_disk_gb":0.001}]));
    let launch = p.ok(&[
        "run",
        "--host",
        "w1",
        "--bg",
        "--no-rex",
        "--agent",
        "codex",
        "--task",
        "Проверка API",
        "--project",
        "demo",
        "--",
        "sleep 1",
    ]);
    assert_eq!(launch["caller"], "codex");
    assert_eq!(launch["session"], "test-one");
    let id = launch["job_id"].as_str().unwrap();
    let before = p.ok(&["policy", "w1"]);
    p.ok(&[
        "policy",
        "w1",
        "--mode",
        "drain",
        "--minutes",
        "30",
        "--slots",
        "3",
    ]);
    p.get(
        &[
            "policy",
            "w1",
            "--mode",
            "active",
            "--revision",
            before["settings"]["revision"].as_str().unwrap(),
        ],
        1,
    );
    let list = p.ok(&["status", "w1", "--compact", "--no-rex"]);
    assert_eq!(list["hosts"][0]["admission_blocked"], "drain");
    assert_eq!(p.ok(&["pick"])["host"], "w2");
    p.get(
        &[
            "run",
            "--host",
            "w1",
            "--force",
            "--bg",
            "--",
            "touch forbidden",
        ],
        1,
    );
    p.get(&["exec", "--host", "w1", "--", "touch forbidden"], 1);
    assert!(!p.worker().join("forbidden").exists());
    p.ok(&["policy", "w1", "--mode", "off"]);
    assert_eq!(
        p.ok(&["status", "w1", "--no-rex"])["hosts"][0]["transport"],
        "disabled"
    );
    let done = p.ok(&["wait", "w1", id, "--timeout", "15"]);
    assert_eq!(done["exit_code"], 0);
    p.ok(&["policy", "w1", "--mode", "active", "--ram", "999999"]);
    p.get(&["run", "--host", "w1", "--dry-run", "--", "true"], 1);
    p.get(&["policy", "w1", "--hours", "oops"], 1);
    let rows: Value =
        serde_json::from_slice(&fs::read(p.root().join("hosts.json")).unwrap()).unwrap();
    assert_eq!(rows[0]["custom"], 42);
    assert_eq!(rows[0]["max_jobs"], 3);
    assert_eq!(rows[1], json!({"name":"w2","min_free_disk_gb":0.001}));
}

#[test]
fn oh_my_pi_detection_respects_caller_overrides() {
    let p = Pool::new();
    let preview = |env: &[(&str, &str)], flags: &[&str]| {
        let run = p
            .cmd(CLI)
            .env("CLAUDECODE", "1")
            .envs(env.iter().copied())
            .args(["run", "--dry-run", "--json"])
            .args(flags)
            .args(["--", "true"])
            .output()
            .unwrap();
        assert!(run.status.success(), "{run:?}");
        serde_json::from_slice::<fleet_core::FleetJob>(&run.stdout).unwrap()
    };

    let omp = preview(&[("OMPCODE", "1")], &[]);
    assert_eq!(omp.caller, "omp");
    assert_eq!(omp.origin(), "Oh My Pi");
    assert_eq!(omp.session, "test-one");
    assert_eq!(preview(&[("OMP_NUM_THREADS", "8")], &[]).caller, "claude");
    assert_eq!(preview(&[("OMPCODE", "0")], &[]).caller, "claude");
    let overrides = [
        ("OMPCODE", "1"),
        ("FLEET_AGENT", "pi"),
        ("FLEET_CALLER", "codex"),
    ];
    assert_eq!(preview(&overrides[..2], &[]).caller, "pi");
    assert_eq!(preview(&overrides, &[]).caller, "codex");
    assert_eq!(preview(&overrides, &["--agent", "cursor"]).caller, "cursor");
}

#[test]
fn settings_of_an_agent_do_not_name_the_caller() {
    let p = Pool::new();
    let preview = |env: &[(&str, &str)]| {
        let mut run = p.cmd(CLI);
        run.envs(env.iter().copied());
        run.args(["run", "--dry-run", "--json", "--", "true"]);
        let out = run.output().unwrap();
        serde_json::from_slice::<fleet_core::FleetJob>(&out.stdout).unwrap()
    };
    let settings = [
        ("CODEX_HOME", "/home/me/.codex"),
        ("OPENCODE_CONFIG_DIR", "/home/me/opencode"),
        ("ANTIGRAVITY_EXECUTABLE_DATA_DIR", "/home/me/data"),
    ];
    assert_eq!(preview(&settings).caller, "user");
    for (key, caller, label) in [
        ("CODEX_THREAD_ID", "codex", "Codex"),
        ("ANTIGRAVITY_CONVERSATION_ID", "agy", "Antigravity"),
        ("OPENCODE_SESSION_ID", "opencode", "OpenCode"),
        ("PI_SESSION", "pi", "Pi"),
    ] {
        let job = preview(&[&settings[..], &[(key, "123456")]].concat());
        assert_eq!((job.caller.as_str(), job.origin()), (caller, label));
    }
}

#[test]
fn shipped_skill_previews_an_isolated_background_job_on_a_matching_worker() {
    let p = Pool::new();
    let installed = p.ok(&["skill", "sync"]);
    let guide = fs::read_to_string(installed["path"].as_str().unwrap()).unwrap();
    // Exercise the shipped single-line example as CLI arguments without invoking a shell.
    let example = guide
        .lines()
        .find(|line| line.starts_with("fleet run ") && line.contains("--dry-run"))
        .expect("missing background preview in the installed skill");
    let args: Vec<_> = example.split_ascii_whitespace().skip(1).collect();
    assert!(
        args.iter()
            .take_while(|&&arg| arg != "--")
            .any(|&arg| arg == "--dry-run")
    );
    let preview = |code| {
        let output = p.raw(&args, code);
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };

    // No single worker meets both requirements. Dropping either flag would select one.
    let mut hosts = json!([
        {"name":"w1", "os":"macos", "capabilities":["macos","docker"]},
        {"name":"w2", "os":"linux", "capabilities":["linux"]}
    ]);
    p.catalog(hosts.clone());
    assert_eq!(preview(1)["stage"], "select");
    hosts[1]["capabilities"] = json!(["linux", "docker"]);
    p.catalog(hosts);
    let plan = preview(0);
    assert_eq!(plan["host"], "w2");
    assert_eq!(plan["dry_run"], true);
    assert_eq!(plan["bg"], true);
    assert_eq!(plan["exclusive"], true);
    assert_eq!(plan["sync"]["isolated"], true);
    assert_eq!(plan["sync"]["dry_run"], true);
    assert!(plan.get("job_id").is_none());
}

#[test]
fn shipped_skill_previews_a_template_with_its_own_command_and_automatic_selection() {
    use fleet_core::settings::templates::{self, TaskTemplate};

    let p = Pool::new();
    p.fixed_worker_metrics();
    let installed = p.ok(&["skill", "sync"]);
    let guide = fs::read_to_string(installed["path"].as_str().unwrap()).unwrap();
    let template = TaskTemplate {
        name: "Build".into(),
        host: "auto".into(),
        group: None,
        cwd: String::new(),
        sync_local_dir: None,
        locks: vec!["compiler".into()],
        exclusive: false,
        bg: false,
        command: Some("echo saved".into()),
    };
    templates::save(&p.root().join("hosts.json"), &[], &[template]).unwrap();
    let example = |prefix: &str| {
        guide
            .lines()
            .find(|line| line.starts_with(prefix))
            .expect("missing template example in the installed skill")
            .split_ascii_whitespace()
            .skip(1)
            .collect::<Vec<_>>()
    };
    let names = p.raw(&example("fleet templates "), 0);
    assert_eq!(
        serde_json::from_slice::<Value>(&names.stdout).unwrap(),
        json!({"ok":true,"templates":["Build"]})
    );
    let args = example("fleet run --template ");
    let delimiter = args.iter().position(|&arg| arg == "--").unwrap();
    assert!(args[..delimiter].contains(&"--dry-run"));
    let output = p.raw(&args, 0);
    let plan: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(plan["dry_run"], true);
    assert_eq!(plan["host"], "w1");
    assert_eq!(plan["cmd"], "cargo build");
    assert_eq!(plan["label"], "Build");
    assert_eq!(plan["locks"], json!(["compiler"]));
    assert_eq!(plan["bg"], true);
    assert_eq!(plan["sync"]["isolated"], true);
    assert!(
        plan["pick_reason"]
            .as_str()
            .unwrap()
            .contains("measured=standard pick")
    );
    assert!(plan.get("job_id").is_none());
}

#[test]
fn test_result_examples_match_the_job_logs() {
    use fleet_core::test_summary::parse_tests;

    let passed = "running 3 tests\n\
                  test result: ok. 2 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.01s\n";
    let failed = format!(
        "running 1 test\ntest tests::save ... FAILED\n\
         test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n{passed}"
    );
    let filtered = "running 0 tests\n\
                    test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out; finished in 0.00s\n";

    // The skill quotes only the fields needed to decide what to report.
    let examples: Vec<Value> = include_str!("../../../skill/SKILL.md")
        .split("### ")
        .find(|section| section.starts_with("Reporting test results"))
        .unwrap()
        .split('`')
        .filter(|s| s.starts_with('{'))
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    let cases = [
        (passed, 0),
        (failed.as_str(), 101),
        (filtered, 0),
        ("", 0), // Both streams went to tests.log.
        ("Finished dev profile in 0.12s\n", 0),
    ];
    assert_eq!(examples.len(), cases.len());
    for (example, (log, code)) in examples.iter().zip(cases) {
        assert_eq!(example["exit_code"], code);
        let actual = parse_tests(log);
        assert_eq!(
            example.get("tests").is_some(),
            actual.is_some(),
            "{example}"
        );
        if let Some(summary) = actual {
            let fields = json!(summary);
            for (key, value) in example["tests"].as_object().unwrap() {
                assert_eq!(fields.get(key), Some(value), "{key} in {example}");
            }
        }
    }

    // Both command references show the complete summary of the second job.
    let expected =
        json!({"status":"finished", "exit_code":101, "tests":parse_tests(&failed).unwrap()});
    for doc in [
        include_str!("../../../docs/commands.md"),
        include_str!("../../../docs/commands.ru.md"),
    ] {
        let result = doc
            .split("```json\n")
            .skip(1)
            .filter_map(|s| serde_json::from_str::<Value>(s.split("```").next()?).ok())
            .find(|v| v.get("tests").is_some())
            .expect("missing test summary example");
        assert_eq!(result, expected);
    }
}

#[test]
fn automatic_origin_and_explicit_names_survive_the_agent() {
    let p = Pool::new();
    p.install();
    let run = p
        .cmd(CLI)
        .env_remove("FLEET_SESSION")
        .env("CLAUDE_CODE_SESSION_ID", "terminal-456")
        .env("FLEET_TASK", "Проверка типов")
        .args([
            "--json",
            "run",
            "--project",
            "shop",
            "--host",
            "w1",
            "--bg",
            "--no-rex",
            "--",
            "sleep 1",
        ])
        .output()
        .unwrap();
    let meta: Value = serde_json::from_slice(&run.stdout).unwrap();
    assert_eq!(meta["caller"], "claude");
    assert_eq!(meta["label"], "Проверка типов");
    assert_eq!(meta["session"], "terminal-456");
    let id = meta["job_id"].as_str().unwrap();
    p.ok(&["wait", "w1", id, "--timeout", "20"]);
    let entry =
        p.ok(&["status", "w1", "--history", "2", "--no-rex"])["hosts"][0]["history"][0].clone();
    assert_eq!(entry["project"], "shop");
    assert_eq!(entry["caller"], "claude");
    assert_eq!(entry["session"], "terminal-456");
    assert_eq!(entry["label"], "Проверка типов");
}

#[test]
fn sync_without_git_names_the_cache_and_recovers_an_interrupted_cleanup() {
    let p = Pool::new();
    p.install();
    fs::create_dir(p.root().join("catalog")).unwrap();
    fs::write(p.root().join("catalog/Cargo.lock"), "").unwrap();
    let lock = p.state().join("admit.lock");
    fs::create_dir_all(&lock).unwrap();
    fs::write(lock.join("cleanup.pid"), "2147483647").unwrap();
    let result = p.ok(&[
        "run",
        "--host",
        "w1",
        "--no-rex",
        "--sync",
        "catalog",
        "--isolated",
        "--cache",
        "--",
        r#"test -d "$HOME/fleet-cache/cargo-target/catalog""#,
    ]);
    assert_eq!(result["exit_code"], 0);
    assert!(!lock.exists());
    let report = p.ok(&["storage", "w1"]);
    assert_eq!(report["caches"][0]["name"], "catalog");
}

#[test]
fn disposable_cleanup_is_opt_in_and_preserves_kept_work_and_outputs() {
    let p = Pool::new();
    p.install();
    fs::create_dir(p.root().join("repo")).unwrap();
    let work = p.worker().join("fleet-work");
    let fail = |flags: &[&'static str]| {
        let head = ["run", "--host", "w1", "--sync", "repo", "--isolated"];
        let tail = ["--no-rex", "--", "exit 17"];
        let result = p.get(&[&head[..], flags, &tail].concat(), 17);
        result["job_id"].as_str().unwrap().to_owned()
    };
    // Move the failure into the past. Return the copy and its receipt.
    let aged = |id: &str, hours: u64| {
        let receipt = p.state().join("failed-copies").join(id);
        let saved: Value = serde_json::from_slice(&fs::read(&receipt).unwrap()).unwrap();
        let dir = work.join(saved["name"].as_str().unwrap());
        let time = std::time::SystemTime::now() - Duration::from_secs(hours * 3600);
        let files = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path());
        for path in files.chain([dir.clone(), receipt.clone()]) {
            fs::File::open(path).unwrap().set_modified(time).unwrap();
        }
        (dir, receipt)
    };
    let sweep = || p.ok(&["storage", "w1", "--sweep", "--at", "w1"])["removed"].clone();
    let clean_up = |dir: &Path| {
        assert!(dir.exists());
        p.ok(&["daemon", "start"]);
        eventually(|| (!dir.exists()).then_some(()));
        p.ok(&["daemon", "stop"]);
    };

    let id = fail(&[]);
    fail(&["--keep"]);
    let receipts = p.state().join("failed-copies");
    assert_eq!(fs::read_dir(receipts).unwrap().count(), 1);
    assert_eq!(p.ok(&["storage", "w1"])["copies"], 0);
    let (dir, receipt) = aged(&id, 31 * 24);
    assert_eq!(p.ok(&["storage", "w1"])["copies"], 1);
    p.get(&["storage", "w1", "--sweep", "--at", "different-host"], 1);
    assert!(dir.exists());
    // Results are outside the copy. They stay and do not keep the copy.
    let out = p.state().join("out").join(&id).join("unpulled");
    fs::write(&out, b"report").unwrap();
    assert_eq!(sweep(), 1);
    assert!(!dir.exists() && !receipt.exists() && out.is_file());
    let result = p.state().join("results").join(format!("{id}.json"));
    assert!(result.is_file());

    // With enough space a copy stays until the end of the period. A low disk does not wait.
    let (dir, _) = aged(&fail(&[]), 2);
    assert_eq!(sweep(), 0);
    let low = ["--disk", "1000000", "--limits", "normal"];
    p.ok(&[&["policy", "w1", "--cleanup-days", "14"], &low[..]].concat());
    clean_up(&dir);

    // An older agent rejects the disk limit and still cleans up by age.
    let agent = p.worker().join(".local/share/fleet/agent/fleet-agent");
    let real = agent.with_file_name("real");
    let (dir, _) = aged(&fail(&[]), 31 * 24);
    fs::rename(&agent, &real).unwrap();
    executable(
        &agent,
        "#!/bin/sh\n[ $# -lt 4 ] && exec \"$(dirname \"$0\")/real\" \"$@\"\n",
    );
    clean_up(&dir);
    fs::rename(&real, &agent).unwrap();
    // Only the copy with --keep is left.
    eventually(|| {
        let left = fs::read_dir(&work).unwrap().map(|e| e.unwrap().path());
        (left.filter(|path| path.is_dir()).count() == 1).then_some(())
    });
}

#[test]
fn disabling_a_worker_stops_polling_until_reenabled() {
    let p = Pool::new();
    p.start();
    p.ok(&["daemon", "start"]);
    p.online();
    p.ok(&["policy", "w1", "--mode", "off"]);
    eventually(|| {
        let d = p.ok(&["daemon", "status"]);
        (d["workers"] == json!([])).then_some(())
    });
    p.ok(&["policy", "w1", "--mode", "active"]);
    p.online();
    p.ok(&["daemon", "stop"]);
}

#[test]
fn dashboard_controls_only_the_selected_agent() {
    use fleet_core::{
        FleetClient, HostConfig, add_host_config_to, cli::AgentAction, monitor::Monitor,
    };
    use sha2::{Digest, Sha256};
    let p = Pool::new();
    let root = p.root();
    p.catalog(json!([{"name":"w2","ssh":"w2","custom":"keep"}]));
    let cli = root.join("Test App/Resources/cli");
    let agents = cli.join("agents");
    fs::create_dir_all(&agents).unwrap();
    fs::copy(CLI, cli.join("fleet")).unwrap();
    let client = FleetClient::configured(
        Monitor::read_only(root.join("hosts.json"), root.join("ssh"), None),
        cli.join("fleet"),
        format!("{}/bin:{}", root.display(), std::env::var("PATH").unwrap()),
        [
            ("HOME", root.to_owned()),
            ("FLEET_CONFIG", root.join("hosts.json")),
            ("FLEET_STATE_DIR", root.join("state")),
            ("FLEET_SSH", root.join("ssh")),
            ("FLEET_FAKE_ROOT", root.join("workers")),
        ]
        .into_iter()
        .map(|(k, v)| (k.into(), v.display().to_string()))
        .collect(),
    );
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        assert!(client.probe_new_host("missing").await.is_err());
        let probe = client.probe_new_host("w1").await.unwrap();
        let hosts = add_host_config_to(
            client.catalog(),
            HostConfig {
                name: "w1".into(),
                ssh: "w1".into(),
                os: probe.os,
                arch: probe.arch,
                max_jobs: probe.suggested_max_jobs,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(hosts.len(), 2);
        assert_eq!(hosts[0].extra["custom"], "keep");
        assert!(!p.worker().join(".local/share/fleet/agent").exists());
        assert!(
            FleetClient::discover()
                .agent("w1", AgentAction::Stop)
                .await
                .is_err()
        );
        assert!(client.agent("--json", AgentAction::Status).await.is_err());
        let uname = root.join("bin/uname");
        executable(&uname, "#!/bin/sh\necho 'Linux aarch64'\n");
        let unsupported = client.agent("w1", AgentAction::Status).await.unwrap();
        assert!(unsupported.installer.is_none() && !unsupported.installed);
        executable(&uname, "#!/bin/sh\necho 'Linux x86_64'\n");
        let missing = client.agent("w1", AgentAction::Status).await.unwrap();
        assert!(missing.installer.is_none() && !missing.installed);
        assert!(!p.state().exists());
        let original = fs::read(AGENT).unwrap();
        let digest: String = Sha256::digest(&original)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        for platform in ["linux-x86_64", "macos-arm64"] {
            fs::create_dir_all(agents.join(platform)).unwrap();
            fs::write(agents.join(platform).join("fleet-agent"), &original).unwrap();
        }
        fs::write(
            agents.join("SHA256SUMS"),
            format!("{digest}  linux-x86_64/fleet-agent\n{digest}  macos-arm64/fleet-agent\n"),
        )
        .unwrap();
        executable(&uname, "#!/bin/sh\necho 'Darwin arm64'\n");
        let mac = client
            .agent("w1", AgentAction::Status)
            .await
            .unwrap()
            .installer
            .unwrap();
        assert_eq!(mac.platform(), "macos-arm64");
        executable(&uname, "#!/bin/sh\necho 'Linux x86_64'\n");
        let plan = client
            .agent("w1", AgentAction::Status)
            .await
            .unwrap()
            .installer
            .unwrap();
        assert_eq!(plan.platform(), "linux-x86_64");
        assert_eq!(plan.target(), "w1");
        fs::remove_file(uname).unwrap();
        let install = AgentAction::Install(plan);
        assert!(client.agent("w2", install.clone()).await.is_err());
        p.catalog(json!([{"name":"w1","ssh":"w2"}]));
        assert!(client.agent("w1", install.clone()).await.is_err());
        p.catalog(json!([{"name":"w1","ssh":"w1"}]));
        let binary = agents.join("linux-x86_64/fleet-agent");
        fs::write(&binary, b"wrong bytes").unwrap();
        assert!(client.agent("w1", install.clone()).await.is_err());
        assert!(!p.worker().join(".local/share/fleet/agent").exists());
        fs::write(&binary, original).unwrap();
        let saved = client.agent("w1", install.clone()).await.unwrap();
        assert!(saved.installed && !saved.enabled && !saved.running && saved.installer.is_none());
        assert!(client.agent("w1", install).await.is_err());
        let idle = client.agent("w1", AgentAction::Status).await.unwrap();
        assert!(idle.installed && !idle.running && !idle.enabled);
        let live = client.agent("w1", AgentAction::Start).await.unwrap();
        assert!(live.running && live.enabled && live.pid.is_some());
        let restarted = client.agent("w1", AgentAction::Restart).await.unwrap();
        assert!(restarted.running && restarted.enabled);
        let off = client.agent("w1", AgentAction::Stop).await.unwrap();
        assert!(!off.running && !off.enabled);
        assert!(!root.join("workers/w2/.local").exists());
    });
}

#[test]
fn explicit_install_start_and_stop_are_idempotent() {
    let p = Pool::new();
    assert_eq!(p.ok(&["agent", "status", "w1"])["installed"], false);
    let agent = p.start();
    assert_eq!(agent["pid"], p.ok(&["agent", "start", "w1"])["pid"]);
    assert_eq!(p.ok(&["agent", "status", "w1"])["subscribers"], 0);
    assert_eq!(
        p.state()
            .join("agent")
            .metadata()
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    let next = p.ok(&["agent", "restart", "w1"]);
    assert_ne!(agent["pid"], next["pid"]);
    for _ in 0..2 {
        let off = p.ok(&["agent", "stop", "w1"]);
        assert_eq!(off["running"], false);
        assert_eq!(off["enabled"], false);
    }
    assert!(
        p.cmd(DEMO)
            .args(["agent", "start", "w1"])
            .output()
            .unwrap()
            .status
            .code()
            == Some(2)
    );
}

#[test]
fn invalid_binary_and_unmanaged_path_leave_existing_files_intact() {
    let p = Pool::new();
    let bin = p.worker().join(".local/share/fleet/agent/fleet-agent");
    fs::create_dir_all(bin.parent().unwrap()).unwrap();
    fs::write(&bin, "unmanaged").unwrap();
    p.get(&["agent", "install", "w1", "--binary", AGENT], 1);
    assert_eq!(fs::read_to_string(&bin).unwrap(), "unmanaged");
    fs::remove_file(&bin).unwrap();
    p.install();
    let bad = p.root().join("bad");
    executable(&bad, "#!/bin/sh\necho incompatible\n");
    p.get(
        &["agent", "install", "w1", "--binary", bad.to_str().unwrap()],
        1,
    );
    assert_eq!(fs::read(AGENT).unwrap(), fs::read(bin).unwrap());
}

#[test]
fn mixed_workers_explicit_probes_and_observer_replacement() {
    let p = Pool::new();
    p.start();
    p.catalog(json!([{"name":"w1","ssh":"w1"},{"name":"old","ssh":"w2"}]));
    let d = p.ok(&["daemon", "start"]);
    assert_eq!(p.ok(&["daemon", "start"])["pid"], d["pid"]);
    assert_eq!(p.get(&["daemon", "serve"], 1)["ok"], false);
    let row = eventually(|| {
        let s = p.ok(&["daemon", "status"]);
        let ws = s["workers"].as_array()?;
        ws.iter()
            .find(|row| row["name"] == "w1" && row["connected"] == true)
            .cloned()
    });
    assert_eq!(row["agent_version"], env!("CARGO_PKG_VERSION"));
    let hosts = p.ok(&["status"]);
    assert_eq!(hosts["hosts"][0]["transport"], "daemon");
    assert_eq!(hosts["hosts"][1]["transport"], "ssh");
    for flags in [&["--direct"][..], &["--history", "13"], &["--timeout", "3"]] {
        assert_eq!(
            p.ok(&[&["status", "w1"][..], flags].concat())["hosts"][0]["transport"],
            "ssh"
        );
    }
    p.catalog(json!([{"name":"w1","ssh":"w2"}]));
    let row = p.ok(&["status"]);
    assert_eq!(row["hosts"][0]["ssh"], "w2");
    assert_eq!(row["hosts"][0]["transport"], "ssh");
    fs::write(p.root().join("hosts.json"), "invalid").unwrap();
    eventually(|| {
        let d = p.ok(&["daemon", "status"]);
        (d["catalog_error"].is_string() && d["workers"] == json!([])).then_some(())
    });
}

#[test]
fn every_command_that_stops_the_daemon_at_the_same_time_succeeds() {
    let p = Pool::new();
    for _ in 0..5 {
        p.ok(&["daemon", "start"]);
        let stops: Vec<_> = (0..6)
            .map(|_| {
                let mut c = p.cmd(CLI);
                c.args(["--json", "daemon", "stop"]);
                c.stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap()
            })
            .collect();
        for stop in stops {
            let o = stop.wait_with_output().unwrap();
            assert!(o.status.success(), "{o:?}");
        }
        assert_eq!(p.ok(&["daemon", "status"])["running"], false);
    }
}

#[test]
fn two_clients_share_the_worker_and_disconnect_independently() {
    let p = Pool::new();
    let first = p.start();
    p.ok(&["daemon", "start"]);
    p.online();
    let second = p.root().join("second");
    let other = |action: &str| {
        p.cmd(CLI)
            .env("FLEET_STATE_DIR", &second)
            .args(["daemon", action])
            .output()
            .unwrap()
    };
    assert!(other("start").status.success());
    eventually(|| (p.ok(&["agent", "status", "w1"])["subscribers"] == 2).then_some(()));
    assert!(other("stop").status.success());
    p.ok(&["daemon", "stop"]);
    eventually(|| (p.ok(&["agent", "status", "w1"])["subscribers"] == 0).then_some(()));
    assert_eq!(first["pid"], p.ok(&["agent", "status", "w1"])["pid"]);
}

#[test]
fn agent_recovers_after_termination_but_stays_off_after_explicit_stop() {
    let p = Pool::new();
    let a = p.start();
    p.ok(&["daemon", "start"]);
    p.online();
    // Only the private agent returned from this worker fixture.
    let pid = a["pid"].as_u64().unwrap() as i32;
    assert!(pid > 1);
    assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
    eventually(|| {
        let info = p.ok(&["agent", "status", "w1"]);
        (info["running"] == true && info["pid"] != a["pid"]).then_some(())
    });
    p.online();
    p.ok(&["agent", "stop", "w1"]);
    eventually(|| (p.ok(&["status"])["hosts"][0]["transport"] == "ssh").then_some(()));
    assert_eq!(p.ok(&["agent", "status", "w1"])["enabled"], false);
}

#[test]
fn event_stream_and_history_are_preserved_across_job_changes() {
    let p = Pool::new();
    p.start();
    let state = p.state();
    fs::create_dir_all(state.join("jobs")).unwrap();
    let history = (0..14)
        .map(|id| format!("{{\"id\":\"{id}\",\"extra\":true}}\n"))
        .collect::<String>();
    fs::write(state.join("history.jsonl"), history).unwrap();
    p.ok(&["daemon", "start"]);
    p.online();
    assert_eq!(p.ok(&["status"])["hosts"][0]["history"], json!([]));
    let recent = p.ok(&["status", "--history", "2"]);
    assert_eq!(recent["hosts"][0]["history"][0]["id"], "12");
    assert_eq!(recent["hosts"][0]["history"][1]["extra"], true);
    let mut child = p
        .cmd(CLI)
        .args(["daemon", "events", "--json"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        for line in &mut lines {
            let Ok(line) = line else { break };
            if tx
                .send(serde_json::from_str::<Value>(&line).unwrap())
                .is_err()
            {
                break;
            }
        }
    });
    let event = |wanted: &str| {
        eventually(|| {
            rx.recv_timeout(Duration::from_secs(1))
                .ok()
                .filter(|v| v["kind"] == wanted)
        })
    };
    assert_eq!(event("ready")["host"], Value::Null);
    let file = state.join("jobs/test.json");
    fs::write(
        &file,
        json!({"id":"test","pid":std::process::id()}).to_string(),
    )
    .unwrap();
    assert_eq!(event("jobs")["host"], "w1");
    assert_eq!(p.ok(&["status"])["hosts"][0]["jobs"][0]["id"], "test");
    fs::remove_file(file).unwrap();
    assert_eq!(event("jobs")["host"], "w1");
    p.ok(&["daemon", "stop"]);
    child.wait().unwrap();
}

#[test]
fn worker_restart_does_not_cancel_or_repeat_a_job() {
    let p = Pool::new();
    p.start();
    let id = p.launch(r#"echo one >> runs; sleep 2; printf abc > "$FLEET_OUT/a b"; exit 7"#);
    p.ok(&["agent", "restart", "w1"]);
    let result = p.get(&["wait", "w1", &id, "--timeout", "12"], 7);
    assert_eq!(result["artifacts_count"], 1);
    assert_eq!(result["stage"], "run");
    assert_eq!(
        fs::read_to_string(p.worker().join("runs")).unwrap(),
        "one\n"
    );
    p.ok(&["pull", "w1", &id]);
    assert_eq!(
        fs::read(p.root().join("fleet-out/w1").join(&id).join("a b")).unwrap(),
        b"abc"
    );
}

#[test]
fn jobs_supervise_groups_signals_and_time_limits_with_and_without_agent() {
    let p = Pool::new();
    for native in [false, true] {
        if native {
            p.install()
        }
        let d = p.get(
            &[
                "run",
                "--host",
                "w1",
                "--",
                "sh -c 'kill -INT $$; echo survived'",
            ],
            130,
        );
        assert!(!d["tail"].as_str().unwrap().contains("survived"));
        let deadline = Instant::now();
        let d = p.get(
            &[
                "run",
                "--host",
                "w1",
                "--timeout",
                "1",
                "--",
                "echo started; sleep 8; echo late",
            ],
            124,
        );
        assert!(
            deadline.elapsed() < Duration::from_secs(7),
            "run timeout: native={native}: {d}"
        );
        assert_eq!(d["timed_out"], true);
        assert_eq!(d["job"]["timed_out"], true, "native={native}: {d}");
        assert_eq!(d["diagnostic"]["kind"], "job_timeout");
        assert!(d["tail"].as_str().unwrap().contains("timeout"));
        assert!(
            !d["tail"]
                .as_str()
                .unwrap()
                .lines()
                .any(|line| line == "late"),
            "native={native}: {d}"
        );
        let start = Instant::now();
        p.raw(
            &["exec", "--host", "w1", "--timeout", "1", "--", "sleep 8"],
            124,
        );
        assert!(
            start.elapsed() < Duration::from_secs(7),
            "exec timeout: native={native}"
        );
        let mut cat = p
            .cmd(CLI)
            .args(["exec", "--host", "w1", "--stdin", "--", "cat"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        cat.stdin.take().unwrap().write_all(b"input\n").unwrap();
        assert_eq!(cat.wait_with_output().unwrap().stdout, b"input\n");
    }
}

#[test]
fn verified_pull_ignores_links_preserves_conflicts_and_can_recover_manifest() {
    let p = Pool::new();
    for mode in ["plain", "helper", "rpc"] {
        if mode == "helper" {
            p.install();
        } else if mode == "rpc" {
            p.ok(&["agent", "start", "w1"]);
            p.ok(&["daemon", "start"]);
            assert_eq!(p.online()["workers"][0]["rpc"], true);
        }
        let j=p.ok(&["run","--host","w1","--",r#"cd "$FLEET_OUT"; mkdir sub; printf hello > 'sub/file "x"'; ln -s sub alias; ln -s . loop"#]);
        assert_eq!(j["artifacts_count"], 1);
        let id = j["job_id"].as_str().unwrap();
        let data = p.ok(&["pull", id]);
        assert_eq!(data["files"], 1);
        let dir = Path::new(data["dest"].as_str().unwrap());
        assert_eq!(p.ok(&["pull", "w1", id])["reused"], true);
        let file = dir.join("sub/file \"x\"");
        assert_eq!(fs::read(&file).unwrap(), b"hello");
        assert!(!dir.join("alias").exists());
        fs::write(&file, b"local").unwrap();
        p.get(&["pull", id], 1);
        assert_eq!(fs::read(&file).unwrap(), b"local");
        let remote = p.state().join("out").join(id).join("sub/file \"x\"");
        fs::write(remote, b"other").unwrap();
        p.get(&["pull", id, "--overwrite"], 1);
        assert_eq!(fs::read(&file).unwrap(), b"local");
        fs::remove_file(p.state().join("results").join(format!("{id}.json"))).unwrap();
        p.ok(&["pull", id, "--overwrite"]);
        assert_eq!(fs::read(file).unwrap(), b"other");
    }
}

#[test]
fn a_worker_without_the_agent_reads_many_files_in_one_process() {
    let p = Pool::new();
    // The runner searches this directory first.
    let bin = p.worker().join(".local/share/mise/shims");
    fs::create_dir_all(&bin).unwrap();
    executable(
        &bin.join("sha256sum"),
        r#"#!/bin/sh
echo call >> "$HOME/calls"
for tool in /usr/bin/sha256sum /bin/sha256sum; do [ ! -x "$tool" ] || exec "$tool" "$@"; done
exec /usr/bin/shasum -a 256 "$@"
"#,
    );
    let calls = || {
        let text = fs::read_to_string(p.worker().join("calls")).unwrap_or_default();
        text.lines().count()
    };
    let job = p.ok(&[
        "run",
        "--host",
        "w1",
        "--",
        r#"cd "$FLEET_OUT"; mkdir sub; i=0
        while [ $i -lt 600 ]; do echo "$i" > "sub/файл \"$i\""; i=$((i + 1)); done
        : > empty; echo tab > "$(printf 'a\tb')"; ln -s empty link"#,
    ]);
    assert_eq!(job["artifacts_count"], 602);
    let perl = p.cmd("perl").args(["-MDigest::SHA", "-e", "1"]).status();
    let perl = perl.is_ok_and(|status| status.success());
    assert_eq!(calls(), if perl { 0 } else { 602 });
    let id = job["job_id"].as_str().unwrap();
    let result = p.state().join("results").join(format!("{id}.json"));
    // The second pull builds the list again.
    for _ in 0..2 {
        let data = p.ok(&["pull", id, "--overwrite"]);
        assert_eq!(data["files"], 602);
        let dir = Path::new(data["dest"].as_str().unwrap());
        for i in 0..600 {
            let text = fs::read_to_string(dir.join(format!("sub/файл \"{i}\""))).unwrap();
            assert_eq!(text, format!("{i}\n"));
        }
        assert_eq!(fs::read(dir.join("a\tb")).unwrap(), b"tab\n");
        let _ = fs::remove_file(&result);
    }
}

#[test]
fn pull_after_a_stop_does_not_hide_the_files_of_the_job() {
    let p = Pool::new();
    for (cmd, code) in [
        (
            "echo report > \"$FLEET_OUT/report.txt\"; echo ready; sleep 30",
            1,
        ),
        ("mkdir \"$FLEET_OUT/empty\"; echo ready; sleep 30", 0),
    ] {
        let id = p.launch(cmd);
        let log = p.state().join(format!("logs/{id}.log"));
        eventually(|| {
            fs::read_to_string(&log)
                .ok()?
                .contains("ready")
                .then_some(())
        });
        // End the runner first: only the stop is left to write the result.
        let index = fs::read_to_string(p.state().join(format!("jobs/{id}.json"))).unwrap();
        let pid = serde_json::from_str::<Value>(&index).unwrap()["pid"].to_string();
        assert!(
            Command::new("kill")
                .args(["-STOP", &pid])
                .status()
                .unwrap()
                .success()
        );
        p.ok(&["kill", "w1", &id]);
        let answer = p.get(&["pull", "w1", &id], code);
        if code == 1 {
            let place = format!("w1 in ~/.local/state/fleet/out/{id}");
            assert!(
                answer["error"].as_str().unwrap().contains(&place),
                "{answer}"
            );
            assert!(p.state().join("out").join(&id).join("report.txt").exists());
        }
        assert_eq!(p.get(&["wait", "w1", &id], 137)["stopped"], true);
    }
}

#[test]
fn a_failed_download_keeps_the_code_of_a_stop_and_never_looks_like_success() {
    let p = Pool::new();
    for trap in ["", "trap 'exit 0' TERM; "] {
        let cmd =
            format!("{trap}echo x > \"$FLEET_OUT/f\"; echo ready; while :; do sleep 0.1; done");
        let mut c = p.cmd(CLI);
        c.env("FLEET_RSYNC", "/usr/bin/false").args([
            "--json", "run", "--host", "w1", "--no-rex", "--pull", "out", "--", &cmd,
        ]);
        let child = c
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let id = eventually(|| {
            let jobs = fs::read_dir(p.state().join("jobs")).ok()?;
            jobs.filter_map(|e| e.unwrap().file_name().into_string().ok())
                .find_map(|name| name.strip_suffix(".json").map(str::to_owned))
        });
        let log = p.state().join(format!("logs/{id}.log"));
        eventually(|| {
            fs::read_to_string(&log)
                .ok()?
                .contains("ready")
                .then_some(())
        });
        p.ok(&["kill", "w1", &id]);
        let o = child.wait_with_output().unwrap();
        let answer: Value = serde_json::from_slice(&o.stdout).unwrap();
        assert!(answer["pulled"].is_null(), "{answer}");
        if answer["stage"] == "pull" {
            // The command ended with 0, so only the download can fail.
            assert!(!trap.is_empty() && o.status.code() == Some(1), "{answer}");
        } else {
            // The stop can also hit the runner before it has the code or the list of files.
            assert_eq!(answer["stopped"], true, "{answer}");
            assert_eq!(o.status.code().map(i64::from), answer["exit_code"].as_i64());
            assert_ne!(o.status.code(), Some(0));
            assert!(!o.stderr.is_empty());
        }
        eventually(|| (!p.state().join(format!("jobs/{id}.json")).exists()).then_some(()));
    }
}

#[test]
fn a_recorded_exit_code_survives_an_interrupted_external_reader() {
    let p = Pool::new();
    // Model a late `pkill -TERM -P runner` without depending on which child
    // the scheduler runs first. An external cat of the code returns no bytes.
    let bin = p.worker().join(".local/share/mise/shims");
    fs::create_dir_all(&bin).unwrap();
    executable(
        &bin.join("cat"),
        r#"#!/bin/sh
case "$1" in */logs/*.rc) exit 143 ;; esac
exec /bin/cat "$@"
"#,
    );
    for code in [0, 7] {
        let job = p.get(
            &["run", "--host", "w1", "--", &format!("exit {code}")],
            code,
        );
        assert_eq!(job["exit_code"], code);
        assert!(job.get("stopped").is_none());
    }
}

#[test]
fn a_late_stop_marker_cannot_change_a_completed_command() {
    let p = Pool::new();
    // The writer closes the pipe after saving the code. Delay the stop
    // marker until that point, before the runner publishes the result.
    let bin = p.worker().join(".local/share/mise/shims");
    fs::create_dir_all(&bin).unwrap();
    executable(
        &bin.join("tee"),
        r#"#!/bin/sh
/usr/bin/tee "$@"
: > "$HOME/.local/state/fleet/jobs/$FLEET_JOB_ID.stopped"
"#,
    );
    for code in [0, 7] {
        let id = p.launch(&format!("exit {code}"));
        let result = p.get(&["wait", "w1", &id], code);
        assert_eq!(result["exit_code"], code, "{result}");
        assert!(result.get("stopped").is_none(), "{result}");
        assert!(!p.state().join(format!("jobs/{id}.stopped")).exists());
    }
}

#[test]
fn a_code_that_a_stop_cut_off_still_gives_a_readable_result() {
    let p = Pool::new();
    // The writer of the code opened its file and got the signal before the write.
    let cmd = "writer=$(ps -o ppid= -p $PPID); kill -KILL $writer; \
        : > \"$HOME/.local/state/fleet/logs/$FLEET_JOB_ID.rc\"";
    let id = p.launch(cmd);
    let answer = p.get(&["wait", "w1", &id], 1);
    assert_eq!(answer["exit_code"], 1, "{answer}");
    assert!(answer.get("stopped").is_none(), "{answer}");

    // fleet kill marks the job before sending TERM to the writer.
    let marked = format!(": > \"$HOME/.local/state/fleet/jobs/$FLEET_JOB_ID.stopped\"; {cmd}");
    let id = p.launch(&marked);
    let answer = p.get(&["wait", "w1", &id], 143);
    assert_eq!(answer["exit_code"], 143, "{answer}");
    assert_eq!(answer["stopped"], true, "{answer}");
}

#[test]
fn timeout_waiting_is_distinct_from_cancellation() {
    let p = Pool::new();
    p.start();
    let id = p.launch("echo active; sleep 30");
    let log = p.state().join(format!("logs/{id}.log"));
    eventually(|| {
        let text = fs::read_to_string(&log).ok()?;
        text.contains("active").then_some(())
    });
    let d = p.get(&["wait", &id, "--timeout", "1"], 124);
    assert_eq!(d["status"], "timeout");
    assert_eq!(d["ok"], true);
    assert!(d.get("stopped").is_none() && d.get("timed_out").is_none());
    assert!(d.get("exit_code").is_none());
    assert_eq!(d["diagnostic"]["kind"], "wait_timeout");
    assert_eq!(
        d["diagnostic"]["next_step"],
        format!("fleet wait w1 {id} --json")
    );
    assert!(d["tail"].as_str().unwrap().contains("active"));
    p.ok(&["kill", "w1", &id]);
    let result = p
        .cmd(CLI)
        .args(["wait", "w1", &id, "--timeout", "5", "--json"])
        .output()
        .unwrap();
    let d: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(d["status"], "finished");
    assert_ne!(d["exit_code"], 0);
    assert_eq!(p.ok(&["agent", "status", "w1"])["running"], true);
}

#[test]
fn two_stops_of_one_job_record_one_end_and_keep_an_existing_result() {
    let p = Pool::new();
    // Only `fleet kill` can record the end of a runner without a published PID.
    p.hold_runners();
    let recorded = |id: &str| -> Vec<Value> {
        let text = fs::read_to_string(p.state().join("history.jsonl")).unwrap_or_default();
        let lines = text.lines().filter(|line| line.contains(id));
        lines
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    };
    for _ in 0..4 {
        let id = p.launch_held("true");
        let stops: Vec<_> = (0..2)
            .map(|_| {
                let mut stop = p.cmd(CLI);
                stop.args(["kill", "w1", &id]).stdout(Stdio::null());
                stop.stderr(Stdio::null()).spawn().unwrap()
            })
            .collect();
        for mut stop in stops {
            stop.wait().unwrap();
        }
        p.release(&id);
        let ends = recorded(&id);
        assert_eq!(ends.len(), 1, "{ends:?}");
        assert_eq!(ends[0]["exit_code"], 137);
        assert_eq!(p.get(&["wait", "w1", &id], 137)["status"], "finished");
        assert!(!p.state().join(format!("jobs/{id}.ending")).exists());
    }

    // A result without a history line: the stop restores the line with the code of the result.
    let id = p.launch_held("true");
    let result = json!({"id":id,"exit_code":3,"schema_version":1,"artifacts":[]});
    fs::write(
        p.state().join(format!("results/{id}.json")),
        result.to_string(),
    )
    .unwrap();
    p.ok(&["kill", "w1", &id]);
    p.release(&id);
    let ends = recorded(&id);
    assert_eq!(ends.len(), 1, "{ends:?}");
    assert_eq!(ends[0]["exit_code"], 3);

    // A guard that a cut-off stop left behind delays the next stop and does not block it.
    let id = p.launch_held("true");
    fs::write(p.state().join(format!("jobs/{id}.ending")), "").unwrap();
    p.ok(&["kill", "w1", &id]);
    p.release(&id);
    assert_eq!(recorded(&id).len(), 1);
    assert_eq!(p.get(&["wait", "w1", &id], 137)["status"], "finished");
    assert!(!p.state().join(format!("jobs/{id}.ending")).exists());
}

#[test]
fn kill_during_a_launch_keeps_the_command_from_running() {
    let p = Pool::new();
    p.hold_runners();
    let id = p.launch_held("touch \"$HOME/ran\"");
    p.ok(&["kill", "w1", &id]);
    p.release(&id);
    assert!(!p.worker().join("ran").exists());
    assert_eq!(p.ok(&["jobs", "w1"])["hosts"][0]["jobs"], json!([]));
    // A launch that waits for the job learns that it was stopped.
    let result = p.get(&["wait", "w1", &id], 137);
    assert_eq!(result["status"], "finished");
    assert_eq!(result["stopped"], true);
    assert_eq!(result["job"]["cmd"], "touch \"$HOME/ran\"");
    let again = p.raw(&["kill", "w1", &id], 1);
    assert!(String::from_utf8_lossy(&again.stderr).contains("not running"));
}

#[test]
fn a_result_tells_a_stop_from_a_command_that_ended_by_itself() {
    let p = Pool::new();
    let ready = p.worker().join("ready");
    let history = |id: &str| {
        let text = fs::read_to_string(p.state().join("history.jsonl")).unwrap();
        let lines = text
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap());
        let mut rows: Vec<_> = lines.filter(|row| row["id"] == id).collect();
        assert_eq!(rows.len(), 1, "{rows:?}");
        rows.remove(0)
    };
    // The agent sends the same runner as the client.
    for agent in [false, true] {
        if agent {
            p.start();
        }
        // The command decides about the code. On a slow machine the stop can end the runner before
        // it records that code. A client that already waits learns the cause too.
        for (command, codes) in [
            ("touch ready; exec sleep 60", &[143][..]),
            (
                "trap 'exit 0' TERM; touch ready; while :; do sleep 0.1; done",
                &[0, 143],
            ),
        ] {
            let _ = fs::remove_file(&ready);
            let id = p.launch(command);
            eventually(|| ready.exists().then_some(()));
            let waiting = p
                .cmd(CLI)
                .args(["--json", "wait", "w1", &id])
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            p.ok(&["kill", "w1", &id]);
            let out = waiting.wait_with_output().unwrap();
            let result: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(result["stopped"], true, "{result}");
            assert_eq!(result["diagnostic"]["kind"], "stopped");
            let code = result["exit_code"].as_i64().unwrap() as i32;
            assert!(codes.contains(&code), "{result}");
            assert_eq!(history(&id)["stopped"], true);
            assert!(!p.state().join(format!("jobs/{id}.stopped")).exists());
            let text = p.raw(&["wait", "w1", &id], code);
            let text = String::from_utf8_lossy(&text.stdout);
            assert!(
                text.contains(&format!("exit={code} (stopped by fleet kill)")),
                "{text}"
            );
        }
        for code in [137, 143] {
            let command = format!("kill -{} $$", code - 128);
            let result = p.get(&["run", "--host", "w1", "--", &command], code);
            assert!(result.get("stopped").is_none(), "{result}");
            assert_eq!(result["diagnostic"]["kind"], "command", "{result}");
            let id = result["job_id"].as_str().unwrap();
            assert!(history(id).get("stopped").is_none());
        }
    }

    // Nothing is left to stop: the worker restarted, for example.
    let _ = fs::remove_file(&ready);
    let id = p.launch("touch ready; exec sleep 60");
    eventually(|| ready.exists().then_some(()));
    let job = fs::read_to_string(p.state().join(format!("jobs/{id}.json"))).unwrap();
    let job: Value = serde_json::from_str(&job).unwrap();
    let group = fs::read_to_string(p.state().join(format!("jobs/{id}.pgid"))).unwrap();
    for target in [job["pid"].to_string(), format!("-{}", group.trim())] {
        p.cmd("kill")
            .args(["-KILL", "--", &target])
            .status()
            .unwrap();
        eventually(|| {
            let alive = p.cmd("kill").args(["-0", "--", &target]).output().unwrap();
            (!alive.status.success()).then_some(())
        });
    }
    // The log pipe of the dead runner can still record the code of the command.
    let _ = fs::remove_file(p.state().join(format!("logs/{id}.rc")));
    p.ok(&["kill", "w1", &id]);
    let result = p.get(&["wait", "w1", &id], 137);
    assert!(result.get("stopped").is_none(), "{result}");
    assert!(history(&id).get("stopped").is_none());
}

#[test]
fn kill_accepts_a_runner_that_ends_during_the_check() {
    let p = Pool::new();
    let id = p.launch("sleep 60");
    p.started(&id);
    let bin = p.worker().join(".local/bin");
    fs::create_dir_all(&bin).unwrap();
    // The runner is alive before this check and gone after it.
    executable(
        &bin.join("ps"),
        "#!/bin/sh\nkill -KILL \"$2\"\nfor i in 1 2 3 4 5 6 7 8 9; do kill -0 \"$2\" || exit; sleep 0.2; done\n",
    );
    p.ok(&["kill", "w1", &id]);
    assert_eq!(p.ok(&["jobs", "w1"])["hosts"][0]["jobs"], json!([]));
    assert_eq!(p.get(&["wait", "w1", &id], 137)["exit_code"], 137);
}

#[test]
fn version_reports_the_build_and_the_version_flag_keeps_its_line() {
    let p = Pool::new();
    let version = env!("CARGO_PKG_VERSION");
    // The install scripts compare these two lines.
    let flag = |bin: &str| {
        let output = p.cmd(bin).arg("--version").output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    assert_eq!(flag(CLI), format!("fleet {version}\n"));
    assert_eq!(flag(AGENT), format!("fleet-agent {version}\n"));

    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        other => other,
    };
    let platform = format!("{}-{arch}", std::env::consts::OS);
    // Cargo builds the test and the programs with the same variables.
    let commit = option_env!("FLEET_BUILD_COMMIT").map(str::trim);
    let commit = commit.filter(|commit| !commit.is_empty());
    // The command needs no catalog.
    fs::remove_file(p.root().join("hosts.json")).unwrap();
    let report = p.ok(&["version"]);
    let expected = json!({"ok":true,"version":version,"commit":commit,"platform":platform});
    assert_eq!(report, expected);
    let text = String::from_utf8(p.cmd(CLI).arg("version").output().unwrap().stdout).unwrap();
    let lines: Vec<_> = text.lines().collect();
    let commit = commit.unwrap_or("unknown");
    assert_eq!(
        lines,
        [
            format!("fleet {version}"),
            format!("commit    {commit}"),
            format!("platform  {platform}")
        ]
    );
    let output = p.cmd(AGENT).arg("version").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let mut agent: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(agent["protocol"], "1");
    agent.as_object_mut().unwrap().remove("protocol");
    agent["ok"] = true.into();
    assert_eq!(agent, expected);
    // The simulator has no such command.
    let demo = p.cmd(DEMO).arg("version").output().unwrap();
    assert_eq!(demo.status.code(), Some(2), "{demo:?}");
}

#[test]
fn catalog_init_never_clobbers_or_uses_simulator_and_sessions_are_scoped() {
    let p = Pool::new();
    let cfg = p.root().join("hosts.json");
    p.get(&["init"], 1);
    assert_eq!(p.ok(&["hosts"])["hosts"][0]["name"], "w1");
    // A reserved slot counts before its job has a record.
    let marker = p.state().join("jobs/pending.starting");
    fs::create_dir_all(marker.parent().unwrap()).unwrap();
    let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs();
    fs::write(&marker, now.to_string()).unwrap();
    let menu = p.raw(&["status", "--swiftbar", "--no-rex"], 0).stdout;
    let menu = String::from_utf8(menu).unwrap();
    assert!(menu.starts_with("w1:1j\n---\n"), "{menu}");
    fs::remove_file(marker).unwrap();
    let job = p.get(&["run", "--host", "w1", "--", "echo ok; exit 255"], 255);
    assert_eq!(job["status"], "finished");
    assert_eq!(p.get(&["wait", "--last"], 255)["job_id"], job["job_id"]);
    assert!(
        !p.cmd(CLI)
            .env("FLEET_SESSION", "different")
            .args(["kill", "--last"])
            .status()
            .unwrap()
            .success()
    );
    fs::remove_file(&cfg).unwrap();
    assert_eq!(p.get(&["status"], 1)["ok"], false);
    p.ok(&["init"]);
    assert!(cfg.is_file());
    p.get(&["init"], 1);
}

#[test]
fn demo_does_not_execute_commands_or_create_a_worker() {
    let p = Pool::new();
    let demo = |args: &[&str]| {
        let r = p.cmd(DEMO).arg("--json").args(args).output().unwrap();
        assert!(r.status.success(), "{r:?}");
        serde_json::from_slice::<Value>(&r.stdout).unwrap()
    };
    let hosts = demo(&["status"]);
    assert!(
        hosts["hosts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|h| h["transport"] == "simulation")
    );
    let j = demo(&[
        "run",
        "--host",
        "demo-mac",
        "--bg",
        "--",
        "touch must-not-exist",
    ]);
    let id = j["job_id"].as_str().unwrap();
    demo(&["kill", "demo-mac", id]);
    assert!(!p.root().join("must-not-exist").exists());
    assert!(!p.state().exists());
}

#[test]
fn profile_images_build_once_per_input_set_and_gc_removes_them() {
    let p = Pool::new();
    p.catalog(json!([
        {"name":"w1","ssh":"w1","max_jobs":2,"capabilities":["linux"]},
        {"name":"w2","ssh":"w2","max_jobs":2,"capabilities":["linux","docker"]}
    ]));
    p.fake_docker();
    let dir = p.root().join("project");
    fs::create_dir_all(dir.join("lib")).unwrap();
    for (file, text) in [
        ("Dockerfile.dev", "FROM scratch"),
        ("Gemfile", "one"),
        ("lib/a.rb", "a"),
        ("secret", "no"),
    ] {
        fs::write(dir.join(file), text).unwrap();
    }
    let profile = dir.join(".fleet.json");
    let image = |extra: &str| {
        format!(
            r#"{{"images":[{{"name":"app.dev","dockerfile":"Dockerfile.dev","inputs":["Gemfile","lib"]{extra}}}]}}"#
        )
    };
    let run = |host: &'static str, command: &'static str| {
        vec![
            "run",
            "--host",
            host,
            "--sync",
            dir.to_str().unwrap(),
            "--isolated",
            "--",
            command,
        ]
    };
    let show = "echo \"tag=$FLEET_IMAGE_APP_DEV\"";
    for bad in [
        r#"{"images":[{"name":"App"}]}"#,
        r#"{"images":[{"name":"app","dockerfile":"../Dockerfile"}]}"#,
        r#"{"images":[{"name":"app","inputs":["a b"]}]}"#,
        r#"{"images":[{"name":"app","context":"."}]}"#,
        r#"{"images":[{"name":"a-b"},{"name":"a.b"}]}"#,
        r#"{"images":[{"name":"app"}],"env":{"FLEET_IMAGE_APP":"x"}}"#,
    ] {
        fs::write(&profile, bad).unwrap();
        assert_eq!(p.get(&run("w1", show), 1)["stage"], "validate", "{bad}");
    }
    fs::write(&profile, image("")).unwrap();

    // An image needs Docker, so automatic choice skips the worker without it.
    let plan = p.ok(&[
        "run",
        "--host",
        "auto",
        "--sync",
        dir.to_str().unwrap(),
        "--dry-run",
        "--",
        show,
    ]);
    assert_eq!(plan["host"], "w2");
    assert_eq!(
        plan["images"],
        json!([{"name":"app.dev","env":"FLEET_IMAGE_APP_DEV","dockerfile":"Dockerfile.dev","inputs":["Gemfile","lib"]}])
    );
    // A run without a synced copy has no inputs, so it ignores the images.
    let plain = p.ok(&[
        "run",
        "--host",
        "w1",
        "--",
        "echo \"plain=${FLEET_IMAGE_APP_DEV:-none}\"",
    ]);
    assert!(plain["tail"].as_str().unwrap().contains("plain=none"));

    let tag = |j: &Value| {
        let tail = j["tail"].as_str().unwrap();
        let tag = tail.lines().find_map(|l| l.strip_prefix("tag=")).unwrap();
        assert!(
            tag.starts_with("app.dev:fleet-") && tag.len() == 30,
            "{tail}"
        );
        tag.to_owned()
    };
    let builds = || fs::read_to_string(p.worker().join("builds")).map_or(0, |s| s.lines().count());
    let first = p.ok(&run("w1", show));
    assert!(
        first["tail"]
            .as_str()
            .unwrap()
            .contains("fleet: building image app.dev:fleet-")
    );
    let again = p.ok(&run("w1", show));
    assert_eq!(tag(&first), tag(&again));
    assert_eq!(builds(), 1);
    assert_eq!(p.ok(&["stats", "w1"])["analytics"]["setup"]["count"], 2);

    // A file outside the inputs keeps the tag. A changed input gives a new image.
    fs::write(dir.join("secret"), "changed").unwrap();
    assert_eq!(tag(&p.ok(&run("w1", show))), tag(&first));
    fs::write(dir.join("lib/a.rb"), "b").unwrap();
    let changed = p.ok(&run("w1", show));
    assert_ne!(tag(&changed), tag(&first));
    assert_eq!(builds(), 2);

    // Setup runs after the images and reads the same variable.
    fs::write(
        &profile,
        image("").replacen('{', r#"{"setup":"echo \"setup=$FLEET_IMAGE_APP_DEV\"","#, 1),
    )
    .unwrap();
    let both = p.ok(&run("w1", show));
    assert!(
        both["tail"]
            .as_str()
            .unwrap()
            .contains(&format!("setup={0}\ntag={0}", tag(&changed)))
    );

    fs::write(&profile, image("").replace("\"lib\"", "\"missing\"")).unwrap();
    let failed = p.get(&run("w1", "touch \"$HOME/must-not-run\""), 2);
    assert_eq!(failed["stage"], "setup");
    assert!(!p.worker().join("must-not-run").exists());
    assert_eq!(builds(), 2);

    let store = p.worker().join("docker-images");
    let preview = p.ok(&["gc", "w1", "--older-than", "0"]);
    assert_eq!(preview["hosts"][0]["images"], 2, "{preview}");
    assert_eq!(fs::read_dir(&store).unwrap().count(), 2);
    let applied = p.ok(&["gc", "w1", "--older-than", "0", "--apply"]);
    assert_eq!(applied["hosts"][0]["images"], 2, "{applied}");
    assert_eq!(fs::read_dir(&store).unwrap().count(), 0);
    assert_eq!(
        p.ok(&["gc", "w1", "--older-than", "0"])["hosts"][0]["images"],
        0
    );
}

#[test]
fn cpus_hint_reaches_the_job_and_yields_to_the_profile_env() {
    let p = Pool::new();
    let dir = p.root().join("project");
    fs::create_dir(&dir).unwrap();
    let profile = dir.join(".fleet.json");
    let show = "echo \"c=$FLEET_CPUS cargo=$CARGO_BUILD_JOBS make=$MAKEFLAGS go=$GOMAXPROCS\"";
    let run = |extra: &[&'static str]| {
        let mut args = vec!["run", "--host", "w1", "--sync", dir.to_str().unwrap()];
        args.extend(extra);
        args.extend(["--isolated", "--", show]);
        args
    };
    // Without a setting the job sees no hint.
    let plain = p.ok(&run(&[]));
    assert!(
        plain["tail"]
            .as_str()
            .unwrap()
            .contains("c= cargo= make= go=")
    );
    fs::write(&profile, r#"{"cpus":3,"env":{"MAKEFLAGS":"-j1"}}"#).unwrap();
    let hinted = p.ok(&run(&[]));
    let tail = hinted["tail"].as_str().unwrap();
    assert!(tail.contains("c=3 cargo=3 make=-j1 go=3"), "{tail}");
    assert_eq!(hinted["job"]["cpus"], 3);
    let flagged = p.ok(&run(&["--cpus", "7"]));
    let tail = flagged["tail"].as_str().unwrap();
    assert!(tail.contains("c=7 cargo=7 make=-j1 go=7"), "{tail}");
    let plan = p.ok(&run(&["--dry-run"]));
    let names = plan["env"].as_array().unwrap();
    assert!(names.contains(&json!("FLEET_CPUS")) && names.contains(&json!("CARGO_BUILD_JOBS")));
    let free = p.ok(&run(&["--no-profile", "--cpus", "2"]));
    assert!(
        free["tail"]
            .as_str()
            .unwrap()
            .contains("c=2 cargo=2 make=-j2 go=2")
    );
    assert_eq!(p.get(&run(&["--cpus", "0"]), 1)["stage"], "validate");
    for bad in [r#"{"cpus":0}"#, r#"{"cpus":"4"}"#, r#"{"cpus":2000}"#] {
        fs::write(&profile, bad).unwrap();
        assert_eq!(p.get(&run(&[]), 1)["stage"], "validate", "{bad}");
    }
}

#[test]
fn auto_selection_prefers_the_worker_that_holds_the_images() {
    let p = Pool::new();
    p.fixed_worker_metrics();
    // Without an image the lower overflow priority decides, so w1 wins a tie.
    let worker = |name: &str, priority: u32| {
        json!({"name":name,"ssh":name,"max_jobs":2,"capabilities":["linux","docker"],
            "overflow_priority":priority})
    };
    p.catalog(json!([worker("w1", 1), worker("w2", 20)]));
    p.fake_docker();
    let dir = p.root().join("project");
    fs::create_dir_all(dir.join("lib")).unwrap();
    for (file, text) in [
        ("Dockerfile", "FROM scratch"),
        ("Gemfile", "one"),
        ("lib/a.rb", "a"),
    ] {
        fs::write(dir.join(file), text).unwrap();
    }
    fs::write(
        dir.join(".fleet.json"),
        r#"{"images":[{"name":"app","inputs":["Gemfile","lib"]}]}"#,
    )
    .unwrap();
    let run = |host: &'static str, dry: bool| {
        let mut args = vec![
            "run",
            "--host",
            host,
            "--sync",
            dir.to_str().unwrap(),
            "--isolated",
        ];
        if dry {
            args.push("--dry-run");
        }
        args.extend(["--", "echo \"tag=$FLEET_IMAGE_APP\""]);
        let plan = p.ok(&args);
        if dry {
            let reason = plan["pick_reason"].as_str().unwrap();
            assert!(reason.contains("load=0.25/8c"), "{plan}");
        }
        plan
    };
    let builds = |name: &str| {
        fs::read_to_string(p.root().join("workers").join(name).join("builds"))
            .map_or(0, |s| s.lines().count())
    };
    let plan = run("auto", true);
    assert_eq!(plan["host"], "w1", "{plan}");
    // The image now exists on w2 only.
    assert_eq!(run("w2", false)["exit_code"], 0);
    assert_eq!((builds("w1"), builds("w2")), (0, 1));
    let plan = run("auto", true);
    assert_eq!(plan["host"], "w2", "{plan}");
    assert!(
        plan["pick_reason"]
            .as_str()
            .unwrap()
            .ends_with("images=ready"),
        "{plan}"
    );
    let again = run("auto", false);
    assert_eq!(again["host"], "w2", "{again}");
    assert_eq!((builds("w1"), builds("w2")), (0, 1));
    // Changed inputs need a new image everywhere, so the tie rule applies again.
    fs::write(dir.join("lib/a.rb"), "b").unwrap();
    let plan = run("auto", true);
    assert_eq!(plan["host"], "w1", "{plan}");
    assert!(!plan["pick_reason"].as_str().unwrap().contains("images"));
}

#[test]
fn join_ignores_a_job_whose_runner_is_gone() {
    let p = Pool::new();
    let repo = p.root().join("repo");
    fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let result = p.cmd("git").current_dir(&repo).args(args).output();
        assert!(result.as_ref().unwrap().status.success(), "{result:?}");
    };
    git(&["init", "-q"]);
    git(&["commit", "-qm", "fixture", "--allow-empty"]);
    let run = |extra: &[&str]| {
        let mut args = vec!["run", "--host", "w1", "--sync", "repo", "--isolated"];
        args.extend(["--no-rex", "--join"]);
        args.extend(extra);
        args.extend(["--", "[ -f ~/quick ] || sleep 40; echo finished"]);
        p.ok(&args)
    };
    let jobs = p.state().join("jobs");
    // A restart of the worker ends the runner and its command. The record of the job stays.
    let lose = |launch: &Value| {
        let id = launch["job_id"].as_str().unwrap().to_owned();
        assert!(launch.get("joined").is_none(), "{launch}");
        let group = eventually(|| {
            fs::read_to_string(jobs.join(format!("{id}.pgid")))
                .ok()
                .filter(|s| !s.trim().is_empty())
        });
        let file = jobs.join(format!("{id}.json"));
        let job: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        let runner = job["pid"].to_string();
        for target in [runner.clone(), format!("-{}", group.trim())] {
            let kill = Command::new("kill").args(["-KILL", "--", &target]).status();
            assert!(kill.unwrap().success());
        }
        eventually(|| {
            let seen = Command::new("ps").args(["-p", &runner]).output().unwrap();
            (!seen.status.success()).then_some(())
        });
        assert!(file.is_file());
        id
    };
    let first = lose(&run(&["--bg"]));
    let second = lose(&run(&["--bg"]));
    assert_ne!(first, second);

    // A job without a record is starting while its marker is fresh.
    fs::remove_file(jobs.join(format!("{second}.json"))).unwrap();
    let marker = jobs.join(format!("{second}.starting"));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    fs::write(&marker, now.to_string()).unwrap();
    let starting = run(&["--bg"]);
    assert_eq!(starting["job_id"], second.as_str(), "{starting}");
    assert_eq!(starting["joined"], true);
    fs::write(&marker, (now - 31).to_string()).unwrap();
    lose(&run(&["--bg"]));

    // A foreground launch runs the command itself.
    fs::write(p.worker().join("quick"), "").unwrap();
    let own = run(&[]);
    assert!(own.get("joined").is_none(), "{own}");
    assert_eq!(own["exit_code"], 0);
    assert!(own["tail"].as_str().unwrap().contains("finished"));
}

fn join_project() -> Pool {
    let p = Pool::new();
    let repo = p.root().join("repo");
    fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let result = p.cmd("git").current_dir(&repo).args(args).output().unwrap();
        assert!(result.status.success(), "{result:?}");
    };
    git(&["init", "-q"]);
    fs::write(repo.join("input"), "committed\n").unwrap();
    git(&["add", "input"]);
    git(&["commit", "-qm", "fixture"]);
    p.catalog(json!([{"name":"w1","ssh":"w1","max_jobs":6,"capabilities":["linux"]}]));
    p
}

#[test]
fn interrupted_join_cleans_up_only_the_refused_isolated_copy() {
    for keep in [false, true] {
        let p = join_project();
        let ssh = include_str!("fixtures/ssh.sh").replace(
            "export HOME=",
            r#"case "$*" in
    *"exec sh -s"*)
        cat >/dev/null
        echo refused >> "$root/attempts"
        while [ -d "$root" ] && [ ! -e "$root/go" ]; do sleep 0.05; done
        exit 75 ;;
esac
export HOME="#,
        );
        executable(&p.root().join("ssh"), &ssh);
        let mut command = p.cmd(CLI);
        command.args([
            "run",
            "--join",
            "--host",
            "w1",
            "--sync",
            "repo",
            "--isolated",
            "--wait-lock",
            "20",
        ]);
        if keep {
            command.arg("--keep");
        }
        let mut child = command.args(["--", "true"]).spawn().unwrap();
        let attempts = p.worker().join("attempts");
        eventually(|| attempts.is_file().then_some(()));
        let copies = || {
            fs::read_dir(p.worker().join("fleet-work"))
                .unwrap()
                .filter(|e| e.as_ref().unwrap().path().is_dir())
                .count()
        };
        assert_eq!(copies(), 1);
        // SAFETY: this is our own unreaped client. Delay the refusal until it has the signal.
        assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGTERM) }, 0);
        thread::sleep(Duration::from_millis(100));
        fs::write(p.worker().join("go"), "").unwrap();
        assert_eq!(eventually(|| child.try_wait().unwrap()).code(), Some(143));
        assert_eq!(fs::read_to_string(attempts).unwrap(), "refused\n");
        assert_eq!(copies(), usize::from(keep));
    }
}

#[test]
fn signal_during_replacement_sync_cancels_the_joined_launch() {
    let p = join_project();
    let run = [
        "run",
        "--host",
        "w1",
        "--sync",
        "repo",
        "--isolated",
        "--no-rex",
        "--join",
    ];
    let command = r#"echo run >> "$HOME/ran"; sleep 40"#;
    let owner = p.ok(&[&run[..], &["--bg", "--", command]].concat());
    let id = owner["job_id"].as_str().unwrap();
    eventually(|| p.worker().join("ran").exists().then_some(()));

    // Hold the replacement copy until the client exits. The owner has already synced.
    let rsync = p.root().join("rsync");
    executable(
        &rsync,
        r#"#!/bin/sh
root=$(dirname "$0")
for arg do
    case "$arg" in w1:*) touch "$root/copying"; exec sleep 20 ;; esac
done
exec rsync "$@"
"#,
    );
    let mut child = p
        .cmd(CLI)
        .env("FLEET_RSYNC", rsync)
        .args(run)
        .args(["--", command])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut errors = BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    errors.read_line(&mut line).unwrap();
    assert!(line.contains(&format!("joined {id}")), "{line}");
    p.ok(&["kill", "w1", id]);
    eventually(|| p.root().join("copying").exists().then_some(()));
    // SAFETY: this is our own unreaped foreground client.
    assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGTERM) }, 0);
    assert_eq!(eventually(|| child.try_wait().unwrap()).code(), Some(143));
    assert_eq!(fs::read_to_string(p.worker().join("ran")).unwrap(), "run\n");
    assert_eq!(p.ok(&["jobs", "w1"])["hosts"][0]["jobs"], json!([]));
}

#[test]
fn join_attaches_to_an_identical_running_job_and_never_stops_it() {
    let p = join_project();
    let repo = p.root().join("repo");
    let long = "sleep 40; echo long";
    let slow = "sleep 3; echo finished";
    let run = |extra: &[&'static str], command: &'static str| {
        let mut args = vec![
            "run",
            "--host",
            "w1",
            "--sync",
            "repo",
            "--isolated",
            "--no-rex",
        ];
        args.extend(extra);
        args.extend(["--", command]);
        args
    };
    let active = || {
        p.ok(&["jobs", "w1"])["hosts"][0]["jobs"]
            .as_array()
            .unwrap()
            .len()
    };
    let owner = p.ok(&run(&["--join", "--bg"], long));
    let id = owner["job_id"].as_str().unwrap().to_owned();
    assert!(owner.get("joined").is_none());
    // A background launch reports the same job and sends nothing.
    let second = p.ok(&run(&["--join", "--bg"], long));
    assert_eq!(second["job_id"], id.as_str(), "{second}");
    assert_eq!(second["joined"], true);
    assert_eq!(second["launched_via"], "joined");
    assert_eq!(second["host"], "w1");
    assert_eq!(second["log"], owner["log"]);
    let stats = p.ok(&["stats", "w1"]);
    assert_eq!(stats["analytics"]["joined_requests"], 1);
    assert_eq!(stats["analytics"]["attempts"], 1);
    assert_eq!(p.ok(&["stats", "w1", "--job", &id])["joined_requests"], 1);
    // Other code, another command or a launch without the flag starts its own job.
    let plain = p.ok(&run(&["--bg"], long));
    assert_ne!(plain["job_id"], id.as_str());
    p.ok(&["kill", "w1", plain["job_id"].as_str().unwrap()]);
    let other = p.ok(&run(&["--join", "--bg"], "sleep 40; echo other"));
    assert_ne!(other["job_id"], id.as_str());
    p.ok(&["kill", "w1", other["job_id"].as_str().unwrap()]);
    fs::write(repo.join("draft"), "one").unwrap();
    let dirty = p.ok(&run(&["--join", "--bg"], long));
    assert_ne!(dirty["job_id"], id.as_str());
    // The same uncommitted files are the same code.
    let same_dirty = p.ok(&run(&["--join", "--bg"], long));
    assert_eq!(same_dirty["job_id"], dirty["job_id"]);
    fs::write(repo.join("draft"), "two").unwrap();
    let edited = p.ok(&run(&["--join", "--bg"], long));
    assert_ne!(edited["job_id"], dirty["job_id"]);
    for job in [&dirty, &edited] {
        p.ok(&["kill", "w1", job["job_id"].as_str().unwrap()]);
    }
    fs::remove_file(repo.join("draft")).unwrap();
    assert_eq!(active(), 1);

    // Interrupting a joined foreground launch leaves the owner's job running.
    let mut child = p
        .cmd(CLI)
        .args(run(&["--join"], long))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    // Keep the pipe open: the client reports the detachment on it.
    let mut errors = BufReader::new(child.stderr.take().unwrap());
    errors.read_line(&mut line).unwrap();
    assert!(line.contains(&format!("joined {id}")), "{line}");
    // SAFETY: this is our own unreaped foreground client.
    assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGINT) }, 0);
    assert_eq!(child.wait().unwrap().code(), Some(130));
    line.clear();
    errors.read_line(&mut line).unwrap();
    assert!(line.contains("detached"), "{line}");
    assert_eq!(active(), 1);

    p.ok(&["kill", "w1", &id]);

    // A foreground launch waits for the shared job and returns its result.
    let owner = p.ok(&run(&["--join", "--bg"], slow));
    let id = owner["job_id"].as_str().unwrap().to_owned();
    let third = p.ok(&run(&["--join"], slow));
    assert_eq!(third["job_id"], id.as_str(), "{third}");
    assert_eq!(third["joined"], true);
    assert_eq!(third["exit_code"], 0);
    assert!(third["tail"].as_str().unwrap().contains("finished"));
    assert_eq!(p.ok(&["wait", "--last"])["job_id"], id.as_str());
    let timing = p.ok(&["stats", "w1", "--job", &id, "--local-seconds", "1"]);
    assert_eq!(timing["joined_requests"], 1);
    assert!(timing["estimated_savings_ms"].as_i64().unwrap() < 0);
    // A finished job is not shared. The next launch runs again.
    let fresh = p.ok(&run(&["--join", "--bg"], slow));
    assert_ne!(fresh["job_id"], id.as_str());
    assert!(fresh.get("joined").is_none());

    // When the owner stops the job, a joined launch runs its own copy.
    let fresh_id = fresh["job_id"].as_str().unwrap().to_owned();
    let child = p
        .cmd(CLI)
        .args(["--json"])
        .args(run(&["--join"], slow))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    eventually(|| {
        fs::read_to_string(p.root().join("state/client-jobs.jsonl"))
            .unwrap()
            .lines()
            .any(|row| row.contains(&fresh_id) && row.contains("\"joined\":true"))
            .then_some(())
    });
    p.ok(&["kill", "w1", &fresh_id]);
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let own: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_ne!(own["job_id"], fresh_id.as_str(), "{own}");
    assert!(own.get("joined").is_none());
    assert!(String::from_utf8_lossy(&output.stderr).contains("was stopped. Starting a new one"));

    // A voluntary 137 is not evidence that the owner stopped a job.
    let command = "echo once >> \"$HOME/join-count\"; sleep 3; exit 137";
    let owner = p.ok(&run(&["--join", "--bg"], command));
    let joined = p.get(&run(&["--join"], command), 137);
    assert_eq!(joined["job_id"], owner["job_id"]);
    assert_eq!(joined["diagnostic"]["kind"], "command");
    assert_eq!(
        fs::read_to_string(p.worker().join("join-count")).unwrap(),
        "once\n"
    );

    // Without Git there is nothing to compare, so the flag is ignored.
    let dir = p.root().join("plain");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("file"), "x").unwrap();
    let ignored = p.raw(
        &[
            "--json", "run", "--host", "w1", "--sync", "plain", "--join", "--", "true",
        ],
        0,
    );
    assert!(String::from_utf8_lossy(&ignored.stderr).contains("--join ignored"));
    let no_sync = p.raw(
        &["--json", "run", "--host", "w1", "--join", "--", "true"],
        0,
    );
    assert!(String::from_utf8_lossy(&no_sync.stderr).contains("--join ignored"));
}

#[test]
fn join_from_a_subdirectory_compares_the_files_of_that_directory() {
    let p = Pool::new();
    let repo = p.root().join("repo");
    let git = |dir: &Path, args: &[&str]| {
        let result = p.cmd("git").current_dir(dir).args(args).output();
        assert!(result.as_ref().unwrap().status.success(), "{result:?}");
    };
    // Two directories with one name give the same directory on the worker.
    for dir in ["a/app", "b/app"] {
        fs::create_dir_all(repo.join(dir)).unwrap();
        fs::write(repo.join(dir).join("input"), dir).unwrap();
    }
    git(&repo, &["init", "-q"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "fixture"]);
    p.catalog(json!([{"name":"w1","ssh":"w1","max_jobs":9,"capabilities":["linux"]}]));
    let run = |dir: &str, extra: &[&str]| {
        let mut args = vec!["run", "--host", "w1", "--sync", dir, "--isolated"];
        args.extend(["--no-rex", "--join", "--bg"]);
        args.extend(extra);
        args.extend(["--", "sleep 40"]);
        p.ok(&args)
    };
    // The launch starts its own job, and the same launch then joins it.
    let own = |dir: &str, extra: &[&str]| {
        let first = run(dir, extra);
        assert!(first.get("joined").is_none(), "{dir} {extra:?} {first}");
        let second = run(dir, extra);
        assert_eq!(second["joined"], true, "{dir} {extra:?} {second}");
        assert_eq!(second["job_id"], first["job_id"]);
        first["job_id"].as_str().unwrap().to_owned()
    };
    let input = repo.join("a/app/input");
    let mut jobs = vec![own("repo/a/app", &[]), own("repo/b/app", &[])];
    let head = ["--ref", "HEAD"];
    jobs.extend([own("repo/a/app", &head), own("repo/b/app", &head)]);
    for text in ["first edit", "second edit"] {
        fs::write(&input, text).unwrap();
        jobs.push(own("repo/a/app", &[]));
    }
    // Changes in another directory are not part of this copy.
    fs::write(repo.join("b/app/input"), "edit").unwrap();
    let same = run("repo/a/app", &[]);
    assert_eq!(same["job_id"], jobs.last().unwrap().as_str(), "{same}");
    // Git reports no change of such a file, but the copy contains it.
    git(
        &repo,
        &["update-index", "--assume-unchanged", "a/app/input"],
    );
    fs::write(&input, "hidden edit").unwrap();
    jobs.push(own("repo/a/app", &[]));
    fs::remove_file(&input).unwrap();
    jobs.push(own("repo/a/app", &[]));
    git(
        &repo,
        &["update-index", "--no-assume-unchanged", "a/app/input"],
    );
    fs::write(&input, "second edit").unwrap();
    // Git reports a nested repository as one directory.
    let nested = repo.join("a/app/nested");
    fs::create_dir(&nested).unwrap();
    git(&nested, &["init", "-q"]);
    git(&nested, &["commit", "-qm", "nested", "--allow-empty"]);
    jobs.push(own("repo/a/app", &[]));
    for id in &jobs {
        p.ok(&["kill", "w1", id]);
    }

    // Exclusions apply to paths inside the copied directory, not to its parents.
    fs::write(repo.join(".fleet.json"), r#"{"sync":{"exclude":["a/"]}}"#).unwrap();
    let sync = ["run", "--host", "w1", "--sync", "repo/a/app", "--"];
    let done = p.ok(&[&sync[..], &["cat input"]].concat());
    assert!(done["tail"].as_str().unwrap().contains("second edit"));
    assert_eq!(done["dirty"], true, "{done}");
}

#[test]
fn isolated_duration_keys_track_the_source_and_relative_working_directory() {
    let p = Pool::new();
    let rsync = p.root().join("rsync");
    executable(&rsync, "#!/bin/sh\nexec rsync \"$@\"\n");
    for folder in ["a/catalog/api", "a/catalog/web", "b/catalog/web"] {
        fs::create_dir_all(p.root().join(folder)).unwrap();
        fs::write(p.root().join(folder).join("input"), "sample").unwrap();
    }
    let run = |source: &str, cwd: &str| {
        let out = p
            .cmd(CLI)
            .env("FLEET_RSYNC", &rsync)
            .args([
                "run",
                "--json",
                "--host",
                "w1",
                "--sync",
                source,
                "--isolated",
                "--cwd",
                cwd,
                "--",
                "test -f input",
            ])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let result: Value = serde_json::from_slice(&out.stdout).unwrap();
        result["job"]["isolated_cwd_key"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let web = run("a/catalog", "web");
    assert_ne!(web, run("a/catalog", "api"));
    assert_ne!(web, run("b/catalog", "web"));
    assert_eq!(web, run("a/catalog", "web"));
    let status = p.ok(&["status", "w1", "--history", "1", "--no-rex"]);
    assert_eq!(status["hosts"][0]["history"][0]["isolated_cwd_key"], web);
}

#[test]
fn profile_validation_setup_and_isolation() {
    let p = Pool::new();
    let dir = p.root().join("project");
    fs::create_dir(&dir).unwrap();
    let profile = dir.join(".fleet.json");
    let run = [
        "run",
        "--host",
        "w1",
        "--sync",
        dir.to_str().unwrap(),
        "--isolated",
        "--",
        "echo \"$HELLO\"; cat ready",
    ];
    fs::write(&profile, r#"{"sync":{"include_env":"false"}}"#).unwrap();
    assert_eq!(p.get(&run, 1)["stage"], "validate");
    fs::write(&profile, r#"{"setup":"exit 6"}"#).unwrap();
    let failure = p.get(&run, 6);
    assert_eq!(failure["stage"], "setup");
    assert_eq!(failure["diagnostic"]["kind"], "setup");
    let id = failure["job_id"].as_str().unwrap();
    assert_eq!(
        failure["diagnostic"]["next_step"],
        format!("fleet logs w1 {id} -n 1000")
    );
    let waited = p.raw(&["wait", "w1", id], 6);
    assert!(String::from_utf8_lossy(&waited.stderr).contains(&format!("fleet logs w1 {id}")));
    assert_eq!(p.ok(&["stats", "w1"])["analytics"]["setup_failures"], 1);
    fs::write(
        &profile,
        r#"{"setup":"echo setup > ready","env":{"HELLO":"hello"}}"#,
    )
    .unwrap();
    let j = p.ok(&run);
    assert!(j["tail"].as_str().unwrap().contains("hello\nsetup"));
    let cwd = Path::new(j["job"]["cwd"].as_str().unwrap());
    assert!(cwd.is_absolute());
    eventually(|| (!cwd.exists()).then_some(()));
}

#[test]
fn resource_env_is_opt_in_and_previews_only_names() {
    let p = Pool::new();
    let file = p.root().join(".fleet.json");
    let preview = ["run", "--dry-run", "--host", "w1", "--", "true"];
    for bad in [
        json!({"resource_env":"TEST_DB"}),
        json!({"resource_env":[42]}),
        json!({"resource_env":[""]}),
        json!({"resource_env":["2DB"]}),
        json!({"resource_env":["invalid-name"]}),
        json!({"resource_env":["FLEET_OUT"]}),
        json!({"resource_env":["HOME"]}),
        json!({"resource_env":["TEST_DB","TEST_DB"]}),
        json!({"resource_env":["TEST_DB"],"env":{"TEST_DB":"fixture-private-value"}}),
        json!({"resource_env":["TEST_DB"],"env":{"FLEET_RESOURCE_ID":"fixture-private-value"}}),
    ] {
        fs::write(&file, bad.to_string()).unwrap();
        let error = p.get(&preview, 1);
        assert_eq!(error["stage"], "validate", "{bad}");
        assert!(!error.to_string().contains("fixture-private-value"));
    }

    fs::write(
        &file,
        r#"{"env":{"STATIC":"fixture-private-value"},"resource_env":["TEST_DB"]}"#,
    )
    .unwrap();
    let plan = p.ok(&preview);
    assert_eq!(
        plan["env"],
        json!(["STATIC", "TEST_DB", "FLEET_RESOURCE_ID"])
    );
    assert!(!plan.to_string().contains("fixture-private-value"));
    assert!(!plan.to_string().contains("fleet_"));
    assert_eq!(
        p.ok(&[
            "run",
            "--no-profile",
            "--dry-run",
            "--host",
            "w1",
            "--",
            "true"
        ])["env"],
        json!([])
    );
    fs::write(
        &file,
        r#"{"env":{"FLEET_RESOURCE_ID":"legacy"},"resource_env":[]}"#,
    )
    .unwrap();
    let old = p.ok(&["run", "--host", "w1", "--", r#"echo "$FLEET_RESOURCE_ID""#]);
    assert_eq!(old["tail"], "legacy");
}

#[test]
fn parallel_resource_env_is_stable_from_setup_to_command_and_unique_per_job() {
    let p = Pool::new();
    p.catalog(json!([{"name":"w1","max_jobs":3}]));
    let source = p.root().join("project");
    fs::create_dir(&source).unwrap();
    fs::write(
        source.join(".fleet.json"),
        json!({
            "resource_env": ["TEST_DB", "CACHE_PREFIX"],
            "env": {"STATIC": "$FLEET_RESOURCE_ID"},
            "setup": "echo \"$TEST_DB\" > ready && mkdir \"$HOME/$FLEET_RESOURCE_ID\""
        })
        .to_string(),
    )
    .unwrap();
    let rsync = p.root().join("rsync");
    executable(
        &rsync,
        r#"#!/bin/sh
set -eu
while [ "$#" -gt 2 ]; do shift; done
case "$2" in
    w1:fleet-work/*) cp -R "$1." "$FLEET_FAKE_ROOT/w1/${2#w1:}" ;;
    *) exit 1 ;;
esac
"#,
    );
    // Keep each job alive until all three have allocated their resources.
    let mut jobs = Vec::new();
    for _ in 0..3 {
        let output = p
            .cmd(CLI)
            .env("FLEET_RSYNC", &rsync)
            .args([
                "run",
                "--json",
                "--host",
                "w1",
                "--no-rex",
                "--bg",
                "--sync",
                "project",
                "--isolated",
                "--timeout",
                "30",
                "--",
                r#"set -eu
test "$(cat ready)" = "$FLEET_RESOURCE_ID"
test "$TEST_DB" = "$CACHE_PREFIX"
test "$STATIC" = '$FLEET_RESOURCE_ID'
echo "$FLEET_WORK_DIR" > "$HOME/$CACHE_PREFIX/work"
while [ ! -f "$HOME/release" ]; do sleep 0.1; done
echo "$FLEET_RESOURCE_ID""#,
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let job: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(job["exclusive"], false);
        jobs.push(job);
    }
    eventually(|| {
        jobs.iter()
            .all(|job| {
                let cwd = Path::new(job["cwd"].as_str().unwrap());
                let Ok(id) = fs::read_to_string(cwd.join("ready")) else {
                    return false;
                };
                p.worker().join(id.trim()).join("work").is_file()
            })
            .then_some(())
    });
    fs::write(p.worker().join("release"), "").unwrap();
    let mut resources = std::collections::HashSet::new();
    let mut copies = std::collections::HashSet::new();
    for job in &jobs {
        let id = job["job_id"].as_str().unwrap();
        let result = p.ok(&["wait", "w1", id, "--timeout", "15"]);
        let resource = result["tail"].as_str().unwrap();
        let hex = resource.strip_prefix("fleet_").unwrap();
        assert_eq!(hex.len(), 24);
        assert!(
            hex.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
        assert!(resources.insert(resource.to_owned()));
        let work = fs::read_to_string(p.worker().join(resource).join("work")).unwrap();
        assert_eq!(work.trim(), job["cwd"]);
        assert!(copies.insert(work));
    }
}

#[test]
fn refuses_linked_sockets_and_preserves_unrelated_paths() {
    let p = Pool::new();
    p.install();
    fs::create_dir_all(p.state()).unwrap();
    symlink(p.worker(), p.state().join("agent")).unwrap();
    p.get(&["agent", "start", "w1"], 1);
    assert!(!p.worker().join("enabled").exists());
    assert!(
        p.cmd(CLI)
            .args(["kill", "w1", "../not-a-job"])
            .output()
            .unwrap()
            .status
            .code()
            != Some(0)
    );
}

#[test]
fn old_job_index_resolves_results_and_does_not_authorize_kill_in_another_session() {
    let p = Pool::new();
    let state = p.state();
    fs::create_dir_all(state.join("results")).unwrap();
    fs::create_dir_all(state.join("logs")).unwrap();
    fs::create_dir_all(p.root().join("state")).unwrap();
    let index = p.root().join("state/client-jobs.jsonl");
    let remember = |id: &str| {
        fs::write(
            &index,
            format!("{{\"id\":\"{id}\",\"host\":\"w1\",\"session\":\"test-one\"}}\n"),
        )
        .unwrap()
    };
    remember("archived");
    fs::write(
        state.join("results/archived.json"),
        r#"{"id":"archived","exit_code":42,"artifacts":[],"duration_s":19}"#,
    )
    .unwrap();
    fs::write(state.join("logs/archived.log"), "recorded\n").unwrap();
    let j = p.get(&["wait", "--last"], 42);
    assert_eq!(j["duration_s"], 19);
    assert_eq!(p.raw(&["logs", "--last"], 0).stdout, b"recorded\n");
    let output = p
        .cmd(CLI)
        .env("FLEET_SESSION", "different")
        .args([
            "run", "--host", "w1", "--bg", "--no-rex", "--json", "--", "sleep 15",
        ])
        .output()
        .unwrap();
    let j: Value = serde_json::from_slice(&output.stdout).unwrap();
    let id = j["job_id"].as_str().unwrap();
    remember(id);
    eventually(|| {
        state
            .join(format!("jobs/{id}.json"))
            .is_file()
            .then_some(())
    });
    assert!(
        p.get(&["kill", "--last"], 1)["error"]
            .as_str()
            .unwrap()
            .contains("session")
    );
    p.ok(&["kill", "w1", id]);
}

#[test]
fn a_lookup_takes_the_newest_record_of_this_catalog() {
    let p = Pool::new();
    p.catalog(json!([{"name":"w1","ssh":"w1"},{"name":"w2","ssh":"w2"}]));
    // Both workers have a job with this ID. Without the index the lookup is ambiguous.
    for host in ["w1", "w2"] {
        let state = p
            .root()
            .join("workers")
            .join(host)
            .join(".local/state/fleet");
        fs::create_dir_all(state.join("results")).unwrap();
        fs::create_dir_all(state.join("logs")).unwrap();
        fs::write(
            state.join("results/same.json"),
            r#"{"id":"same","exit_code":0}"#,
        )
        .unwrap();
        fs::write(state.join("logs/same.log"), format!("{host}\n")).unwrap();
    }
    fs::create_dir_all(p.root().join("state")).unwrap();
    let index = p.root().join("state/client-jobs.jsonl");
    let config = p.root().join("hosts.json");
    let row = |host: &str, changes: Value| {
        let mut row = json!({"id":"same","host":host,"ssh":host,"session":"test-one",
            "caller":"user","label":"a \"quoted\" label","config":config});
        for (key, value) in changes.as_object().unwrap() {
            row[key] = value.clone();
        }
        format!("{row}\n")
    };
    let own = |host| row(host, json!({}));
    let legacy = "{\"id\":\"same\",\"host\":\"w1\",\"session\":\"test-one\"}\n";
    let filler = row("w1", json!({"id":"filler","session":"filler"})).repeat(10_000);
    let foreign = row("w1", json!({"config":"/other/hosts.json"}));
    for (rows, expected) in [
        ([own("w1"), own("w2")].concat(), "w2\n"),
        ([own("w1"), own("w2"), foreign].concat(), "w2\n"),
        ([own("w2"), legacy.into()].concat(), "w1\n"),
        ([own("w1"), own("w2"), filler].concat(), "w2\n"),
        // The last row can be half-written, or complete without its line end.
        ([&own("w2"), &own("w1")[..40]].concat(), "w2\n"),
        ([&own("w2"), own("w1").trim_end()].concat(), "w1\n"),
        (own("w2").replace('\n', "\r\n"), "w2\n"),
    ] {
        fs::write(&index, &rows).unwrap();
        for id in ["same", "--last"] {
            let output = p.raw(&["logs", id], 0);
            assert_eq!(String::from_utf8_lossy(&output.stdout), expected, "{id}");
        }
    }
    // The newest record decides, also when its worker has since been replaced.
    let replaced = row("w1", json!({"ssh":"former"}));
    fs::write(&index, [own("w2"), replaced].concat()).unwrap();
    let error = |args: &[&str]| p.get(args, 1)["error"].as_str().unwrap().to_owned();
    assert!(error(&["logs", "same"]).contains("Multiple workers"));
    assert!(error(&["logs", "--last"]).contains("alias changed"));
    fs::write(&index, [own("w2").as_bytes(), b"\xff\n"].concat()).unwrap();
    for id in ["same", "--last"] {
        assert!(error(&["logs", id]).contains("valid UTF-8"));
    }
    fs::write(&index, row("w2", json!({"session":"other"}))).unwrap();
    assert!(error(&["logs", "--last"]).contains("No recent job"));
    fs::remove_file(&index).unwrap();
    assert!(error(&["logs", "same"]).contains("Multiple workers"));
    assert!(error(&["logs", "--last"]).contains("No recent job"));
}

#[test]
fn sync_filter_includes_only_opted_in_environment_files() {
    let p = Pool::new();
    let src = p.root().join("source");
    fs::create_dir_all(src.join("target")).unwrap();
    for file in [
        "main.rs",
        "target/output",
        ".env",
        ".env.local",
        ".envrc",
        ".env-dev",
        "test.key",
        "test.pem",
        "test.p12",
    ] {
        fs::write(src.join(file), "test").unwrap();
    }
    for include in [false, true] {
        let mut args = vec![
            "sync",
            "source",
            "w1",
            "--isolated",
            "--no-default-excludes",
        ];
        if include {
            args.push("--include-env");
        }
        let result = p.ok(&args);
        let remote = Path::new(result["remote"].as_str().unwrap());
        for path in ["main.rs", "target/output"] {
            assert!(remote.join(path).exists())
        }
        for path in [".env", ".env.local"] {
            assert_eq!(remote.join(path).exists(), include)
        }
        for path in [".envrc", ".env-dev", "test.key", "test.pem", "test.p12"] {
            assert!(!remote.join(path).exists())
        }
    }
}

#[test]
fn an_exit_code_of_124_before_the_limit_is_not_a_timeout() {
    let p = Pool::new();
    // The command returns 124 by itself, long before the limit.
    let own = p.get(
        &["run", "--host", "w1", "--timeout", "30", "--", "exit 124"],
        124,
    );
    assert_eq!(own["exit_code"], 124);
    assert_eq!(own["job"]["timed_out"], false);
    assert_eq!(own["diagnostic"]["kind"], "command");
    assert!(own.get("timed_out").is_none(), "{own}");
    let id = own["job_id"].as_str().unwrap();
    assert!(!p.state().join(format!("jobs/{id}.pgid.outcome")).exists());
    let waited = p.get(&["wait", "w1", id], 124);
    assert_eq!(waited["status"], "finished");
    assert_eq!(waited["diagnostic"], own["diagnostic"]);
    assert!(waited.get("timed_out").is_none(), "{waited}");
    // The limit stops the job.
    let limit = p.get(
        &["run", "--host", "w1", "--timeout", "1", "--", "sleep 8"],
        124,
    );
    assert_eq!(limit["timed_out"], true, "{limit}");
    let a = &p.ok(&["stats", "w1"])["analytics"];
    assert_eq!(
        (&a["completed"], &a["failed"], &a["timeouts"]),
        (&json!(2), &json!(2), &json!(1)),
        "{a}"
    );
}

#[test]
fn dry_run_starts_no_job_and_gc_spares_starting_jobs() {
    let p = Pool::new();
    let result = p.ok(&["run", "--host", "w1", "--dry-run", "--", "touch unexpected"]);
    assert_eq!(result["dry_run"], true);
    assert!(!p.worker().join("unexpected").exists());
    let state = p.state();
    fs::create_dir_all(state.join("jobs")).unwrap();
    fs::create_dir_all(state.join("logs")).unwrap();
    fs::write(
        state.join("jobs/test.starting"),
        fleet_core::monitor::timestamp().to_string(),
    )
    .unwrap();
    let script = state.join("logs/test.run.sh");
    let old = state.join("logs/old.log");
    fs::write(&script, "test").unwrap();
    fs::write(&old, "test").unwrap();
    assert_eq!(p.ok(&["gc", "w1", "--older-than", "0"])["applied"], false);
    assert!(old.exists());
    p.ok(&["gc", "w1", "--older-than", "0", "--apply"]);
    assert!(script.exists());
}

#[test]
fn gc_uses_the_age_of_the_copy_and_not_of_its_source() {
    let p = Pool::new();
    let src = p.root().join("dir");
    fs::create_dir_all(src.join("sub")).unwrap();
    fs::write(src.join("f"), "x").unwrap();
    let old = std::time::SystemTime::now() - Duration::from_secs(21 * 86400);
    for dir in [src.join("sub"), src.clone()] {
        fs::File::open(dir).unwrap().set_modified(old).unwrap();
    }
    let copy = PathBuf::from(
        p.ok(&["sync", "dir", "w1", "--isolated"])["remote"]
            .as_str()
            .unwrap(),
    );
    p.ok(&["gc", "w1", "--older-than", "7", "--apply"]);
    assert!(copy.join("f").exists());
    // Builds compare the times inside the copy.
    let inside = fs::metadata(copy.join("sub")).unwrap().modified().unwrap();
    assert!(inside < old + Duration::from_secs(2));
    fs::File::open(&copy).unwrap().set_modified(old).unwrap();
    p.ok(&["gc", "w1", "--older-than", "7", "--apply"]);
    assert!(!copy.exists());
}

#[test]
fn gc_keeps_the_copy_of_a_job_that_works_in_another_directory() {
    let p = Pool::new();
    fs::create_dir(p.root().join("dir")).unwrap();
    fs::write(p.root().join("dir/f"), "x").unwrap();
    let job = p.ok(&[
        "run",
        "--host",
        "w1",
        "--sync",
        "dir",
        "--isolated",
        "--cwd",
        "/tmp",
        "--bg",
        "--no-rex",
        "--",
        "while [ ! -f \"$HOME/go\" ]; do sleep 0.05; done; cat \"$FLEET_WORK_DIR/f\"",
    ]);
    let id = job["job_id"].as_str().unwrap();
    // The start marker also protects the copy. Wait until only the running job does.
    let state = p.state();
    eventually(|| {
        let started = state.join(format!("jobs/{id}.json")).exists();
        (started && !state.join(format!("jobs/{id}.starting")).exists()).then_some(())
    });
    p.ok(&["gc", "w1", "--older-than", "0", "--apply"]);
    fs::write(p.worker().join("go"), "").unwrap();
    let end = p.ok(&["wait", "w1", id]);
    assert_eq!(
        (&end["exit_code"], &end["tail"]),
        (&json!(0), &json!("x")),
        "{end}"
    );
}

#[test]
fn gc_ignores_a_start_marker_that_nobody_claimed() {
    let p = Pool::new();
    let copy = p.worker().join("fleet-work/old-010203-abcd");
    let marker = p.state().join("jobs/gone.starting");
    fs::create_dir_all(&copy).unwrap();
    fs::create_dir_all(marker.parent().unwrap()).unwrap();
    fs::write(&marker, "1700000000").unwrap();
    p.ok(&["gc", "w1", "--older-than", "0", "--apply"]);
    assert!(copy.exists());
    let old = std::time::SystemTime::now() - Duration::from_secs(3600);
    fs::File::options()
        .write(true)
        .open(&marker)
        .unwrap()
        .set_modified(old)
        .unwrap();
    p.ok(&["gc", "w1", "--older-than", "0", "--apply"]);
    assert!(!copy.exists());
}

#[test]
fn gc_counts_only_what_it_removed() {
    let p = Pool::new();
    let work = p.worker().join("fleet-work");
    let base = p.state().join("sync/bases/base-0a1b");
    let copies = ["gone-010203-abcd", "stuck-010203-abcd"].map(|name| work.join(name));
    for dir in copies.iter().chain([&base]) {
        fs::create_dir_all(dir.join("cache")).unwrap();
        fs::write(dir.join("cache/data"), vec![1; 300_000]).unwrap();
    }
    // This account cannot empty the directory, as with files from a container.
    let locked = [copies[1].join("cache"), base.join("cache")];
    let mode = |bits| {
        for dir in &locked {
            fs::set_permissions(dir, fs::Permissions::from_mode(bits)).unwrap();
        }
    };
    mode(0o555);
    let gc = ["gc", "w1", "--older-than", "0"];
    let preview = p.ok(&gc)["hosts"][0].clone();
    assert_eq!(preview["work_dirs"].as_array().unwrap().len(), 2);
    let applied = p.ok(&[&gc[..], &["--apply"]].concat())["hosts"][0].clone();
    assert!(!copies[0].exists() && locked.iter().all(|dir| dir.exists()));
    let removed = applied["work_dirs"].as_array().unwrap();
    assert_eq!(removed.len(), 1, "{applied}");
    assert_eq!(removed[0]["path"], "~/fleet-work/gone-010203-abcd");
    assert_eq!(applied["freed_mb"], removed[0]["size_mb"]);
    assert_eq!(applied["failed"].as_array().unwrap().len(), 2, "{applied}");
    let text = p.raw(&[&gc[..], &["--apply"]].concat(), 0).stdout;
    let text = String::from_utf8(text).unwrap();
    assert!(text.contains("removed 0.0 MB") && text.contains("0 work directories"));
    assert!(
        text.contains("not removed: ~/fleet-work/stuck-010203-abcd"),
        "{text}"
    );
    mode(0o755);
}

#[test]
fn gc_measures_many_items_with_few_processes() {
    let p = Pool::new();
    for program in ["basename", "du"] {
        executable(
            &p.root().join("bin").join(program),
            &format!(
                "#!/bin/sh\necho {program} >> \"$FLEET_FAKE_ROOT/calls\"\nexec /usr/bin/{program} \"$@\"\n"
            ),
        );
    }
    let state = p.state();
    for i in 0..250 {
        let out = state.join(format!("out/job-{i}"));
        fs::create_dir_all(&out).unwrap();
        fs::write(out.join("file"), "x").unwrap();
        for (dir, ext) in [("logs", "log"), ("results", "json")] {
            fs::create_dir_all(state.join(dir)).unwrap();
            fs::write(state.join(format!("{dir}/job-{i}.{ext}")), "x").unwrap();
        }
    }
    for args in [
        &["gc", "w1", "--older-than", "0"][..],
        &["gc", "w1", "--older-than", "0", "--apply"],
    ] {
        let row = p.ok(args)["hosts"][0].clone();
        for kind in ["logs", "results", "out_dirs"] {
            assert_eq!(row[kind], 250, "{row}");
        }
        let calls = p.root().join("workers/calls");
        let count = fs::read_to_string(&calls).unwrap().lines().count();
        assert!(count < 20, "{count} processes for 750 items");
        fs::remove_file(calls).unwrap();
    }
    for dir in ["logs", "results", "out"] {
        assert_eq!(fs::read_dir(state.join(dir)).unwrap().count(), 0);
    }
}

/// The paths and sizes in KB that the cleanup script reports for all ages.
fn gc_rows(p: &Pool) -> Vec<(PathBuf, u64)> {
    let script = include_str!("../src/worker/gc.sh");
    let script = format!("GC_DAYS=0\nGC_APPLY=0\nGC_KEEP_HIST=500\n{script}");
    let mut sh = p.cmd("/bin/sh");
    let out = sh.env("HOME", p.worker()).args(["-c", &script]).output();
    let mut rows: Vec<_> = String::from_utf8(out.unwrap().stdout)
        .unwrap()
        .lines()
        .map(|line| {
            let row: Vec<_> = line.splitn(3, '\t').collect();
            (row[2].into(), row[1].parse().unwrap())
        })
        .collect();
    rows.sort();
    rows
}

/// The same from one `du` per item. An unreadable directory can have no size at all.
fn real_sizes(items: &[PathBuf]) -> Vec<(PathBuf, u64)> {
    let mut rows: Vec<_> = items
        .iter()
        .map(|path| {
            let output = Command::new("du").arg("-sk").arg(path).output().unwrap();
            let text = String::from_utf8_lossy(&output.stdout).into_owned();
            let size = text.split('\t').next().unwrap().parse().unwrap_or(0);
            (path.clone(), size)
        })
        .collect();
    rows.sort();
    rows
}

#[test]
fn gc_measures_each_item_alone_if_the_group_fails() {
    let p = Pool::new();
    let out = p.state().join("out");
    let items: Vec<_> = (1..=3).map(|i| out.join(format!("job-{i}"))).collect();
    for (i, item) in items.iter().enumerate() {
        fs::create_dir_all(item).unwrap();
        fs::write(item.join("file"), vec![1; 50_000 * (i + 1)]).unwrap();
    }
    let sizes = real_sizes(&items);
    assert!(sizes[0].1 > 0 && sizes[0].1 < sizes[1].1);
    let group = "[ $# -gt 2 ] || exec /usr/bin/du \"$@\"\nshift\n";
    for (program, script) in [
        // All paths and no sizes.
        (
            "du",
            format!("{group}for i; do printf '0\\t%s\\n' \"$i\"; done\nexit 1"),
        ),
        (
            "du",
            format!("{group}for i; do printf '?\\t%s\\n' \"$i\"; done"),
        ),
        // The search for files with several names. Now two items share such a file.
        (
            "find",
            "case \"$*\" in *-links*) exit 1 ;; esac\nexec /usr/bin/find \"$@\"".into(),
        ),
    ] {
        let fake = p.root().join("bin").join(program);
        executable(&fake, &format!("#!/bin/sh\n{script}\n"));
        if program == "find" {
            fs::hard_link(items[0].join("file"), items[1].join("same")).unwrap();
        }
        assert_eq!(gc_rows(&p), real_sizes(&items), "{script}");
        fs::remove_file(fake).unwrap();
    }
}

/// `find` prints an old `a` + line break + `b` as two lines. The first one is the path of `a`.
#[test]
fn gc_does_not_take_a_part_of_a_name_for_another_item() {
    let p = Pool::new();
    let state = p.state();
    let work = p.worker().join("fleet-work");
    let mut kept = vec![];
    let mut gone = vec![];
    for (dir, fresh, other) in [
        (state.join("logs"), "fresh.log", "other.log"),
        (state.join("results"), "fresh.json", "other.json"),
        (state.join("out"), "fresh", "other"),
        (work, "fresh-010203-aaaa", "other-010203-bbbb"),
    ] {
        fs::create_dir_all(&dir).unwrap();
        let create = |name: &std::ffi::OsStr| {
            let path = dir.join(name);
            if dir.ends_with("logs") || dir.ends_with("results") {
                fs::write(&path, "x").unwrap();
            } else {
                fs::create_dir(&path).unwrap();
            }
            path
        };
        kept.push(create(fresh.as_ref()));
        let mut old = vec![format!("{fresh}\n{other}").into_bytes()];
        if cfg!(target_os = "linux") {
            // A name with invalid characters. macOS does not allow it.
            old.push([fresh.as_bytes(), b"\n\xff", other.as_bytes()].concat());
        }
        for name in old {
            kept.push(create(std::os::unix::ffi::OsStrExt::from_bytes(&name[..])));
        }
        gone.push(create(other.as_ref()));
        let mut touch = Command::new("touch");
        touch
            .args(["-t", "202001010000"])
            .arg(&gone[gone.len() - 1]);
        let odd = kept.iter().filter(|path| {
            path.starts_with(&dir) && path.as_os_str().as_encoded_bytes().contains(&b'\n')
        });
        assert!(touch.args(odd).status().unwrap().success());
    }
    for apply in [false, true] {
        let mut c = p.cmd(CLI);
        c.env("LC_ALL", "C.UTF-8").args(["--json", "gc", "w1"]);
        let out = c.args(apply.then_some("--apply")).output().unwrap();
        let row: Value = serde_json::from_slice(&out.stdout).unwrap();
        let row = &row["hosts"][0];
        for kind in ["logs", "results", "out_dirs"] {
            assert_eq!(row[kind], 1, "{row}");
        }
        assert_eq!(row["work_dirs"].as_array().unwrap().len(), 1, "{row}");
        assert_eq!(row["failed"], json!([]));
        for path in &kept {
            assert!(path.exists(), "{path:?}");
        }
        assert!(gone.iter().all(|path| path.exists() != apply));
    }
}

#[test]
fn gc_measures_each_item_alone_and_treats_names_as_paths() {
    let p = Pool::new();
    let (logs, out) = (p.state().join("logs"), p.state().join("out"));
    let outside = p.root().join("outside");
    fs::create_dir_all(&logs).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("kept"), "x").unwrap();
    let names = ["one", "two words", "tab\t", "-delete", "\"'*$(id)"];
    let create = |name: &str, size| {
        fs::create_dir_all(out.join(name)).unwrap();
        fs::write(out.join(name).join("file"), vec![1; 30 * size]).unwrap();
        fs::write(logs.join(name), vec![1; size]).unwrap();
    };
    for (i, name) in names.iter().enumerate() {
        create(name, 9_000 * i);
    }
    for dir in [&logs, &out] {
        symlink(&outside, dir.join("link")).unwrap();
    }
    let mut items: Vec<_> = names.iter().map(|name| out.join(name)).collect();
    items.extend(names.iter().map(|name| logs.join(name)));
    let check = |items: &[PathBuf], apply: bool| {
        if !apply {
            assert_eq!(gc_rows(&p), real_sizes(items));
        }
        // An unreadable directory can have no size at all.
        let size = |path: &PathBuf| {
            let output = Command::new("du").arg("-sk").arg(path).output().unwrap();
            let text = String::from_utf8(output.stdout).unwrap();
            text.split('\t').next().unwrap().parse().unwrap_or(0.0)
        };
        let expected = (items.iter().map(size).sum::<f64>() / 102.4).round() / 10.0;
        let gc = ["gc", "w1", "--older-than", "0", "--apply"];
        let row = p.ok(&gc[..if apply { 5 } else { 4 }])["hosts"][0].clone();
        assert_eq!(row["freed_mb"], expected, "{row}");
        let dirs = items.iter().filter(|path| path.starts_with(&out)).count();
        assert_eq!(row["out_dirs"], dirs, "{row}");
        assert_eq!(row["logs"], items.len() - dirs, "{row}");
        assert_eq!(row["failed"], json!([]), "{row}");
        assert!(items.iter().all(|path| path.exists() != apply));
    };
    check(&items, false);
    let mode = |bits| {
        fs::set_permissions(&items[0], fs::Permissions::from_mode(bits)).unwrap();
    };
    mode(0o000);
    check(&items, false);
    mode(0o755);
    // One `du` for all items would count a shared file only once.
    fs::hard_link(items[1].join("file"), items[2].join("same")).unwrap();
    fs::hard_link(logs.join(names[4]), logs.join("same")).unwrap();
    items.push(logs.join("same"));
    check(&items, false);
    // `du` on macOS can print another name for this one.
    create("\u{44f}", 9_000);
    items.extend([out.join("\u{44f}"), logs.join("\u{44f}")]);
    // Each of these names takes several lines.
    let odd = ["part\n-delete", "\nfirst"];
    for name in odd {
        create(name, 9_000);
    }
    check(&items, false);
    check(&items, true);
    // Names with a line break and links stay, as does everything behind a link.
    for name in odd.iter().chain(&["link"]) {
        assert!(out.join(name).symlink_metadata().is_ok(), "{name:?}");
        assert!(logs.join(name).symlink_metadata().is_ok(), "{name:?}");
    }
    assert!(outside.join("kept").exists() && out.join(odd[0]).join("file").exists());
}

#[test]
fn lost_rex_acknowledgment_does_not_duplicate_jobs() {
    let p = Pool::new();
    p.catalog(json!([{"name":"w1","ssh":"w1","rex":"Mock Mac mini"}]));
    let rex = p.root().join("rex");
    executable(
        &rex,
        r#"#!/bin/sh
[ "$1" = -S ] && [ "$2" = "Mock Mac mini" ] || exit 3
shift 4
if [ "$1" = session ]; then echo '{"sessions":[{"label":"fleet","session_id":"abc"}]}'; exit 0; fi
[ "$1" = run ] || exit 4
while [ "$#" -gt 0 ] && [ "$1" != -- ]; do shift; done
shift
export HOME="$FLEET_FAKE_ROOT/w1"
cd "$HOME" || exit 4
touch called
"$@" </dev/null >/dev/null 2>&1 &
exit 1
"#,
    );
    let response = p.ok(&[
        "run",
        "--rex-bin",
        rex.to_str().unwrap(),
        "--host",
        "w1",
        "--bg",
        "--",
        "echo once >> count; sleep 1",
    ]);
    p.ok(&["wait", "w1", response["job_id"].as_str().unwrap()]);
    assert!(p.worker().join("called").exists());
    assert_eq!(
        fs::read_to_string(p.worker().join("count")).unwrap(),
        "once\n"
    );
}

#[test]
fn lost_rex_and_ssh_replies_keep_the_job_key_for_reconciliation() {
    let p = Pool::new();
    p.catalog(json!([{"name":"w1","ssh":"w1","rex":"Mock Mac mini"}]));
    let rex = p.root().join("rex");
    executable(&rex, "#!/bin/sh\nexit 1\n");
    let fake = include_str!("fixtures/ssh.sh").replace(
        r#"exec /bin/sh -c "$*""#,
        r#"case "$*" in
    *fleet-detach*) /bin/sh -c "$*"; exit 255 ;;
esac
exec /bin/sh -c "$*""#,
    );
    executable(&p.root().join("ssh"), &fake);
    let result = p.get(
        &[
            "run",
            "--rex-bin",
            rex.to_str().unwrap(),
            "--host",
            "w1",
            "--bg",
            "--queue",
            "--",
            "echo once >> count",
        ],
        1,
    );
    assert_eq!(result["host"], "w1", "{result}");
    assert_eq!(result["unconfirmed"], true, "{result}");
    assert_eq!(result["diagnostic"]["kind"], "launch_unconfirmed");
    assert!(result["queue_id"].as_str().unwrap().starts_with("q-"));
    let id = result["job_id"].as_str().unwrap();
    p.ok(&["wait", "w1", id, "--timeout", "10"]);
    assert_eq!(
        fs::read_to_string(p.worker().join("count")).unwrap(),
        "once\n"
    );
}

#[test]
fn the_shared_setting_turns_rex_off_for_every_command() {
    let p = Pool::new();
    p.catalog(json!([{"name":"w1","rex":"w1"}]));
    let calls = p.root().join("rex.log");
    executable(
        &p.root().join("bin/rex"),
        &format!("#!/bin/sh\necho \"$*\" >> '{}'\nexit 1\n", calls.display()),
    );
    let used = || {
        let used = calls.exists();
        let _ = fs::remove_file(&calls);
        used
    };
    let run = |extra: &[&str]| {
        let args = [&["run", "--host", "w1", "--bg"], extra, &["--", "true"]].concat();
        let job = p.ok(&args);
        p.raw(&["wait", "w1", job["job_id"].as_str().unwrap()], 0);
        assert_eq!(job["launched_via"], "nohup", "{job}");
        used()
    };
    let settings = p.root().join("settings.json");
    // Without the file and with a damaged one everything stays as it was.
    assert!(run(&[]) && !run(&["--no-rex"]));
    fs::write(&settings, "{").unwrap();
    assert!(run(&[]));
    fs::write(&settings, r#"{"rex":false}"#).unwrap();
    assert!(!run(&[]));
    p.raw(&["status", "w1", "--direct"], 0);
    assert!(!used());
    // A program named in the command still wins.
    let rex = p.root().join("bin/rex");
    assert!(run(&["--rex-bin", rex.to_str().unwrap()]));
    fs::write(&settings, r#"{"rex":true}"#).unwrap();
    p.raw(&["status", "w1", "--direct"], 0);
    assert!(used());
}

#[test]
fn gc_names_the_real_place_of_a_failed_removal() {
    let p = Pool::new();
    let stuck = [
        p.state().join("out/old-job/report"),
        p.worker().join("fleet-work/repo-010203-abcd/cache"),
    ];
    let mode = |bits| {
        for dir in &stuck {
            fs::set_permissions(dir, fs::Permissions::from_mode(bits)).unwrap();
        }
    };
    for dir in &stuck {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("data"), "1").unwrap();
    }
    // This account cannot empty the directories, as with files from a container.
    mode(0o555);
    let applied = p.ok(&["gc", "w1", "--older-than", "0", "--apply"]);
    assert_eq!(
        applied["hosts"][0]["failed"],
        json!([
            "~/.local/state/fleet/out/old-job",
            "~/fleet-work/repo-010203-abcd"
        ])
    );
    mode(0o755);
}

#[test]
fn verified_result_keeps_exit_code_and_log_selection() {
    let p = Pool::new();
    let j = p.get(
        &["run", "--host", "w1", "--", "echo PASS; echo FAIL; exit 3"],
        3,
    );
    let id = j["job_id"].as_str().unwrap();
    assert_eq!(
        p.raw(&["logs", "w1", id, "--grep", "^PASS"], 0).stdout,
        b"PASS\n"
    );
    assert_eq!(p.raw(&["logs", id, "-f", "-n", "1"], 0).stdout, b"FAIL\n");
    let last = p.ok(&["status", "w1", "--history", "1"]);
    assert_eq!(last["hosts"][0]["history"][0]["id"], id);
    assert_eq!(p.get(&["wait", id], 3)["stage"], "run");
}

const NO_TESTS: &str = "running 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 8 filtered out; finished in 0.00s\n";

#[test]
fn test_summary_uses_the_whole_log_and_preserves_tail_and_exit_code() {
    let p = Pool::new();
    // Neither the command nor the last lines identify the test runner.
    let log = [
        &"build output\n".repeat(25_000),
        "running 1 test\ntest model::bad ... FAILED\n",
        "test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.02s\n",
        "running 2 tests\ntest api ... ok\ntest slow ... ignored\n",
        "test result: ok. 1 passed; 0 failed; 1 ignored; 0 measured; 3 filtered out; finished in 0.01s\n",
        &"cleanup\n".repeat(80),
        "last\n\n",
    ].concat();
    fs::write(p.worker().join("report"), log).unwrap();
    let command = r#"echo once >> "$HOME/invocations"; cat "$HOME/report"; exit 17"#;
    let done = p.get(&["run", "--host", "w1", "--tail", "2", "--", command], 17);
    let id = done["job_id"].as_str().unwrap();
    assert_eq!(done["host"], "w1");
    assert_eq!(done["tail"], "last");
    assert_eq!(done["exit_code"], 17);
    assert_eq!(
        done["tests"],
        json!({
            "framework": "cargo", "passed": 1, "failed": 1, "skipped": 1,
            "filtered_out": 3, "no_tests": false, "failures": ["model::bad"]
        })
    );
    let wait = ["wait", "w1", id, "--tail", "0"];
    let repeat = p.get(&wait, 17);
    assert_eq!(repeat["tests"], done["tests"]);
    assert_eq!(repeat["tail"], "");
    // Another client can still read this job through the shared connection.
    p.start();
    p.ok(&["daemon", "start"]);
    p.online();
    executable(&p.root().join("ssh"), "#!/bin/sh\nexit 255\n");
    let shared = p.get(&wait, 17);
    assert_eq!(shared["tests"], done["tests"]);
    assert!(shared["job"].get("tests").is_none());
    assert_eq!(shared["tail"], "");
    assert_eq!(
        fs::read_to_string(p.worker().join("invocations")).unwrap(),
        "once\n"
    );
}

#[test]
fn direct_wait_keeps_the_result_and_tail_when_the_test_log_read_fails() {
    let p = Pool::new();
    for subdir in ["results", "logs"] {
        fs::create_dir_all(p.state().join(subdir)).unwrap();
    }
    fs::write(
        p.state().join("results/old.json"),
        r#"{"id":"old","exit_code":17}"#,
    )
    .unwrap();
    let log = format!("build\n{NO_TESTS}");
    fs::write(p.state().join("logs/old.log"), &log).unwrap();
    // Let the real watcher run. Drop any subsequent SSH read.
    executable(
        &p.root().join("ssh"),
        concat!(
            r#"#!/bin/sh
case "$*" in
  *W_TAIL_DONE=*) ;;
  *) touch "$FLEET_FAKE_ROOT/read-failed"; exit 255 ;;
esac
"#,
            include_str!("fixtures/ssh.sh")
        ),
    );
    let failed = p.root().join("workers/read-failed");
    let wait = |n: &str| p.get(&["wait", "w1", "old", "--tail", n, "--timeout", "1"], 17);
    let complete = wait("3");
    assert_eq!(complete["tests"]["filtered_out"], 8);
    assert!(!failed.exists());
    // Even a suffix containing a complete suite cannot establish the totals.
    for (n, expected) in [("0", ""), ("2", NO_TESTS.trim_end())] {
        let result = wait(n);
        assert!(failed.exists());
        fs::remove_file(&failed).unwrap();
        assert_eq!(result["status"], "finished");
        assert_eq!(result["exit_code"], 17);
        assert_eq!(result["tail"], expected);
        assert!(result.get("tests").is_none(), "{result}");
    }
}

#[test]
fn test_summary_on_legacy_rpc_does_not_depend_on_the_display_tail() {
    let p = Pool::new();
    p.start();
    // Hide the new agent field. The CLI must find the marker and then read
    // the whole log, even when the caller requests no visible lines.
    let binary = p.worker().join(".local/share/fleet/agent/fleet-agent");
    let legacy = binary.with_extension("legacy");
    executable(
        &legacy,
        &format!(
            r#"#!/bin/sh
if [ "$1" != stream ]; then exec '{AGENT}' "$@"; fi
unset FLEET_WIRE_ZLIB FLEET_WIRE_LZ4
'{AGENT}' "$@" | while IFS= read -r line; do
  printf '%s\n' "$line" | sed 's/"tests":/"hidden":/'
done
"#
        ),
    );
    fs::rename(legacy, binary).unwrap();
    p.ok(&["daemon", "start"]);
    assert_eq!(p.online()["workers"][0]["rpc"], true);
    executable(&p.root().join("ssh"), "#!/bin/sh\nexit 255\n");
    for subdir in ["results", "jobs", "logs"] {
        fs::create_dir_all(p.state().join(subdir)).unwrap();
    }
    let log = format!(
        "running 1 test\ntest first ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n{}{NO_TESTS}first\n\nlast\n\n",
        "output\n".repeat(100)
    );
    fs::write(p.state().join("logs/old.log"), &log).unwrap();
    fs::write(
        p.state().join("results/old.json"),
        r#"{"id":"old","cmd":"./wrapper","exit_code":0}"#,
    )
    .unwrap();
    for (n, expected) in [
        ("0", ""),
        ("1", ""),
        ("2", "last"),
        ("3", "\nlast"),
        ("120", log.trim_end()),
    ] {
        let result = p.ok(&["wait", "w1", "old", "--tail", n]);
        assert!(result["job"]["hidden"].is_object(), "{result}");
        assert_eq!(result["tests"]["passed"], 1, "{result}");
        assert_eq!(result["tests"]["filtered_out"], 8);
        assert_eq!(result["tail"], expected);
    }
    fs::write(p.state().join("logs/active.log"), log).unwrap();
    fs::write(
        p.state().join("jobs/active.json"),
        json!({"id":"active", "pid":std::process::id()}).to_string(),
    )
    .unwrap();
    let waiting = p.get(
        &["wait", "w1", "active", "--tail", "3", "--timeout", "1"],
        124,
    );
    assert_eq!(waiting["status"], "timeout");
    assert_eq!(waiting["tail"], "\nlast");
    assert!(waiting.get("tests").is_none());
}

#[test]
fn test_summary_distinguishes_a_filtered_run_from_redirected_output() {
    let p = Pool::new();
    fs::write(p.worker().join("report"), NO_TESTS).unwrap();
    let receipt = p.ok(&[
        "run",
        "--host",
        "w1",
        "--bg",
        "--no-rex",
        "--",
        r#"cat "$HOME/report""#,
    ]);
    assert!(receipt.get("tests").is_none());
    let id = receipt["job_id"].as_str().unwrap();
    let done = p.ok(&["wait", "w1", id, "--tail", "1"]);
    assert_eq!(done["tests"]["no_tests"], true);
    assert_eq!(done["tests"]["filtered_out"], 8);
    assert_eq!(done["tail"], NO_TESTS.lines().last().unwrap());
    let file = p.ok(&[
        "run",
        "--host",
        "w1",
        "--",
        r#"cat "$HOME/report" > "$FLEET_OUT/tests.log" 2>&1"#,
    ]);
    assert!(file.get("tests").is_none());
    assert_eq!(file["artifacts_count"], 1);
}

#[test]
fn test_summary_rejects_missing_partial_linked_and_oversized_logs() {
    let p = Pool::new();
    for subdir in ["results", "logs"] {
        fs::create_dir_all(p.state().join(subdir)).unwrap();
    }
    let result = p.state().join("results/old.json");
    let log = p.state().join("logs/old.log");
    let check = || {
        let value = p.get(&["wait", "w1", "old", "--tail", "2"], 3);
        assert_eq!(value["status"], "finished");
        assert!(value.get("tests").is_none(), "{value}");
    };
    fs::write(&result, r#"{"id":"old","exit_code":3,"cmd":"cargo test"}"#).unwrap();
    check();
    fs::write(&log, format!("running 1 test\n{NO_TESTS}")).unwrap();
    check();
    fs::write(&log, format!("{NO_TESTS}running 3 tests\n")).unwrap();
    check();
    fs::write(
        &log,
        format!(
            "{}\n{NO_TESTS}",
            "x".repeat(fleet_core::test_summary::MAX_LOG_BYTES)
        ),
    )
    .unwrap();
    check();
    fs::write(&log, NO_TESTS).unwrap();
    for extra in [r#""stopped":true"#, r#""failed_stage":"setup""#] {
        fs::write(&result, format!(r#"{{"id":"old","exit_code":3,{extra}}}"#)).unwrap();
        check();
    }
    fs::write(result, r#"{"id":"old","exit_code":3}"#).unwrap();
    let other = p.worker().join("other");
    fs::rename(&log, &other).unwrap();
    symlink(other, log).unwrap();
    check();
}

#[test]
fn named_locks_validate_before_contact_and_obey_profile_rules() {
    let p = Pool::new();
    let profile = p.root().join(".fleet.json");
    let plan = [
        "run",
        "--host",
        "w1",
        "--dry-run",
        "--lock",
        "db",
        "--",
        "true",
    ];
    for raw in [
        json!({"locks":["db"]}),
        json!({"locks":["../x"]}),
        json!({"locks":"db"}),
        json!({"locks":["UPPER"]}),
    ] {
        fs::write(&profile, raw.to_string()).unwrap();
        assert_eq!(p.get(&plan, 1)["stage"], "validate");
    }
    fs::write(&profile, r#"{"locks":["port-8080"]}"#).unwrap();
    assert_eq!(p.ok(&plan)["locks"], json!(["db", "port-8080"]));
    assert_eq!(
        p.ok(&[
            "run",
            "--host",
            "w1",
            "--no-profile",
            "--dry-run",
            "--",
            "true"
        ])["locks"],
        Value::Null
    );
    for flag in ["--force", "--exclusive"] {
        assert_eq!(
            p.get(&["run", "--host", "w1", flag, "--", "true"], 1)["stage"],
            "validate"
        );
        p.raw(&["run", flag, "--lock", "cache", "--", "true"], 2);
    }
    assert!(!p.state().join("jobs").exists());
}

#[test]
fn a_job_keeps_its_slot_and_locks_while_its_command_outlives_the_runner() {
    for agent in [false, true] {
        let p = Pool::new();
        if agent {
            p.start();
            p.ok(&["daemon", "start"]);
            p.online();
        }
        let jobs = p.state().join("jobs");
        // Start a job, wait for its command, then end only the runner, without its cleanup.
        let orphan = |args: &[&str]| {
            let head = ["run", "--host", "w1", "--bg", "--no-rex"];
            let launch = p.ok(&[&head[..], args].concat());
            let id = launch["job_id"].as_str().unwrap().to_owned();
            p.started(&id);
            let job = fs::read(jobs.join(format!("{id}.json"))).unwrap();
            let job: Value = serde_json::from_slice(&job).unwrap();
            let runner = job["pid"].as_i64().unwrap().to_string();
            let kill = Command::new("kill").args(["-KILL", &runner]).status();
            assert!(kill.unwrap().success());
            eventually(|| {
                let seen = Command::new("ps").args(["-p", &runner]).output().unwrap();
                (!seen.status.success()).then_some(())
            });
            id
        };

        let id = orphan(&["--lock", "db", "--", "sleep 40"]);
        let conflict = p.get(&["run", "--host", "w1", "--lock", "db", "--", "true"], 75);
        let error = conflict["error"].as_str().unwrap();
        assert!(
            error.contains(&format!("resource db held by job {id}")),
            "{error}"
        );
        p.get(&["run", "--host", "w1", "--exclusive", "--", "true"], 75);
        let status = p.ok(&["status", "w1", "--direct", "--compact", "--no-rex"]);
        assert_eq!(status["hosts"][0]["slots"], "1/2", "{status}");
        assert_eq!(status["hosts"][0]["jobs"][0]["id"], id.as_str(), "{status}");
        let listed = p.ok(&["jobs", "w1"]);
        assert_eq!(listed["hosts"][0]["jobs"][0]["id"], id.as_str(), "{listed}");
        // No result can come without the runner. A waiting client learns that at once, as before.
        let lost = p.get(&["wait", "w1", &id, "--timeout", "8"], 1);
        assert!(lost["error"].as_str().unwrap().ends_with("LOST"), "{lost}");
        assert_eq!(lost["diagnostic"]["kind"], "result_unknown");
        // The cleanup of old files leaves the log of this job.
        p.ok(&["gc", "w1", "--older-than", "0", "--apply"]);
        assert!(p.state().join(format!("logs/{id}.log")).is_file());
        // Other work goes on, and `fleet kill` still ends the command and frees the name.
        p.ok(&["run", "--host", "w1", "--", "true"]);
        p.ok(&["kill", "w1", &id]);
        p.ok(&["run", "--host", "w1", "--lock", "db", "--", "true"]);
        assert!(!jobs.join(format!("{id}.json")).exists());

        // Without a kill, the name is free as soon as the command ends.
        orphan(&["--lock", "db", "--", "sleep 6"]);
        p.get(&["run", "--host", "w1", "--lock", "db", "--", "true"], 75);
        eventually(|| {
            let args = [
                "--json", "run", "--host", "w1", "--lock", "db", "--", "true",
            ];
            let free = p.cmd(CLI).args(args).output().unwrap().status.success();
            free.then_some(())
        });

        let id = orphan(&["--exclusive", "--", "sleep 40"]);
        let locked = p.get(&["run", "--host", "w1", "--", "true"], 75);
        let error = locked["error"].as_str().unwrap();
        assert!(error.contains("exclusive"), "{locked}");
        let status = p.ok(&["status", "w1", "--direct", "--compact", "--no-rex"]);
        assert_eq!(status["hosts"][0]["jobs"][0]["id"], id.as_str(), "{status}");
        p.ok(&["kill", "w1", &id]);
        p.ok(&["run", "--host", "w1", "--", "true"]);
    }
}

#[test]
fn named_locks_block_only_matching_jobs_and_release_on_kill_or_failure() {
    for agent in [false, true] {
        let p = Pool::new();
        if agent {
            p.start();
            p.ok(&["daemon", "start"]);
            p.online();
        }
        let launch = p.ok(&[
            "run",
            "--host",
            "w1",
            "--project",
            "one",
            "--bg",
            "--no-rex",
            "--lock",
            "db",
            "--lock",
            "port-8080",
            "--",
            "sleep 40",
        ]);
        let id = launch["job_id"].as_str().unwrap();
        assert_eq!(launch["locks"], json!(["db", "port-8080"]));
        p.started(id);
        let status = p.ok(&["status", "w1", "--direct", "--compact", "--no-rex"]);
        assert_eq!(status["hosts"][0]["jobs"][0]["locks"], launch["locks"]);
        assert_eq!(status["hosts"][0]["slots"], "1/2");
        let conflict = p.get(
            &[
                "run",
                "--host",
                "w1",
                "--project",
                "two",
                "--lock",
                "cache",
                "--lock",
                "port-8080",
                "--",
                "touch conflict",
            ],
            75,
        );
        assert_eq!(conflict["status"], "busy");
        assert!(
            conflict["error"]
                .as_str()
                .unwrap()
                .contains("resource port-8080")
        );
        assert!(!p.worker().join("conflict").exists());
        p.get(&["run", "--host", "w1", "--exclusive", "--", "true"], 75);
        p.ok(&["run", "--host", "w1", "--lock", "cache", "--", "true"]);
        p.ok(&["run", "--host", "w1", "--", "true"]);
        p.ok(&["kill", "w1", id]);
        let failed = p.get(
            &[
                "run", "--host", "w1", "--lock", "db", "--caller", "codex", "--", "exit 5",
            ],
            5,
        );
        let done = failed["job_id"].as_str().unwrap();
        let timing = p.ok(&["stats", "w1", "--job", done]);
        assert_eq!(timing["reservation"], "resource");
        p.ok(&["run", "--host", "w1", "--lock", "db", "--", "true"]);
        let a = &p.ok(&["stats", "w1"])["analytics"];
        assert_eq!(a["pressures"]["resource"], 1);
        assert_eq!(a["pressures"]["exclusive"], 1);
        assert!(!a.to_string().contains("port-8080"));
        assert!(
            a["reservations"]
                .as_array()
                .unwrap()
                .iter()
                .any(|g| g["caller"] == "codex" && g["kind"] == "resource" && g["jobs"] == 1)
        );
    }
}

#[test]
fn named_locks_cover_setup_and_release_on_timeout() {
    let p = Pool::new();
    let src = p.root().join("project");
    fs::create_dir(&src).unwrap();
    fs::write(
        src.join(".fleet.json"),
        r#"{"locks":["local-db"],"setup":"touch \"$HOME/setup-started\" && sleep 40"}"#,
    )
    .unwrap();
    let job = p.ok(&[
        "run",
        "--host",
        "w1",
        "--sync",
        src.to_str().unwrap(),
        "--isolated",
        "--bg",
        "--no-rex",
        "--timeout",
        "3",
        "--",
        "touch unexpected",
    ]);
    assert_eq!(job["locks"], json!(["local-db"]));
    eventually(|| p.worker().join("setup-started").exists().then_some(()));
    let conflict = p.get(
        &["run", "--host", "w1", "--lock", "local-db", "--", "true"],
        75,
    );
    assert_eq!(conflict["status"], "busy");
    let result = p.get(&["wait", "w1", job["job_id"].as_str().unwrap()], 124);
    assert_eq!(result["timed_out"], true);
    p.ok(&[
        "run",
        "--host",
        "w1",
        "--wait-lock",
        "5",
        "--lock",
        "local-db",
        "--",
        "true",
    ]);
}

#[test]
fn wait_lock_does_not_wait_for_a_capability_missing_from_the_catalog() {
    let p = Pool::new();
    p.catalog(json!([{"name":"w1","ssh":"w1","capabilities":["linux"],"min_free_disk_gb":0.001}]));
    let started = std::time::Instant::now();
    let out = p
        .cmd(CLI)
        .args([
            "run",
            "--host",
            "auto",
            "--need",
            "macos",
            "--wait-lock",
            "30",
            "--",
            "true",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(started.elapsed() < std::time::Duration::from_secs(15));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("missing macos"), "{stderr}");
    assert!(stderr.contains("not waiting"), "{stderr}");
}

#[test]
fn wait_lock_names_the_reason_once_and_keeps_json_output_clean() {
    let p = Pool::new();
    p.catalog(json!([{"name":"w1","ssh":"w1","max_jobs":4,"min_free_disk_gb":0.001}]));
    let holder = p.ok(&[
        "run", "--host", "w1", "--lock", "db", "--bg", "--no-rex", "--", "sleep 60",
    ]);
    let holder = holder["job_id"].as_str().unwrap();
    let wait = |host: &str, seconds: &str, extra: &[&str]| {
        let mut c = p.cmd(CLI);
        c.args(["run", "--host", host, "--lock", "db"])
            .args(["--wait-lock", seconds])
            .args(extra)
            .args(["--", "true"]);
        c
    };

    // Two seconds hold several attempts. The reason stays the same, so there is one line.
    for (host, reason) in [
        ("w1", format!("w1: resource db held by job {holder}")),
        ("auto", "w1: resource lock active (db)".to_owned()),
    ] {
        let out = wait(host, "2", &[]).output().unwrap();
        assert_eq!(out.status.code(), Some(75), "{out:?}");
        let text = String::from_utf8_lossy(&out.stderr);
        let lines: Vec<_> = text.lines().filter(|l| l.contains("waiting")).collect();
        assert_eq!(lines.len(), 1, "{text}");
        assert!(lines[0].starts_with("fleet: waiting up to "), "{text}");
        assert!(lines[0].ends_with(&format!(" s: {reason}")), "{text}");
    }

    // Callers often merge both streams and parse the answer.
    let out = wait("w1", "1", &["--json"]).output().unwrap();
    assert_eq!(out.status.code(), Some(75), "{out:?}");
    assert!(out.stderr.is_empty(), "{out:?}");
    let out = wait("w1", "1", &["--quiet"]).output().unwrap();
    assert!(!String::from_utf8_lossy(&out.stderr).contains("waiting"));

    // The line appears while the launch still waits, not after it.
    let mut run = wait("w1", "30", &[])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(run.stderr.as_mut().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert!(line.starts_with("fleet: waiting up to "), "{line}");
    assert!(run.try_wait().unwrap().is_none());
    p.ok(&["kill", "w1", holder]);
    assert!(run.wait().unwrap().success());
}

#[test]
fn a_busy_named_worker_points_to_an_equal_free_one() {
    let p = Pool::new();
    let host = |name: &str, os: &str, capabilities: &[&str]| {
        json!({"name":name,"ssh":name,"os":os,"arch":"arm64","max_jobs":1,
            "min_free_disk_gb":0.001,"capabilities":capabilities})
    };
    let w1 = host("w1", "macos", &["macos", "pg"]);
    let w2 = host("w2", "macos", &["pg", "macos", "docker"]);
    p.catalog(json!([w1, w2]));
    let start = |host: &str, command: &str| {
        let job = p.ok(&["run", "--host", host, "--bg", "--no-rex", "--", command]);
        job["job_id"].as_str().unwrap().to_owned()
    };
    let holder = start("w1", "sleep 60");
    let run = ["run", "--host", "w1", "--", "true"];
    let hint = "w2 was free when w1 refused this job. Use --host auto unless the job needs w1";

    let reply = p.get(&run, 75);
    assert_eq!(reply["hint"], hint, "{reply}");
    assert_eq!(reply["status"], "busy");
    let stderr = |args: &[&str]| {
        String::from_utf8_lossy(&p.cmd(CLI).args(args).output().unwrap().stderr).into_owned()
    };
    let text = stderr(&run);
    assert!(text.contains(&format!("fleet: {hint}\n")), "{text}");
    let wait = |extra: &'static str| {
        [
            "run",
            "--host",
            "w1",
            "--wait-lock",
            "2",
            extra,
            "--",
            "true",
        ]
    };
    let text = stderr(&wait("--no-rex"));
    assert_eq!(text.matches(hint).count(), 1, "{text}");
    assert!(!stderr(&wait("--quiet")).contains("was free"));

    // The other worker cannot take the job, or it is not equal to the named one.
    let reserved = start("w2", "sleep 60");
    assert!(p.get(&run, 75).get("hint").is_none());
    p.ok(&["kill", "w2", &reserved]);
    let mut closed = w2.clone();
    closed["fleet_policy"] = json!({"mode":"drain"});
    let mut offline = w2.clone();
    offline["ssh"] = json!("gone");
    for other in [
        closed,
        offline,
        host("w2", "macos", &["macos", "docker"]),
        host("w2", "linux", &["macos", "pg"]),
    ] {
        p.catalog(json!([w1, other]));
        assert!(p.get(&run, 75).get("hint").is_none(), "{other}");
    }
    p.catalog(json!([w1, w2]));
    assert!(
        p.get(&["run", "--host", "w1", "--need", "gpu", "--", "true"], 75)
            .get("hint")
            .is_none()
    );

    // With several platforms in the catalog `auto` needs the platform of the named worker.
    p.catalog(json!([w1, w2, host("w3", "linux", &["linux", "pg"])]));
    let reply = p.get(&run, 75);
    let advice = reply["hint"].as_str().unwrap();
    assert!(
        advice.contains(" Use --host auto --need macos unless "),
        "{advice}"
    );

    // The launch waited and then ran on the named worker. Its answer keeps the advice.
    let log = p.root().join("ssh.log");
    let ssh = p.root().join("logged-ssh");
    executable(
        &ssh,
        &format!(
            "#!/bin/sh\necho \"$*\" | grep -oE '(^| )w[12] ' | head -1 >> '{}'\nexec '{}' \"$@\"\n",
            log.display(),
            p.root().join("ssh").display()
        ),
    );
    for background in [false, true] {
        let mut args = vec![
            "--json",
            "run",
            "--host",
            "w1",
            "--wait-lock",
            "30",
            "--no-rex",
        ];
        if background {
            args.push("--bg");
        }
        let id = if background {
            start("w1", "sleep 60")
        } else {
            holder.clone()
        };
        let _ = fs::remove_file(&log);
        let waiting = p
            .cmd(CLI)
            .env("FLEET_SSH", &ssh)
            .args(args)
            .args(["--", "true"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // A second attempt on w1 follows the look at w2.
        eventually(|| {
            let calls = fs::read_to_string(&log).ok()?;
            calls.split_once("w2")?.1.contains("w1").then_some(())
        });
        p.ok(&["kill", "w1", &id]);
        let out = waiting.wait_with_output().unwrap();
        assert!(out.status.success(), "{out:?}");
        assert!(out.stderr.is_empty(), "{out:?}");
        let answer: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(answer["host"], "w1");
        assert_eq!(answer["hint"], advice, "{answer}");
        if background {
            p.ok(&["wait", "w1", answer["job_id"].as_str().unwrap()]);
        }
    }
}

#[test]
fn wait_lock_does_not_wait_for_an_unknown_worker() {
    let p = Pool::new();
    let started = Instant::now();
    let reply = p.get(
        &["run", "--host", "w-1", "--wait-lock", "20", "--", "true"],
        1,
    );
    assert!(started.elapsed() < Duration::from_secs(10), "{reply}");
    assert_eq!(reply["error"], "Unknown host: w-1");
    assert_eq!(reply["stage"], "select");
}

#[test]
fn simultaneous_lock_requests_admit_one_winner_and_can_use_another_worker() {
    let p = Pool::new();
    check_simultaneous_lock_requests(&p);
}

#[test]
fn simultaneous_lock_requests_verify_ownership_even_if_the_directory_is_shared() {
    let p = Pool::new();
    // Simulate overlapping admissions even if mkdir reports success to two clients.
    // The exclusive timestamp link still has a single owner.
    executable(
        &p.root().join("bin/mkdir"),
        r#"#!/bin/sh
case "$1" in
    */admit.lock) exec /bin/mkdir -p "$1" ;;
    *) exec /bin/mkdir "$@" ;;
esac
"#,
    );
    check_simultaneous_lock_requests(&p);
}

fn check_simultaneous_lock_requests(p: &Pool) {
    p.catalog(json!([{"name":"w1","ssh":"w1","max_jobs":4,"min_free_disk_gb":0.001},{"name":"w2","ssh":"w2","min_free_disk_gb":0.001}]));
    let contenders: Vec<_> = (0..4)
        .map(|_| {
            p.cmd(CLI)
                .args([
                    "run", "--host", "w1", "--lock", "db", "--bg", "--no-rex", "--json", "--",
                    "sleep 40",
                ])
                .stdout(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let mut ids = Vec::new();
    for contender in contenders {
        let result = contender.wait_with_output().unwrap();
        let reply: Value = serde_json::from_slice(&result.stdout).unwrap();
        match result.status.code() {
            Some(0) => ids.push(reply["job_id"].as_str().unwrap().to_string()),
            Some(75) => assert_eq!(reply["status"], "busy"),
            _ => panic!("{result:?}"),
        }
    }
    if ids.len() != 1 {
        let jobs = p.ok(&["jobs", "w1"]);
        for id in &ids {
            let _ = p.cmd(CLI).args(["kill", "w1", id]).output();
        }
        panic!("Expected one admission, got {ids:?} with jobs {jobs}");
    }
    p.started(&ids[0]);
    assert_eq!(p.ok(&["pick", "--lock", "db"])["host"], "w2");
    assert_eq!(p.ok(&["run", "--lock", "db", "--", "true"])["host"], "w2");
    p.ok(&["kill", "w1", &ids[0]]);
}

#[test]
fn interrupted_admission_recovers_before_and_after_publishing_its_timestamp() {
    let p = Pool::new();
    let lock = p.state().join("admit.lock");
    for published in [false, true] {
        fs::create_dir_all(&lock).unwrap();
        if published {
            fs::write(lock.join("ts"), "1").unwrap();
        } else {
            fs::File::open(&lock)
                .unwrap()
                .set_modified(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1))
                .unwrap();
        }
        p.ok(&["run", "--host", "w1", "--lock", "db", "--", "true"]);
        assert!(!lock.exists());
    }
}

#[test]
fn scheduled_comparison_waits_for_monitor_and_runs_once_at_the_original_boundary() {
    let p = Pool::new();
    let args = ["stats", "--compare", "--days", "7", "--schedule"];
    p.get(&args, 1);
    p.ok(&["daemon", "start"]);
    let reply = p.ok(&args);
    let pending = Path::new(reply["pending"].as_str().unwrap());
    assert!(pending.is_file());
    assert!(!Path::new(reply["output"].as_str().unwrap()).exists());
    p.get(&args, 1);
    p.ok(&["daemon", "stop"]);
    let due = reply["due"].as_i64().unwrap() - 7 * 86400 - 60;
    // Simulate sleep across the due time. A later launch must not shift the window.
    fs::write(pending, json!({"days":7,"due":due}).to_string()).unwrap();
    p.ok(&["run", "--host", "w1", "--", "true"]);
    let output = pending.with_extension(format!("{due}.txt"));
    p.ok(&["daemon", "start"]);
    eventually(|| (!pending.exists()).then_some(()));
    let report = fs::read_to_string(&output).unwrap();
    let attempts = report
        .lines()
        .find(|line| line.starts_with("Launch attempts"))
        .unwrap();
    assert_eq!(
        attempts.split_whitespace().collect::<Vec<_>>(),
        ["Launch", "attempts", "0", "0"]
    );
}

#[test]
fn stats_compare_wait_reasons_and_count_a_retried_launch_once() {
    let p = Pool::new();
    let first = p.ok(&[
        "run", "--host", "w1", "--lock", "db", "--bg", "--no-rex", "--", "sleep 2",
    ]);
    let next = p.ok(&[
        "run",
        "--host",
        "w1",
        "--wait-lock",
        "15",
        "--lock",
        "db",
        "--",
        "true",
    ]);
    p.ok(&["wait", "w1", first["job_id"].as_str().unwrap()]);
    let job = p.ok(&["stats", "w1", "--job", next["job_id"].as_str().unwrap()]);
    assert_eq!(job["pressure"], "resource");
    assert!(job["wait_ms"].as_u64().unwrap() >= 900);
    let a = p.launch("sleep 30");
    let b = p.launch("sleep 30");
    p.get(&["run", "--host", "w1", "--", "true"], 75);
    for id in [&a, &b] {
        p.ok(&["kill", "w1", id]);
    }
    let stats = p.ok(&["stats", "--compare", "--days", "7"]);
    assert_eq!(stats["previous"]["analytics"]["attempts"], 0);
    let current = &stats["current"]["analytics"];
    assert_eq!(current["attempts"], 5);
    assert_eq!(current["waited"], 1);
    assert_eq!(current["pressures"]["slots_full"], 1);
    assert_eq!(current["pressure_wait_ms"]["resource"], job["wait_ms"]);
    assert_eq!(current["reservations"][0]["jobs"], 2);
    for period in ["previous", "current"] {
        let a = &stats[period]["analytics"];
        let grouped: u64 = a["exit_groups"]
            .as_object()
            .unwrap()
            .values()
            .map(|n| n.as_u64().unwrap())
            .sum();
        assert_eq!(grouped, a["failed"].as_u64().unwrap(), "{period}");
        assert!(a["exit_codes"].is_array(), "{period}");
    }
    let report = p.raw(&["stats", "--days", "1", "--compare"], 0);
    let report = String::from_utf8_lossy(&report.stdout);
    assert!(report.contains("PREVIOUS"));
    assert!(report.contains("Nonzero exits"), "{report}");
    p.get(&["stats", "--days", "30", "--compare"], 1);
}

#[test]
fn exclusive_job_blocks_admission_and_auto_uses_second_worker() {
    let p = Pool::new();
    p.catalog(json!([{"name":"w1","ssh":"w1","primary":true},{"name":"w2","ssh":"w2","min_free_ram_gb":0,"min_free_disk_gb":0,"busy_cpu_pct":100000}]));
    let j = p.ok(&[
        "run",
        "--host",
        "w1",
        "--exclusive",
        "--bg",
        "--no-rex",
        "--",
        "sleep 15",
    ]);
    assert_eq!(
        p.get(&["run", "--host", "w1", "--", "true"], 75)["status"],
        "busy"
    );
    let selected = p.ok(&["run", "--host", "auto", "--", "echo moved"]);
    assert_eq!(selected["host"], "w2");
    p.ok(&["kill", "w1", j["job_id"].as_str().unwrap()]);
}

#[test]
fn exec_says_that_it_reserves_nothing() {
    let p = Pool::new();
    let run = |extra: &[&str]| {
        let o = p.raw(
            &[
                &["exec", "--host", "w1"],
                extra,
                &["--", "echo ran; exit 3"],
            ]
            .concat(),
            3,
        );
        (
            String::from_utf8(o.stdout).unwrap(),
            String::from_utf8(o.stderr).unwrap(),
        )
    };
    let (out, err) = run(&["--exclusive"]);
    assert!(err.contains("`fleet run --exclusive`"), "{err}");
    assert_eq!((out, String::new()), run(&[]));
}

#[test]
fn auto_reports_busy_while_a_suitable_worker_only_has_no_room() {
    let p = Pool::new();
    let w1 = json!({"name":"w1","ssh":"w1","max_jobs":1,"min_free_disk_gb":0.001});
    let w2 = json!({"name":"w2","ssh":"w2","max_jobs":1,"min_free_disk_gb":0.001});
    let with = |host: &Value, key: &str, value: Value| {
        let mut host = host.clone();
        host[key] = value;
        host
    };
    let auto = |extra: &[&str], code| {
        let args = [&["run", "--host", "auto"], extra, &["--", "touch started"]].concat();
        p.get(&args, code)
    };
    p.catalog(json!([w1, w2]));
    let jobs = ["w1", "w2"].map(|host| {
        let job = p.ok(&["run", "--host", host, "--bg", "--no-rex", "--", "sleep 60"]);
        (host, job["job_id"].as_str().unwrap().to_owned())
    });

    // Every worker is busy: the same answer as for a named worker.
    for extra in [&[][..], &["--wait-lock", "1"], &["--exclusive"]] {
        let reply = auto(extra, 75);
        assert_eq!(reply["status"], "busy", "{extra:?} {reply}");
        let error = reply["error"].as_str().unwrap();
        assert!(error.contains("w1: ") && error.contains("w2: "), "{error}");
    }
    p.raw(&["run", "--host", "auto", "--", "touch started"], 75);

    // The other worker cannot help, but the busy one can become free.
    for other in [
        with(&w2, "ssh", json!("gone")),
        with(&w2, "fleet_policy", json!({"mode":"drain"})),
    ] {
        p.catalog(json!([w1, other]));
        assert_eq!(auto(&[], 75)["status"], "busy", "{other}");
    }

    // Nobody is busy: a full disk, a closed or an unreachable worker is not a reason to retry.
    p.catalog(json!([w1, w2]));
    for (host, id) in &jobs {
        p.ok(&["kill", host, id]);
    }
    for hosts in [
        json!([with(&w1, "min_free_disk_gb", json!(1e9))]),
        json!([with(&w1, "fleet_policy", json!({"mode":"drain"}))]),
        json!([with(&w1, "ssh", json!("gone"))]),
    ] {
        p.catalog(hosts.clone());
        let reply = auto(&[], 1);
        assert!(reply.get("status").is_none(), "{hosts} {reply}");
    }
    p.catalog(json!([w1, w2]));
    for host in ["w1", "w2"] {
        assert!(!p.root().join("workers").join(host).join("started").exists());
    }
    let outcomes = &p.ok(&["stats"])["analytics"]["outcomes"];
    assert_eq!(outcomes["rejected"], 6, "{outcomes}");
    assert_eq!(outcomes["no_worker"], 3, "{outcomes}");
}

#[test]
fn legacy_paths_and_shell_characters_in_artifact_names() {
    let p = Pool::new();
    p.install();
    let result = p.ok(&[
        "run",
        "--host",
        "w1",
        "--",
        "printf ok > \"$FLEET_OUT/данные (1)\"",
    ]);
    for key in ["out_dir", "result", "log"] {
        assert!(Path::new(result["job"][key].as_str().unwrap()).is_absolute());
    }
    let id = result["job_id"].as_str().unwrap();
    let info = p.ok(&["pull", id, "--dest", "files"]);
    assert_eq!(
        fs::read(Path::new(info["dest"].as_str().unwrap()).join("данные (1)")).unwrap(),
        b"ok"
    );
}

#[test]
fn preview_needs_explicit_transport_and_cannot_use_an_external_catalog_implicitly() {
    let p = Pool::new();
    for flags in [
        &["--config", "hosts.json", "status"][..],
        &["status", "--ssh", "./ssh"],
        &[
            "--config",
            "hosts.json",
            "--ssh",
            "./ssh",
            "run",
            "--host",
            "w1",
            "--",
            "touch unexpected",
        ],
    ] {
        assert!(!p.cmd(DEMO).args(flags).output().unwrap().status.success());
    }
    assert!(!p.worker().join("unexpected").exists());
    let demo = p.root().join(".config/fleet-next");
    fs::create_dir_all(&demo).unwrap();
    symlink(p.root().join("hosts.json"), demo.join("hosts.json")).unwrap();
    assert!(!p.cmd(DEMO).arg("status").output().unwrap().status.success());
}

#[test]
fn closing_the_client_detaches_but_interrupting_it_stops_the_job() {
    for (signal, expected, message) in [
        (libc::SIGTERM, 143, "detached"),
        (libc::SIGINT, 130, "killed"),
    ] {
        let p = Pool::new();
        p.install();
        let mut child = p
            .cmd(CLI)
            .args([
                "run",
                "--host",
                "w1",
                "--",
                "echo early; sleep 3; echo late",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut first = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut first)
            .unwrap();
        assert_eq!(first.trim(), "early");
        // SAFETY: this is our own unreaped foreground client.
        assert_eq!(unsafe { libc::kill(child.id() as i32, signal) }, 0);
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(expected), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(message),
            "{output:?}"
        );
        if signal == libc::SIGTERM {
            let result = p.ok(&["wait", "--last", "--timeout", "8"]);
            assert!(result["tail"].as_str().unwrap().contains("late"));
        } else {
            let status = p.ok(&["status", "w1", "--history", "1"]);
            assert!(
                status["hosts"][0]["history"][0]["exit_code"]
                    .as_u64()
                    .unwrap()
                    > 0
            );
        }
    }
}

#[test]
fn doctor_checks_local_rsync_flags_and_reports_an_unsupported_version() {
    let p = Pool::new();
    executable(
        &p.root().join("ssh"),
        "#!/bin/sh\necho 'rsync=rsync version 3.2.7'\n",
    );
    let report = p.ok(&["doctor"]);
    assert_eq!(report["client"]["rsync"]["ok"], true);
    assert_eq!(report["hosts"][0]["tools"]["rsync"]["version"], "3.2.7");
    let old = p.root().join("old-rsync");
    executable(
        &old,
        "#!/bin/sh\ncase \"$*\" in --version) echo 'rsync version 2.0.0';; *--from0*) echo 'unknown option' >&2; exit 1;; esac\n",
    );
    let report = p.ok(&["--rsync-bin", old.to_str().unwrap(), "doctor"]);
    let local = &report["client"]["rsync"];
    assert_eq!(local["ok"], false);
    assert!(local["error"].as_str().unwrap().contains("unknown option"));
}

#[test]
fn a_shown_name_selects_the_worker_and_jobs_keep_its_real_name() {
    let p = Pool::new();
    p.catalog(json!([
        {"name":"w2","ssh":"w2"},
        {"name":"w1","ssh":"w1","display_name":"Mini on the shelf"}
    ]));
    let job = p.ok(&["run", "--host", "mini on the shelf", "--", "true"]);
    assert_eq!((&job["host"], &job["exit_code"]), (&json!("w1"), &json!(0)));
    let id = job["job_id"].as_str().unwrap();
    let waited = p.ok(&["wait", "Mini on the shelf", id, "--timeout", "10"]);
    assert_eq!(waited["host"], "w1");
    // Every list follows the order of the catalog.
    let status = p.ok(&["status", "--direct"]);
    let names = status["hosts"].as_array().unwrap().iter();
    assert_eq!(names.map(|h| &h["name"]).collect::<Vec<_>>(), ["w2", "w1"]);
    let text = String::from_utf8(p.raw(&["hosts"], 0).stdout).unwrap();
    assert!(text.contains("Mini on the shelf"), "{text}");
}

#[test]
fn misspelled_keys_get_a_hint_and_change_nothing_else() {
    let p = Pool::new();
    let profile = r#"{"timout":1,"sync":{"includeEnv":true},"owner":"me","env":{"timout":"x"}}"#;
    fs::write(p.root().join(".fleet.json"), profile).unwrap();
    // The misspelled limit does not apply, and the job runs as before.
    let output = p.raw(
        &[
            "--json",
            "run",
            "--host",
            "w1",
            "--",
            "sleep 2; echo $timout",
        ],
        0,
    );
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        (&result["exit_code"], &result["tail"]),
        (&json!(0), &json!("x"))
    );
    let hints: Vec<_> = std::str::from_utf8(&output.stderr)
        .unwrap()
        .lines()
        .filter(|l| l.contains("unknown key"))
        .collect();
    assert_eq!(hints.len(), 2, "{hints:?}");
    assert!(hints[0].ends_with(r#".fleet.json: unknown key "timout". Did you mean "timeout"?"#));
    assert!(
        hints[1].ends_with(r#"unknown key "sync.includeEnv". Did you mean "sync.include_env"?"#)
    );
    let quiet = p.raw(&["run", "--host", "w1", "--no-profile", "--", "true"], 0);
    assert!(!String::from_utf8_lossy(&quiet.stderr).contains("unknown key"));

    p.catalog(json!([{"name":"w1","ssh":"w1","max_job":4,"custom_tag":"mine"}]));
    let before = fs::read(p.root().join("hosts.json")).unwrap();
    // See the next test for the reason for this PATH and the time limit.
    let path = format!("{}/bin:/usr/bin:/bin", p.root().display());
    let doctor = |args: &[&str]| {
        let mut command = p.cmd(CLI);
        command.env("PATH", &path).args(args);
        command.args(["--timeout", "60"]).output().unwrap()
    };
    for args in [&["--json", "doctor"][..], &["doctor"]] {
        let output = doctor(args);
        assert!(output.status.success(), "{output:?}");
        let hints = String::from_utf8(output.stderr).unwrap();
        let hint = r#"fleet: hosts.json: worker w1 has an unknown key "max_job". Did you mean "max_jobs"?"#;
        assert_eq!(hints.matches("unknown key").count(), 1, "{hints}");
        assert!(hints.contains(hint), "{hints}");
        assert!(!String::from_utf8_lossy(&output.stdout).contains("unknown key"));
    }
    let report: Value = serde_json::from_slice(&doctor(&["--json", "doctor"]).stdout).unwrap();
    assert_eq!(report["hosts"][0]["reachable"], true, "{report}");
    assert_eq!(fs::read(p.root().join("hosts.json")).unwrap(), before);
}

#[test]
fn doctor_compares_catalog_labels_with_the_worker_and_keeps_the_catalog() {
    let p = Pool::new();
    let (os, other) = if cfg!(target_os = "macos") {
        ("macos", "linux")
    } else {
        ("linux", "macos")
    };
    p.catalog(json!([{"name":"w1","ssh":"w1","capabilities":[other, "shop-image"]}]));
    let before = fs::read(p.root().join("hosts.json")).unwrap();
    let browsers = p.worker().join(".cache/ms-playwright/chromium-1194");
    fs::create_dir_all(browsers).unwrap();
    // The worker script asks every tool for its version. With an empty HOME, mise shims from
    // the PATH of this machine would download the tools again and exceed the time limit.
    // Even the tools of the system can take longer than the usual 8 s on a busy machine.
    let doctor = |args: &[&str]| {
        let path = format!("{}/bin:/usr/bin:/bin", p.root().display());
        let output = p
            .cmd(CLI)
            .env("PATH", path)
            .args(args)
            .args(["--timeout", "60"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        output.stdout
    };
    let report: Value = serde_json::from_slice(&doctor(&["--json", "doctor"])).unwrap();
    assert_eq!(report["hosts"][0]["reachable"], true, "{report}");
    let labels = &report["hosts"][0]["labels"];
    assert_eq!(labels["wrong"][0]["label"], other, "{labels}");
    let missing = labels["missing"].as_array().unwrap();
    assert!(missing.contains(&json!(os)), "{labels}");
    assert!(missing.contains(&json!("playwright")), "{labels}");
    assert_eq!(labels["unchecked"], json!(["shop-image"]));
    let text = String::from_utf8(doctor(&["doctor"])).unwrap();
    assert!(
        text.contains(&format!("Wrong label {other}: the worker runs {os}")),
        "{text}"
    );
    assert!(text.contains("Labels not checked: shop-image"), "{text}");
    assert_eq!(fs::read(p.root().join("hosts.json")).unwrap(), before);
}

#[test]
fn a_search_by_id_names_the_workers_that_did_not_answer() {
    let p = Pool::new();
    p.catalog(json!([{"name":"w1"},{"name":"w2"}]));
    let id = p.launch("sleep 30");
    let absent = p.get(
        &["wait", "20990101-000000-gone-00000000", "--timeout", "2"],
        1,
    );
    assert!(
        absent["error"]
            .as_str()
            .unwrap()
            .ends_with("not found on any host"),
        "{absent}"
    );
    // Without the record of the launch only a search can find the worker.
    fs::remove_dir_all(p.root().join("state")).unwrap();
    let half = p.root().join("half");
    executable(
        &half,
        &format!(
            "#!/bin/sh\ncase \"$*\" in *\" w1 \"*) echo 'ssh: timed out' >&2; exit 255;; esac\n\
            exec '{}' \"$@\"\n",
            p.root().join("ssh").display()
        ),
    );
    let o = p
        .cmd(CLI)
        .env("FLEET_SSH", &half)
        .args(["--json", "wait", &id, "--timeout", "2"])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(1));
    let silent: Value = serde_json::from_slice(&o.stdout).unwrap();
    let error = silent["error"].as_str().unwrap();
    assert!(
        error.contains("No answer from w1,") && !error.contains("any host"),
        "{error}"
    );
    // The other worker still finds its job without a host in the command.
    p.ok(&["kill", "w1", &id]);
}

#[test]
fn clean_names_the_workers_it_could_not_check() {
    let p = Pool::new();
    assert_eq!(p.ok(&["clean"])["unchecked"], json!([]));
    p.catalog(json!([
        {"name":"w1","ssh":"w1"},{"name":"w2","ssh":"w2"},{"name":"lost","ssh":"lost"}
    ]));
    // The scan of one worker fails after its first answer.
    let ssh = p.root().join("ssh");
    fs::rename(&ssh, p.root().join("ssh-real")).unwrap();
    executable(
        &ssh,
        "#!/bin/sh\ncase \"$*\" in *' w2 '*SCAN_MAX=*) echo 'scan failed' >&2; exit 3;; esac\nexec \"$(dirname \"$0\")/ssh-real\" \"$@\"\n",
    );
    let audit = p.ok(&["clean"]);
    let unchecked = audit["unchecked"].as_array().unwrap();
    let row = |i: usize| (&unchecked[i]["host"], &unchecked[i]["scope"]);
    assert_eq!(unchecked.len(), 2, "{audit}");
    assert_eq!(row(0), (&json!("lost"), &json!("all")));
    assert_eq!(row(1), (&json!("w2"), &json!("storage")));
    assert!(
        unchecked[1]["error"]
            .as_str()
            .unwrap()
            .contains("scan failed")
    );
    let text = String::from_utf8(p.raw(&["clean"], 0).stdout).unwrap();
    assert!(text.starts_with("unchecked 2\n"), "{text}");

    // An error of the local Mutagen does not stop the audit of the workers.
    executable(
        &p.root().join("bin/mutagen"),
        "#!/bin/sh\necho 'no daemon' >&2\nexit 1\n",
    );
    let audit = p.ok(&["clean"]);
    let row = &audit["unchecked"][0];
    assert_eq!(
        (&row["host"], &row["scope"]),
        (&json!(null), &json!("mutagen"))
    );
    assert!(
        row["error"].as_str().unwrap().contains("no daemon"),
        "{row}"
    );
    assert_eq!(audit["unchecked"].as_array().unwrap().len(), 3);
    p.get(&["clean", "--mutagen-only"], 1);
}

/// `fleet clean` runs one `du` per directory side by side. The report must stay the same
/// as from one `du` after another.
#[test]
fn clean_reports_what_du_finds() {
    let p = Pool::new();
    let work = p.worker().join("fleet-work");
    let state = p.state();
    let fill = |dir: &Path, kb: usize| {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("data"), vec![1; kb * 1024]).unwrap();
    };
    // The names of equal copies decide their order.
    for (name, kb) in [
        ("tie-010203-aaaa", 640),
        ("tie-010203-bbbb", 640),
        ("tie-010203-cccc", 640),
        ("two words", 900),
        ("it's \"$HOME\" `id` *", 1000),
        ("-rf", 1100),
        ("back\\slash\\t", 1200),
        ("\u{43a}\u{43e}\u{43f}\u{438}\u{44f}", 1300),
        ("two\nlines", 1400),
        (".hidden", 5000),
        ("small-1", 64),
        ("small-2", 64),
    ] {
        fill(&work.join(name), kb);
    }
    // Each copy counts a shared file, and only once.
    let first = work.join("linked-1");
    let second = work.join("linked-2");
    fill(&first, 700);
    fs::create_dir(&second).unwrap();
    for link in [first.join("again"), second.join("one"), second.join("two")] {
        fs::hard_link(first.join("data"), link).unwrap();
    }
    fill(&work.join("sparse"), 800);
    let hole = fs::File::create(work.join("sparse/hole")).unwrap();
    hole.set_len(1 << 30).unwrap();
    std::os::unix::fs::symlink(&first, work.join("link")).unwrap();
    std::os::unix::fs::symlink("nowhere", work.join("dangling")).unwrap();
    fs::write(work.join("plain-file"), vec![1; 750 * 1024]).unwrap();
    let locked = work.join("locked");
    fill(&locked, 850);
    fill(&locked.join("closed"), 300);
    fill(&state.join("logs"), 200);
    fill(&state.join("out/job"), 300);
    fill(&state.join("sync"), 400);
    fs::hard_link(state.join("logs/data"), state.join("out/log")).unwrap();
    let mode = |bits| {
        let mode = fs::Permissions::from_mode(bits);
        fs::set_permissions(locked.join("closed"), mode).unwrap();
    };
    mode(0);
    let du = |script: &str| {
        let mut c = p.cmd("/bin/sh");
        let out = c.env("HOME", p.worker()).args(["-c", script]).output();
        String::from_utf8(out.unwrap().stdout).unwrap()
    };
    let mb = |kb: &str| (kb.parse::<f64>().unwrap() / 102.4).round() / 10.0;
    let copies = du(r#"for d in "$HOME"/fleet-work/*; do
        # `du` on macOS prints other names in the C locale.
        [ -e "$d" ] && printf '%s\t%s\n' "$(du -sk "$d" 2>/dev/null | head -n 1 | cut -f 1)" "$d"
    done | sort -rn | head -n 10"#);
    let copies: Vec<_> = copies
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(kb, path)| {
            let name = match path.rsplit('/').next().unwrap() {
                "two" => "two?lines",
                name => name,
            };
            json!({"host":"w1","path":format!("~/fleet-work/{name}"),"size_mb":mb(kb)})
        })
        .collect();
    let total = du(r#"cd "$HOME/.local/state/fleet"; for d in . logs out; do du -sk $d; done"#);
    let total: Vec<_> = total
        .lines()
        .map(|line| mb(line.split_once('\t').unwrap().0))
        .collect();
    let audit = p.ok(&["clean"]);
    mode(0o755);
    assert_eq!(copies.len(), 10);
    assert_eq!(audit["work_dirs"], json!(copies));
    assert_eq!(
        audit["state_usage"],
        json!([{"host":"w1","total_mb":total[0],"logs_mb":total[1],"out_mb":total[2]}])
    );
    assert_eq!(audit["unchecked"], json!([]));
}

#[test]
fn clean_measures_directories_side_by_side() {
    let p = Pool::new();
    for dir in ["one", "two"] {
        fs::create_dir_all(p.worker().join("fleet-work").join(dir)).unwrap();
    }
    fs::create_dir(p.worker().join("active")).unwrap();
    executable(&p.root().join("bin/getconf"), "#!/bin/sh\necho 2\n");
    // Each `du` answers only while another one runs.
    executable(
        &p.root().join("bin/du"),
        r#"#!/bin/sh
for path; do :; done
name=$(basename "$path")
case "$path" in */fleet-work/*) ;; *) exit 1 ;; esac
: > "$HOME/active/$name"
i=0
while [ "$(ls "$HOME/active" | wc -l)" -lt 2 ]; do
  i=$((i + 1))
  [ "$i" -lt 600 ] || { rm "$HOME/active/$name"; exit 1; }
  sleep 0.05
done
printf '2048\t%s\n' "$path"
"#,
    );
    let audit = p.ok(&["clean"]);
    assert_eq!(audit["work_dirs"].as_array().unwrap().len(), 2, "{audit}");
}

#[test]
fn clean_does_not_present_a_part_of_the_scan_as_a_result() {
    let p = Pool::new();
    for dir in ["a", "b", "c"] {
        fs::create_dir_all(p.worker().join("fleet-work").join(dir)).unwrap();
    }
    fs::create_dir_all(p.state()).unwrap();
    executable(
        &p.root().join("bin/du"),
        r#"#!/bin/sh
for path; do :; done
case "$path" in */b) kill -9 $$ ;; esac
printf '2048\t%s\n' "$path"
"#,
    );
    let audit = p.ok(&["clean"]);
    let row = &audit["unchecked"][0];
    assert_eq!(
        (&row["host"], &row["scope"]),
        (&json!("w1"), &json!("storage")),
        "{audit}"
    );
    let error = row["error"].as_str().unwrap();
    assert!(error.contains("disk scan stopped"), "{audit}");
    assert_eq!(
        (&audit["work_dirs"], &audit["state_usage"]),
        (&json!([]), &json!([]))
    );
}

/// `du` on macOS prints `?` for a name outside ASCII. The home directory can have such a name.
#[test]
fn clean_does_not_depend_on_the_names_that_du_prints() {
    let p = Pool::new();
    let workers = p.root().join("рабочие");
    let work = workers.join("w1/fleet-work");
    for (dir, kb) in [("копия", 300), ("extra\ndocker\tImages\t10GB\t8GB", 200)] {
        fs::create_dir_all(work.join(dir)).unwrap();
        fs::write(work.join(dir).join("data"), vec![1; kb * 1024]).unwrap();
    }
    let logs = workers.join("w1/.local/state/fleet/logs");
    fs::create_dir_all(&logs).unwrap();
    fs::write(logs.join("data"), vec![1; 400 * 1024]).unwrap();
    executable(
        &p.root().join("bin/du"),
        "#!/bin/sh\n/usr/bin/du \"$@\" | LC_ALL=C tr -c '\\11\\12\\40-\\176' '?'\n",
    );
    let mut c = p.cmd(CLI);
    let out = c
        .env("FLEET_FAKE_ROOT", &workers)
        .args(["--json", "clean"])
        .output();
    let out = out.unwrap();
    let audit: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{out:?}"));
    let paths: Vec<_> = audit["work_dirs"].as_array().unwrap().iter().collect();
    assert_eq!(paths.len(), 2, "{audit}");
    assert_eq!(paths[0]["path"], "~/fleet-work/копия");
    assert!(paths[0]["size_mb"].as_f64().unwrap() >= 0.3, "{audit}");
    // The name of a directory is not a row of Docker.
    assert_eq!(
        paths[1]["path"],
        "~/fleet-work/extra?docker\tImages\t10GB\t8GB"
    );
    assert_eq!(audit["docker_usage"], json!([]));
    let logs = audit["state_usage"][0]["logs_mb"].as_f64().unwrap();
    assert!(logs >= 0.4, "{audit}");
    assert_eq!(audit["unchecked"], json!([]));
}

#[test]
fn clean_names_a_worker_whose_answer_lost_a_part() {
    let p = Pool::new();
    for dir in ["one", "two"] {
        fs::create_dir_all(p.worker().join("fleet-work").join(dir)).unwrap();
    }
    fs::create_dir_all(p.state()).unwrap();
    fs::rename(p.root().join("ssh"), p.root().join("ssh-real")).unwrap();
    for lost in ["/^work.*two$/d", "/^docker/d", "$d"] {
        executable(
            &p.root().join("ssh"),
            &format!(
                "#!/bin/sh\nreal=\"$(dirname \"$0\")/ssh-real\"\n\
                 case \"$*\" in *fleet-work*xargs*) \"$real\" \"$@\" | sed '{lost}' ;;\n\
                 *) exec \"$real\" \"$@\" ;; esac\n"
            ),
        );
        let audit = p.ok(&["clean"]);
        let row = &audit["unchecked"][0];
        assert_eq!(
            (&row["host"], &row["scope"]),
            (&json!("w1"), &json!("storage")),
            "{lost} {audit}"
        );
        assert_eq!(audit["work_dirs"], json!([]), "{lost}");
    }
}

/// The disk scan of `fleet clean` with a `du` that answers only after a line from `gate`.
/// Every process of the scan ends by itself when the test closes `gate`, also after a panic.
struct SlowScan {
    shell: std::process::Child,
    gate: (fs::File, fs::File),
    /// Each `du` writes a byte here and keeps the pipe open until it ends.
    running: fs::File,
    started: usize,
}
impl SlowScan {
    fn new(p: &Pool, secs: u32, path: &str, stdout: Stdio, stderr: Stdio) -> Self {
        let home = p.worker();
        for i in 0..12 {
            fs::create_dir_all(home.join(format!("fleet-work/{i}"))).unwrap();
        }
        let pipe = |name| fifo(&home.join(name));
        let (running, gate) = (pipe("running").0, pipe("gate"));
        let wait = "read -r _ < \"$HOME/gate\"";
        for (name, script) in [
            ("getconf", "echo 2"),
            ("sleep", wait),
            (
                "du",
                // Docker also cancels an alarm that it inherits. Perl must end a program together
                // with its children. Some versions of `timeout` end only the program.
                &format!(
                    "trap '' ALRM TERM\n\
                     work() {{ exec 3> \"$HOME/running\"; printf . >&3; {wait}; echo 1; }}\n\
                     if command -v timeout > /dev/null; then work; else work & wait; fi"
                ),
            ),
        ] {
            executable(
                &p.root().join("bin").join(name),
                &format!("#!/bin/sh\n{script}\n"),
            );
        }
        let shell = disk_scan(p, &home, secs)
            .env("PATH", format!("{}/bin:{path}", p.root().display()))
            .stdout(stdout)
            .stderr(stderr)
            .spawn()
            .unwrap();
        Self {
            shell,
            gate,
            running,
            started: 0,
        }
    }
    /// Counts the `du` that started so far. Tells whether one of them still runs.
    fn runs(&mut self) -> bool {
        let mut bytes = [0; 64];
        loop {
            match self.running.read(&mut bytes) {
                Ok(0) => return false,
                Ok(n) => self.started += n,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return true,
                Err(e) => panic!("{e}"),
            }
        }
    }
}
fn disk_scan(p: &Pool, home: &Path, secs: u32) -> Command {
    let script = include_str!("../src/worker/storage.sh");
    let mut scan = p.cmd("/bin/sh");
    scan.env("HOME", home)
        .args(["-c", &format!("SCAN_MAX={secs}\n{script}")]);
    scan
}
/// Both ends of a new named pipe. Only reading never waits.
fn fifo(path: &Path) -> (fs::File, fs::File) {
    let made = Command::new("mkfifo").arg(path).status().unwrap();
    assert!(made.success());
    let mut options = fs::File::options();
    options.read(true).custom_flags(libc::O_NONBLOCK);
    let reader = options.open(path).unwrap();
    (reader, fs::File::options().write(true).open(path).unwrap())
}

#[test]
fn the_disk_scan_starts_nothing_more_without_its_reader() {
    let p = Pool::new();
    let path = std::env::var("PATH").unwrap();
    let mut scan = SlowScan::new(&p, 600, &path, Stdio::piped(), Stdio::null());
    eventually(|| {
        scan.runs();
        (scan.started == 2).then_some(())
    });
    drop(scan.shell.stdout.take());
    // Enough for every directory.
    scan.gate.1.write_all(&[b'\n'; 100]).unwrap();
    let status = eventually(|| scan.shell.try_wait().unwrap());
    assert!(!status.success());
    eventually(|| (!scan.runs()).then_some(()));
    assert_eq!(scan.started, 2);
}

/// The scan must end even if its reader takes nothing or its shell is gone.
#[test]
fn every_process_of_the_disk_scan_ends_at_the_time_limit() {
    let found = |name: &str| {
        let script = format!("command -v {name}");
        let out = Command::new("sh").args(["-c", &script]).output().unwrap();
        let path = String::from_utf8(out.stdout).unwrap();
        (!path.is_empty()).then(|| PathBuf::from(path.trim()))
    };
    // A worker has one of the two programs for the limit, or both.
    let mut timers = ["timeout", "perl"].map(|name| (name, found(name))).to_vec();
    timers.retain(|(_, path)| path.is_some());
    assert!(!timers.is_empty());
    for (timer, _) in timers {
        let tools = ["sh", "date", "nice", "xargs", "tr", timer];
        let tools = tools.map(|name| (name, found(name).unwrap()));
        for killed in [false, true] {
            // A loaded machine can use up a short limit before the first `du`.
            let ran = [2, 10, 40]
                .into_iter()
                .any(|secs| scan_to_the_limit(&tools, secs, killed) > 0);
            assert!(ran, "{timer}: no du started");
        }
    }
}

/// Returns how many `du` started.
fn scan_to_the_limit(tools: &[(&str, PathBuf)], secs: u32, killed: bool) -> usize {
    let p = Pool::new();
    let path = p.root().join("tools");
    fs::create_dir(&path).unwrap();
    for (name, file) in tools {
        symlink(file, path.join(name)).unwrap();
    }
    // The state directories come first, so `du` runs before the first row.
    for dir in ["logs", "out"] {
        fs::create_dir_all(p.state().join(dir)).unwrap();
    }
    let (_unread, stdout) = fifo(&p.root().join("stdout"));
    let mut filler = fs::File::options()
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(p.root().join("stdout"))
        .unwrap();
    for size in [4096, 1] {
        while filler.write(&vec![b'\n'; size]).is_ok() {}
    }
    let (mut errors, stderr) = fifo(&p.root().join("stderr"));
    let path = path.to_str().unwrap();
    let mut scan = SlowScan::new(&p, secs, path, stdout.into(), stderr.into());
    eventually_within(60, || {
        scan.runs();
        (scan.started > 0 || scan.shell.try_wait().unwrap().is_some()).then_some(())
    });
    if killed {
        scan.shell.kill().unwrap();
    }
    let status = eventually_within(60, || scan.shell.try_wait().unwrap());
    eventually_within(60, || (!scan.runs()).then_some(()));
    if !killed {
        assert_eq!(status.code(), Some(1), "{tools:?}");
        let mut text = String::new();
        errors.read_to_string(&mut text).unwrap();
        assert_eq!(text, "The disk scan stopped halfway\n", "{tools:?}");
    }
    scan.started
}

/// SSH waits until every process of the scan has closed its output.
#[test]
fn the_disk_scan_leaves_no_process_behind() {
    let p = Pool::new();
    let (mut errors, stderr) = fifo(&p.root().join("stderr"));
    let path = std::env::var("PATH").unwrap();
    let mut scan = SlowScan::new(&p, 600, &path, Stdio::null(), stderr.into());
    scan.gate.1.write_all(&[b'\n'; 12]).unwrap();
    assert!(eventually_within(60, || scan.shell.try_wait().unwrap()).success());
    let mut text = String::new();
    eventually(|| errors.read_to_string(&mut text).ok());
    assert_eq!(text, "");
}

/// Two processes cannot mix their rows if each row is one short write. A datagram is one write.
#[test]
fn each_row_of_the_disk_scan_is_one_short_write() {
    let p = Pool::new();
    let home = p.root().join(["h"; 3].map(|c| c.repeat(200)).join("/"));
    let name = format!("work\t9\tX\nwork\t9\t{}", "n".repeat(200));
    for name in [name.as_str(), "b"] {
        fs::create_dir_all(home.join("fleet-work").join(name)).unwrap();
    }
    let (reader, writer) = std::os::unix::net::UnixDatagram::pair().unwrap();
    let limit = Some(Duration::from_secs(60));
    reader.set_read_timeout(limit).unwrap();
    let writer = std::os::fd::OwnedFd::from(writer);
    let status = disk_scan(&p, &home, 600).stdout(writer).status().unwrap();
    assert!(status.success());
    let mut names = vec![];
    for _ in 0..7 {
        let mut bytes = [0; 4096];
        let n = reader.recv(&mut bytes).unwrap();
        // The smallest limit of POSIX for a write that stays in one piece.
        assert!(n <= 512, "{n}");
        let row = String::from_utf8(bytes[..n].to_vec()).unwrap();
        assert_eq!(row.find('\n'), Some(n - 1), "{row:?}");
        if let Some(row) = row.strip_prefix("work\t") {
            names.push(row.trim_end().split_once('\t').unwrap().1.to_owned());
        }
    }
    names.sort();
    assert_eq!(names, ["b", &name.replace('\n', "?")]);
}

#[test]
fn a_disk_scan_that_cannot_print_a_row_has_no_result() {
    for (program, script) in [
        ("du", "printf '%0600d' 1"),
        ("du", "echo x"),
        ("tr", "exit 1"),
        ("tr", "echo part; exit 1"),
        ("date", "exit 1"),
    ] {
        let p = Pool::new();
        fs::create_dir_all(p.worker().join("fleet-work/two\nlines")).unwrap();
        let good = disk_scan(&p, &p.worker(), 600).output().unwrap();
        assert!(good.status.success(), "{good:?}");
        executable(
            &p.root().join("bin").join(program),
            &format!("#!/bin/sh\n{script}\n"),
        );
        let out = disk_scan(&p, &p.worker(), 600).output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{program} {script} {out:?}");
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(!text.contains("end\t"), "{program} {script} {text}");
    }
}

#[test]
fn a_dry_run_lists_deletions_apart_from_copies() {
    let p = Pool::new();
    let src = p.root().join("dir");
    let target = p.worker().join("fleet-work/dir");
    for dir in [src.join("sub"), target.join("old")] {
        fs::create_dir_all(dir).unwrap();
    }
    for file in ["new", "sub/a|b", "deleting me"] {
        fs::write(src.join(file), "x").unwrap();
    }
    for file in ["extra", "old/file"] {
        fs::write(target.join(file), "x").unwrap();
    }
    let sync = ["sync", "dir", "w1", "--dry-run", "--force"];
    let list = |plan: &Value, key: &str| {
        let mut names: Vec<String> = serde_json::from_value(plan[key].clone()).unwrap();
        names.sort();
        assert_eq!(plan[format!("{key}_count")], names.len(), "{plan}");
        names
    };
    let plan = p.ok(&sync);
    assert_eq!(list(&plan, "files"), ["deleting me", "new", "sub/a|b"]);
    assert!(plan.get("delete").is_none(), "{plan}");
    let plan = p.ok(&[&sync[..], &["--delete"]].concat());
    assert_eq!(list(&plan, "files"), ["deleting me", "new", "sub/a|b"]);
    assert_eq!(list(&plan, "delete"), ["extra", "old/file"]);
    let text = p.raw(&[&sync[..], &["--delete"]].concat(), 0).stdout;
    let text = String::from_utf8(text).unwrap();
    assert!(
        text.contains("to copy:   3 file(s)") && text.contains("to delete: 2 file(s)"),
        "{text}"
    );
    assert!(target.join("extra").exists() && !target.join("new").exists());
}

#[test]
fn pull_accepts_every_worker_name_that_is_a_safe_directory() {
    let p = Pool::new();
    let name = "Mac mini №4";
    p.catalog(json!([{"name":name,"ssh":"w1"}]));
    let command = "echo done > \"$FLEET_OUT/report\"";
    let run = p.ok(&[
        "run", "--host", name, "--no-rex", "--pull", "out", "--", command,
    ]);
    let id = run["job_id"].as_str().unwrap();
    let report = p.root().join("out").join(name).join(id).join("report");
    assert_eq!(fs::read_to_string(report).unwrap(), "done\n");
    for name in ["../w1", ".."] {
        p.catalog(json!([{"name":name,"ssh":"w1"}]));
        let failed = p.get(&["pull", name, id], 1);
        assert_eq!(failed["error"], "Invalid destination host", "{failed}");
    }
}

#[test]
fn a_failed_pull_of_a_joined_job_is_not_an_invalid_launch() {
    let r = SyncRepo::new();
    let p = &r.pool;
    let run = |extra: &[&str]| {
        let mut args = vec!["--json", "run", "--host", "w1", "--sync", "repo"];
        args.extend(["--isolated", "--no-rex", "--join"]);
        args.extend(extra);
        args.extend(["--", "sleep 3; echo done > \"$FLEET_OUT/report\""]);
        let out = p.cmd(CLI).args(&args).output().unwrap();
        (out.status.code(), String::from_utf8(out.stdout).unwrap())
    };
    assert_eq!(run(&["--bg"]).0, Some(0));
    let (code, answer) = run(&["--pull", "/dev/null/out"]);
    let answer: Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(
        (code, &answer["stage"]),
        (Some(1), &json!("pull")),
        "{answer}"
    );
    let stats = p.ok(&["stats"]);
    assert_eq!(stats["analytics"]["outcomes"], json!({"accepted":1}));
    assert_eq!(stats["analytics"]["joined_requests"], 1);
}

#[path = "fixtures/capture_changes.rs"]
mod capture_changes;

#[test]
fn copies_work_with_the_rsync_of_macos_on_either_side() {
    let p = Pool::new();
    let src = p.root().join("dir");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("f"), "x").unwrap();
    // The first client is the rsync of macOS 14. The second one is a new GNU rsync: for a
    // pull it repeats the option to the worker, where the rsync of macOS rejects it.
    for (version, pushes) in [
        ("2.6.9  protocol version 29", 0),
        ("3.4.1  protocol version 32", 1),
    ] {
        let log = p.root().join("rsync.log");
        let _ = fs::remove_file(&log);
        let shim = p.root().join("bin/local-rsync");
        executable(
            &shim,
            &format!(
                "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'rsync  version {version}'; exit 0; fi\n\
                echo \"$*\" >> '{}'\nfor a in \"$@\"; do shift\n\
                case \"$a\" in --skip-compress=*) ;; *) set -- \"$@\" \"$a\" ;; esac; done\n\
                exec rsync \"$@\"\n",
                log.display()
            ),
        );
        let run = |args: &[&str]| {
            let mut c = p.cmd(CLI);
            let o = c
                .env("FLEET_RSYNC", &shim)
                .arg("--json")
                .args(args)
                .output()
                .unwrap();
            assert!(o.status.success(), "{version} {args:?} {o:?}");
            serde_json::from_slice::<Value>(&o.stdout).unwrap()
        };
        let calls = || {
            let text = fs::read_to_string(&log).unwrap_or_default();
            let _ = fs::remove_file(&log);
            let with = text
                .lines()
                .filter(|l| l.contains("--skip-compress="))
                .count();
            (text.lines().count(), with)
        };
        run(&["sync", "dir", "w1"]);
        assert_eq!(calls(), (1, pushes), "{version}");
        let id = p.launch("echo report > \"$FLEET_OUT/report.txt\"");
        p.raw(&["wait", "w1", &id], 0);
        let to = p.root().join(format!("pulled-{pushes}"));
        let pulled = run(&["pull", "w1", &id, "--to", to.to_str().unwrap()]);
        assert_eq!(calls(), (1, 0), "{version}");
        let report = Path::new(pulled["dest"].as_str().unwrap()).join("report.txt");
        assert_eq!(fs::read_to_string(report).unwrap(), "report\n");
    }
}

/// Fleet starts rsync in four places. Each one needs the keepalive.
#[test]
fn copies_notice_a_silent_connection() {
    let p = Pool::new();
    let repo = p.root().join("repo");
    fs::create_dir(&repo).unwrap();
    // A smaller project gets no base on the worker.
    for i in 0..260 {
        fs::write(repo.join(format!("f{i}")), "one").unwrap();
    }
    let git = |args: &[&str]| {
        let done = p.cmd("git").current_dir(&repo).args(args).status().unwrap();
        assert!(done.success(), "{args:?}");
    };
    git(&["init", "-q"]);
    git(&["add", "."]);
    git(&["commit", "-qm", "one"]);
    let log = p.root().join("rsync.log");
    let shim = p.root().join("bin/local-rsync");
    executable(
        &shim,
        &format!(
            "#!/bin/sh\n[ \"$1\" = --version ] || echo \"$*\" >> '{}'\nexec rsync \"$@\"\n",
            log.display()
        ),
    );
    let run = |args: &[&str]| {
        let mut c = p.cmd(CLI);
        c.env("FLEET_RSYNC", &shim).env("FLEET_REF_CALL_MS", "0");
        let out = c.arg("--json").args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        let calls = fs::read_to_string(&log).unwrap();
        fs::remove_file(&log).unwrap();
        assert_eq!(calls.lines().count(), 1, "{calls}");
        assert!(calls.contains(" -o ServerAliveInterval=15 "), "{calls}");
        // The command line beats ~/.ssh/config. The user keeps control of the patience.
        assert!(!calls.contains("ServerAliveCountMax"), "{calls}");
        calls
    };
    let copy = ["sync", "repo", "w1:~/fleet-work/repo", "--isolated"];
    let whole = run(&[&copy[..], &["--git"]].concat());
    assert!(whole.contains(" --stats --files-from=- "), "{whole}");
    assert!(!whole.contains(" -I "), "{whole}");
    fs::write(repo.join("f0"), "two").unwrap();
    let changed = run(&[&copy[..], &["--git"]].concat());
    assert!(changed.contains(" -I --stats --files-from=- "), "{changed}");
    git(&["commit", "-qam", "two"]);
    let commit = run(&[&copy[..], &["--ref", "HEAD"]].concat());
    assert!(commit.contains(" --stats -I --exclude "), "{commit}");
    let id = p.launch("echo report > \"$FLEET_OUT/report.txt\"");
    p.raw(&["wait", "w1", &id], 0);
    let pull = run(&["pull", "w1", &id, "--to", "pulled"]);
    assert!(pull.contains(" w1:.local/state/fleet/out/"), "{pull}");
}

#[test]
fn managed_toolchain_requires_a_named_host_and_preserves_a_custom_config() {
    let p = Pool::new();
    let bin = p.worker().join(".local/bin");
    fs::create_dir_all(&bin).unwrap();
    executable(
        &bin.join("mise"),
        r#"#!/bin/sh
case "$1" in
  --version) echo "2026.1 test";;
  install) cp "$HOME/.config/mise/config.toml" "$HOME/installed";;
  reshim) :;;
  ls) if [ "$2" = "--missing" ] && [ ! -f "$HOME/installed" ]; then echo "jq 1.8.1 (missing)"; fi;;
  *) exit 99;;
esac
"#,
    );
    let managed = "# Managed by `fleet toolchain`\n[tools]\njq = \"1.8.1\"\n";
    fs::write(p.root().join("tools.toml"), managed).unwrap();
    let status = ["toolchain", "status", "--file", "tools.toml"];
    assert_eq!(p.get(&status, 1)["hosts"][0]["config"], "missing");
    p.get(&["toolchain", "apply", "--file", "tools.toml"], 2);
    let text = |args: &[&str]| String::from_utf8(p.raw(args, 1).stdout).unwrap();
    p.catalog(json!([{"name":"w1","ssh":"w1"},{"name":"lost","ssh":"lost"}]));
    let report = text(&status);
    assert!(report.contains("w1  config missing"), "{report}");
    assert!(report.contains("lost  unavailable: "), "{report}");
    let block = p.worker().join("installed");
    fs::create_dir_all(block.join("config.toml/file")).unwrap();
    let report = text(&["toolchain", "apply", "w1", "--file", "tools.toml"]);
    assert!(
        report.starts_with("w1  install failed with code 1, job "),
        "{report}"
    );
    fs::remove_dir_all(block).unwrap();
    let apply = ["toolchain", "apply", "w1", "--file", "tools.toml"];
    assert_eq!(p.ok(&apply)["hosts"][0]["status"]["in_sync"], true);
    assert_eq!(
        fs::read_to_string(p.worker().join("installed")).unwrap(),
        managed
    );
    let cfg = p.worker().join(".config/mise/config.toml");
    fs::write(&cfg, "# personal\n").unwrap();
    assert_eq!(p.get(&status, 1)["hosts"][0]["config"], "foreign");
    assert_eq!(p.get(&apply, 1)["stage"], "toolchain");
    assert_eq!(fs::read_to_string(cfg).unwrap(), "# personal\n");
}

#[test]
fn blocked_local_ssh_and_invalid_worker_paths_fail_before_launch() {
    let p = Pool::new();
    p.catalog(json!([{"name":"w1","ssh":"w1","os":"linux"}]));
    let out = p.get(
        &[
            "run",
            "--host",
            "w1",
            "--",
            "echo /Users/test/fleet-work/source",
        ],
        2,
    );
    assert!(out["error"].as_str().unwrap().contains("macOS path"));
    executable(
        &p.root().join("ssh"),
        "#!/bin/sh\necho 'ssh: connect to host x port 22: Operation not permitted' >&2\nexit 255\n",
    );
    let out = p.raw(&["run", "--", "true"], 1);
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("sandbox blocks ssh"),
        "{out:?}"
    );
    assert!(!p.state().join("jobs").exists());
}

#[test]
fn an_unknown_ssh_name_is_not_reported_as_a_sandbox() {
    let p = Pool::new();
    let ssh = |message: &str| {
        let script = format!("#!/bin/sh\necho 'ssh: {message}' >&2\nexit 255\n");
        executable(&p.root().join("ssh"), &script);
        let error = p.get(&["run", "--", "true"], 1)["error"].clone();
        error.as_str().unwrap().to_owned()
    };
    for reason in [
        "nodename nor servname provided, or not known",
        "Name or service not known",
        "Temporary failure in name resolution",
    ] {
        let error = ssh(&format!("Could not resolve hostname w1.local: {reason}"));
        assert!(
            error.starts_with("w1: offline (name does not resolve)"),
            "{error}"
        );
        assert!(error.contains("check the network connection"), "{error}");
        assert!(!error.contains("not offline"), "{error}");
    }
    // A sandbox can refuse the name lookup too.
    let error = ssh("Could not resolve hostname w1.local: Operation not permitted");
    assert!(error.contains("sandbox blocks ssh"), "{error}");
}

const REFUSED: [(&str, &str); 4] = [
    ("Host key verification failed.", "Run `ssh w1` once"),
    (
        "dev@w1: Permission denied (publickey,password).",
        "ssh-copy-id w1",
    ),
    (
        "ssh: connect to host w1 port 22: Connection refused",
        "w1 does not answer",
    ),
    (
        "ssh: Could not resolve hostname w1: Name or service not known",
        "does not know the address w1",
    ),
];

#[test]
fn a_launch_that_never_reached_the_worker_is_not_unconfirmed() {
    let p = Pool::new();
    let ssh = |message: &str| {
        let script = format!("#!/bin/sh\necho '{message}' >&2\nexit 255\n");
        executable(&p.root().join("ssh"), &script);
    };
    let source = p.root().join("project");
    fs::create_dir(&source).unwrap();
    for (message, advice) in REFUSED {
        ssh(message);
        let reply = p.get(&["run", "--host", "w1", "--", "true"], 1);
        let error = reply["error"].as_str().unwrap();
        assert!(
            error.starts_with("The job did not start on w1: "),
            "{error}"
        );
        assert!(
            error.contains(advice) && error.ends_with(message),
            "{error}"
        );
        assert_eq!(
            (&reply["host"], &reply["stage"]),
            (&json!("w1"), &json!("launch"))
        );
        for key in ["unconfirmed", "job_id", "diagnostic"] {
            assert!(reply.get(key).is_none(), "{reply}");
        }
        // A copy of the project fails earlier, with the same advice.
        let source = source.to_str().unwrap();
        let reply = p.get(&["run", "--host", "w1", "--sync", source, "--", "true"], 1);
        let error = reply["error"].as_str().unwrap();
        assert!(error.starts_with("w1: offline. "), "{error}");
        assert!(error.contains(advice), "{error}");
    }
    // The first attempt used a shared connection. The worker can have received the command.
    ssh(
        "mux_client_request_session: read from master failed: Broken pipe\nssh: connect to host w1 port 22: Connection refused",
    );
    let reply = p.get(&["run", "--host", "w1", "--", "true"], 1);
    assert_eq!(reply["unconfirmed"], true, "{reply}");
    assert!(reply["job_id"].is_string(), "{reply}");
}

#[test]
fn automatic_selection_says_why_the_only_worker_is_offline() {
    let p = Pool::new();
    let ssh = |message: &str| {
        let script = format!("#!/bin/sh\necho '{message}' >&2\nexit 255\n");
        executable(&p.root().join("ssh"), &script);
        let error = p.get(&["run", "--", "true"], 1)["error"].clone();
        error.as_str().unwrap().to_owned()
    };
    let error = ssh("Host key verification failed.");
    assert!(
        error.starts_with("w1: offline (SSH key not confirmed yet). "),
        "{error}"
    );
    assert!(error.contains("Run `ssh w1` once"), "{error}");
    assert_eq!(ssh("Connection closed"), "w1: offline");
    // A list stays short.
    p.catalog(json!([{"name":"w1"},{"name":"w2"}]));
    assert_eq!(
        ssh("dev@w: Permission denied (publickey)."),
        "w1: offline (SSH login refused); w2: offline (SSH login refused)"
    );
}

#[test]
fn hosts_add_checks_a_worker_and_writes_the_first_catalog() {
    let p = Pool::new();
    let path = p.root().join("hosts.json");
    fs::remove_file(&path).unwrap();
    let error = p.get(&["run", "--", "true"], 1)["error"].clone();
    assert!(
        error.as_str().unwrap().contains("fleet hosts add"),
        "{error}"
    );
    // A failed check leaves no catalog behind.
    let error = p.get(&["hosts", "add", "gone"], 1)["error"].clone();
    let error = error.as_str().unwrap();
    assert!(error.contains("does not know the address gone"), "{error}");
    assert!(!path.exists());

    let added = p.ok(&["hosts", "add", "w1"]);
    let os = if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    };
    assert_eq!(added["host"]["name"], "w1");
    assert_eq!(added["host"]["os"], os);
    assert!(added["host"]["max_jobs"].as_u64().unwrap() >= 2, "{added}");
    let labels = added["host"]["capabilities"].as_array().unwrap();
    assert!(labels.contains(&json!(os)), "{added}");
    assert_eq!(p.ok(&["run", "--", "true"])["exit_code"], 0);

    let error = p.get(&["hosts", "add", "w2", "--name", "w1"], 1)["error"].clone();
    assert!(
        error.as_str().unwrap().contains("already exists"),
        "{error}"
    );
    let error = p.get(&["hosts", "add", "w1", "--name", "again"], 1)["error"].clone();
    assert_eq!(error, "w1 is already in the list as w1");
    p.get(&["hosts", "add", "w2", "--name", "bad name"], 1);
    p.raw(&["hosts", "add", "w2", "--max-jobs", "0"], 2);
    p.ok(&["hosts", "add", "w2", "--name", "second", "--max-jobs", "1"]);
    let hosts = p.ok(&["hosts"])["hosts"].clone();
    assert_eq!(hosts.as_array().unwrap().len(), 2);
    assert_eq!(
        (&hosts[1]["name"], &hosts[1]["ssh"], &hosts[1]["max_jobs"]),
        (&json!("second"), &json!("w2"), &json!(1))
    );
    // The simulator has no such command.
    let demo = p.cmd(DEMO).args(["hosts", "add", "w1"]).output().unwrap();
    assert_eq!(demo.status.code(), Some(2), "{demo:?}");
}

#[test]
fn the_example_catalog_is_named_instead_of_the_network() {
    let p = Pool::new();
    fs::remove_file(p.root().join("hosts.json")).unwrap();
    p.ok(&["init"]);
    for command in [&["run", "--", "true"][..], &["pick"]] {
        let error = p.get(command, 1)["error"].clone();
        let error = error.as_str().unwrap();
        assert!(error.contains("only the example workers"), "{error}");
        assert!(!error.contains("check the network"), "{error}");
    }
    // Someone can use the example with real machines of these names.
    fs::create_dir(p.root().join("workers/linux-box")).unwrap();
    let error = p.get(&["run", "--need", "gpu", "--", "true"], 1)["error"].clone();
    assert!(!error.as_str().unwrap().contains("example"), "{error}");
    let error = p.get(&["pick", "--min-ram-gb", "900000"], 1)["error"].clone();
    assert!(!error.as_str().unwrap().contains("example"), "{error}");
}

#[test]
fn git_sync_reports_dirty_files_and_preserves_the_requested_revision() {
    let p = Pool::new();
    let repo = p.root().join("repo");
    fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let result = p.cmd("git").current_dir(&repo).args(args).output().unwrap();
        assert!(result.status.success(), "{result:?}");
        String::from_utf8(result.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-q"]);
    fs::write(repo.join("input"), "committed\n").unwrap();
    git(&["add", "input"]);
    git(&["commit", "-qm", "fixture"]);
    let sha = git(&["rev-parse", "HEAD"]);
    fs::write(repo.join(".env"), "excluded").unwrap();
    let run = [
        "run",
        "--host",
        "w1",
        "--sync",
        "repo",
        "--isolated",
        "--",
        "cat input; test ! -f .env",
    ];
    let result = p.ok(&run);
    assert_eq!(result["commit"], sha);
    assert_eq!(result["dirty"], false);
    fs::write(repo.join("input"), "edited\n").unwrap();
    let dirty = p.ok(&run);
    assert_eq!(dirty["job"]["dirty"], true);
    assert!(dirty["tail"].as_str().unwrap().contains("edited"));
    let exact = p.ok(&[&run[..6], &["--ref", "HEAD"], &run[6..]].concat());
    assert_eq!(exact["commit"], sha);
    assert_eq!(exact["dirty"], false);
    assert!(exact["tail"].as_str().unwrap().contains("committed"));
}

#[test]
fn shared_git_sync_skips_only_unchanged_path_indexes() {
    let p = Pool::new();
    let repo = p.root().join("repo");
    fs::create_dir(&repo).unwrap();
    assert!(
        p.cmd("git")
            .current_dir(&repo)
            .args(["init", "-q"])
            .status()
            .unwrap()
            .success()
    );
    let fake = include_str!("fixtures/ssh.sh").replace(
        "exec /bin/sh",
        "case \"$*\" in *'PRUNED='*) echo prune >> calls ;; esac\nexec /bin/sh",
    );
    executable(&p.root().join("ssh"), &fake);
    let sync = ["sync", "repo", "w1:fleet-work/example", "--git"];
    let calls = || {
        fs::read_to_string(p.worker().join("calls"))
            .unwrap()
            .lines()
            .count()
    };
    let target = p.worker().join("fleet-work/example");
    fs::write(repo.join("one file"), "initial").unwrap();
    fs::write(repo.join("abc"), "old").unwrap();
    p.ok(&sync);
    assert_eq!(calls(), 1);
    fs::write(repo.join("one file"), "content changed").unwrap();
    p.ok(&sync);
    assert_eq!(calls(), 1);
    assert_eq!(
        fs::read_to_string(target.join("one file")).unwrap(),
        "content changed"
    );
    fs::write(target.join("local"), "keep").unwrap();
    fs::remove_file(repo.join("abc")).unwrap();
    p.ok(&[&sync[..], &["--dry-run"]].concat());
    assert_eq!(calls(), 1);
    assert!(target.join("abc").is_file());
    assert_eq!(p.ok(&sync)["pruned"], 1);
    assert!(!target.join("abc").exists());
    assert!(target.join("local").is_file());
    assert_eq!(calls(), 2);
    let index = fs::read_dir(p.state().join("sync"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::remove_file(&index).unwrap();
    p.ok(&sync);
    assert_eq!(calls(), 3);

    // Two dots inside a name are ordinary. Only a parent directory leads out of the copy.
    let dotted = ["app/[...slug]/page.tsx", "a..b", "..rc", "end.."];
    for name in dotted {
        fs::create_dir_all(repo.join(name).parent().unwrap()).unwrap();
        fs::write(repo.join(name), name).unwrap();
    }
    p.ok(&sync);
    for name in dotted {
        assert!(target.join(name).is_file(), "{name}");
        fs::remove_file(repo.join(name)).unwrap();
    }
    let outside = p.worker().join("fleet-work/outside");
    fs::write(&outside, "keep").unwrap();
    // The worker reads the index in the byte order of its lines.
    let mut names = fs::read_to_string(&index).unwrap();
    names.push_str("../outside\napp/../../outside\n");
    let mut lines: Vec<_> = names.lines().collect();
    lines.sort_unstable();
    fs::write(&index, lines.join("\n") + "\n").unwrap();
    assert_eq!(p.ok(&sync)["pruned"], dotted.len());
    for name in dotted {
        assert!(!target.join(name).exists(), "{name}");
    }
    assert!(outside.is_file());
}

#[test]
fn compressed_reads_round_trip_without_an_extra_connection() {
    let p = Pool::new();
    p.start();
    p.ok(&["daemon", "start"]);
    p.online();
    let log = p.state().join("logs");
    fs::create_dir_all(&log).unwrap();
    let data = "test output with utf8 · результат\n".repeat(3000);
    fs::write(log.join("large.log"), &data).unwrap();
    let before = p.online()["workers"][0]["saved_bytes"].as_u64().unwrap();
    executable(&p.root().join("ssh"), "#!/bin/sh\nexit 255\n");
    let output = p.raw(&["logs", "w1", "large", "-n", "3000"], 0);
    assert_eq!(output.stdout, data.as_bytes());
    let after = p.online()["workers"][0]["saved_bytes"].as_u64().unwrap();
    assert!(after - before > data.len() as u64);

    // Neither the file size nor a reused filename can identify the cached bytes.
    let same_size = data.replacen("test", "next", 1);
    fs::write(log.join("large.log"), &same_size).unwrap();
    assert_eq!(
        p.raw(&["logs", "w1", "large", "-n", "3000"], 0).stdout,
        same_size.as_bytes()
    );

    // The next response changes size and encoding on the same connection.
    let updated = [data.as_bytes(), b"\xffnew\n"].concat();
    fs::write(log.join("large.log"), &updated).unwrap();
    let output = p.raw(&["logs", "w1", "large", "-n", "3001"], 0);
    assert_eq!(output.stdout, updated);
    assert_eq!(
        p.raw(&["logs", "w1", "large", "-n", "1"], 0).stdout,
        b"\xffnew\n"
    );
    assert_eq!(p.online()["workers"][0]["retries"], 0);
}

#[test]
fn status_reports_an_unknown_worker_as_json() {
    let p = Pool::new();
    for args in [&["status", "nosuch"][..], &["jobs", "nosuch"]] {
        let answer = p.get(args, 1);
        assert_eq!(answer["ok"], false);
        let error = answer["error"].as_str().unwrap();
        assert!(error.starts_with("Unknown host: nosuch"), "{error}");
    }
    let text = p.raw(&["status", "nosuch"], 1);
    assert!(text.stdout.is_empty());
    assert!(String::from_utf8_lossy(&text.stderr).contains("Known: w1"));
}

#[test]
fn plain_rpc_worker_remains_connected_without_compression() {
    let p = Pool::new();
    p.start();
    let binary = p.worker().join(".local/share/fleet/agent/fleet-agent");
    let plain = binary.with_extension("plain");
    executable(
        &plain,
        &format!(
            "#!/bin/sh\nunset FLEET_WIRE_ZLIB FLEET_WIRE_LZ4\nexec '{}' \"$@\"\n",
            AGENT
        ),
    );
    fs::rename(plain, binary).unwrap();
    p.ok(&["daemon", "start"]);
    assert_eq!(p.online()["workers"][0]["rpc"], true);
    fs::create_dir_all(p.state().join("logs")).unwrap();
    let data = "long line ".repeat(1200);
    fs::write(p.state().join("logs/plain.log"), &data).unwrap();
    assert_eq!(p.raw(&["logs", "w1", "plain"], 0).stdout, data.as_bytes());
    let status = p.online();
    let row = &status["workers"][0];
    assert_eq!(row["saved_bytes"], 0);
    assert_eq!(row["retries"], 0);
    assert_eq!(row["rpc_requests"], 1);
}

#[test]
fn shared_reads_use_current_jobs_and_never_open_another_ssh_session() {
    let p = Pool::new();
    p.start();
    p.ok(&["daemon", "start"]);
    assert_eq!(p.online()["workers"][0]["rpc"], true);
    let id = p.launch(
        "echo begin; for i in 1 2 3 4 5 6 7 8; do [ ! -f ready ] || break; sleep 1; done; echo end",
    );
    // The runner creates the log before the command writes to it.
    let log = p.state().join(format!("logs/{id}.log"));
    eventually(|| (fs::read(&log).ok()? == b"begin\n").then_some(()));
    // The existing stream stays connected. Any attempt to spawn another SSH must fail.
    executable(
        &p.root().join("ssh"),
        "#!/bin/sh\ntouch \"$HOME/unexpected\"\nexit 255\n",
    );
    let row = &p.ok(&["jobs", "w1", "--mine"])["hosts"][0]["jobs"][0];
    assert_eq!(row["id"], id);
    assert!(row["elapsed_s"].is_number());
    let mut waiter = p
        .cmd(CLI)
        .args(["wait", "w1", &id, "--timeout", "1", "--json"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    eventually(|| (p.online()["workers"][0]["rpc_requests"].as_u64()? >= 2).then_some(()));
    assert_eq!(p.raw(&["logs", "w1", &id, "-n", "1"], 0).stdout, b"begin\n");
    assert!(
        waiter.try_wait().unwrap().is_none(),
        "reads serialized behind wait"
    );
    let result = waiter.wait_with_output().unwrap();
    assert_eq!(result.status.code(), Some(124));
    let timeout: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(timeout["status"], "timeout");
    assert_eq!(timeout["tail"], "begin");
    fs::write(p.worker().join("ready"), "").unwrap();
    assert_eq!(
        p.ok(&["wait", "w1", &id, "--verbose"])["tail"],
        "begin\nend"
    );
    assert_eq!(
        p.raw(&["logs", &id, "-f", "--grep", "^end"], 0).stdout,
        b"end\n"
    );
    assert_eq!(p.ok(&["pull", "w1", &id])["files"], 0);
    assert_eq!(
        p.ok(&["jobs", "--history", "1"])["hosts"][0]["history"][0]["id"],
        id
    );
    let data = b"before\n\xff\0last";
    fs::write(p.state().join("logs/unindexed.log"), data).unwrap();
    assert_eq!(
        p.raw(&["logs", "unindexed", "-n", "1"], 0).stdout,
        b"\xff\0last"
    );
    let d = p.online();
    let w = &d["workers"][0];
    assert!(w["rpc_requests"].as_u64().unwrap() >= 9);
    assert!(w["rx_bytes"].as_u64().unwrap() > 0 && w["tx_bytes"].as_u64().unwrap() > 0);
    assert!(!p.root().join("unexpected").exists());
}

#[test]
fn jobs_names_the_workers_that_did_not_answer() {
    let p = Pool::new();
    let text = |args: &[&str]| {
        let out = p.raw(args, 0);
        let read = |bytes| String::from_utf8(bytes).unwrap();
        (read(out.stdout), read(out.stderr))
    };
    assert_eq!(text(&["jobs"]), ("No active jobs.\n".into(), String::new()));
    p.catalog(json!([{"name":"w1","ssh":"w1"},{"name":"lost","ssh":"lost"}]));
    let id = p.launch("sleep 30");
    // The local SSH double knows no worker with this name.
    for args in [&["jobs", "lost"][..], &["jobs", "lost", "--id-only"]] {
        let (jobs, warning) = text(args);
        assert_eq!(jobs, "");
        assert!(warning.contains("lost did not answer"), "{warning}");
    }
    let (jobs, warning) = text(&["jobs"]);
    assert!(jobs.contains(&id) && jobs.lines().count() == 1, "{jobs}");
    assert!(!warning.contains("w1 did not"), "{warning}");
    assert_eq!(text(&["jobs", "--id-only"]).0, format!("w1 {id}\n"));
    assert_eq!(p.ok(&["jobs", "lost"])["hosts"][0]["reachable"], false);
    p.ok(&["kill", "w1", &id]);
}

#[test]
fn a_followed_log_continues_after_a_drop_without_repeats() {
    let p = Pool::new();
    let log = |id: &str| p.state().join(format!("logs/{id}.log"));
    // The first connection ends in the middle of its window, after it sent some output.
    let follow = |id: &str, before_drop: &str| {
        let flaky = p.root().join("flaky");
        executable(
            &flaky,
            &format!(
                "#!/bin/sh\nif [ ! -f '{0}/dropped' ]; then touch '{0}/dropped'; '{0}/ssh' \"$@\" & c=$!\n\
                {before_drop}; sleep 2; kill $c; touch '{0}/workers/w1/go'; echo 'Broken pipe' >&2\n\
                exit 255; fi\nexec '{0}/ssh' \"$@\"\n",
                p.root().display()
            ),
        );
        let args = ["logs", "w1", id, "-f"];
        let o = p
            .cmd(CLI)
            .env("FLEET_SSH", &flaky)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(o.status.code(), Some(0), "{o:?}");
        fs::remove_file(p.root().join("dropped")).unwrap();
        fs::remove_file(p.worker().join("go")).unwrap();
        String::from_utf8(o.stdout).unwrap()
    };
    let wait = "while [ ! -f \"$HOME/go\" ]; do sleep 0.05; done; echo last";
    let id = p.launch(&format!(
        "for i in $(seq 1 3000); do echo \"line $i\"; done; {wait}"
    ));
    eventually(|| {
        fs::read_to_string(log(&id))
            .ok()?
            .contains("line 3000\n")
            .then_some(())
    });
    let text = follow(&id, ":");
    let lines: Vec<_> = text.lines().collect();
    let first: usize = lines[0].strip_prefix("line ").unwrap().parse().unwrap();
    assert!(first > 2000, "{first}");
    let mut expected: Vec<_> = (first..=3000).map(|i| format!("line {i}")).collect();
    expected.push("last".into());
    assert_eq!(lines, expected);

    // The log appears only after the first connection began to wait for it.
    let id = p.launch(wait);
    eventually(|| fs::rename(log(&id), p.root().join("later")).ok());
    let add = format!("sleep 1; printf 'one\\ntwo\\n' > '{0}'", log(&id).display());
    let text = follow(&id, &add);
    assert!(text.starts_with("one\ntwo\n"), "{text}");
    assert_eq!(text.matches("one\n").count(), 1, "{text}");
}

#[test]
fn watch_drains_binary_frames_and_recovers_on_a_lost_stream() {
    let p = Pool::new();
    p.start();
    p.ok(&["daemon", "start"]);
    p.online();
    let output = p.raw(
        &[
            "run",
            "--host",
            "w1",
            "--no-rex",
            "--",
            "head -c 700000 /dev/zero",
        ],
        0,
    );
    assert_eq!(output.stdout, vec![0u8; 700000]);
    let id=p.launch("echo first; for i in 1 2 3 4 5 6 7 8; do [ ! -f ready ] || break; sleep 1; done; echo last");
    let mut reader = p
        .cmd(CLI)
        .args(["logs", "w1", &id, "-f"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut log = BufReader::new(reader.stdout.take().unwrap());
    let mut line = String::new();
    log.read_line(&mut line).unwrap();
    assert_eq!(line, "first\n");
    p.ok(&["agent", "stop", "w1"]);
    fs::write(p.worker().join("ready"), "").unwrap();
    assert!(reader.wait().unwrap().success());
    let tail: Vec<_> = log.lines().map(Result::unwrap).collect();
    assert_eq!(tail, ["last"]);
    p.ok(&["agent", "start", "w1"]);
    assert_eq!(p.online()["workers"][0]["rpc"], true);
    assert_eq!(p.ok(&["wait", "w1", &id])["tail"], "first\nlast");
}

#[test]
fn legacy_snapshots_and_catalog_changes_disable_rpc() {
    let p = Pool::new();
    p.start();
    let bin = p.worker().join(".local/share/fleet/agent/fleet-agent");
    let legacy = bin.with_extension("legacy");
    executable(
        &legacy,
        &format!("#!/bin/sh\nunset FLEET_READ_RPC\nexec '{}' \"$@\"\n", AGENT),
    );
    fs::rename(legacy, &bin).unwrap();
    p.ok(&["daemon", "start"]);
    let status = p.online();
    assert_eq!(status["workers"][0]["rpc"], false);
    assert_eq!(p.ok(&["status"])["hosts"][0]["transport"], "daemon");
    let id = p.launch("echo legacy");
    assert_eq!(p.ok(&["wait", "w1", &id])["tail"], "legacy");
    assert_eq!(
        p.ok(&["jobs", "--history", "1"])["hosts"][0]["history"][0]["id"],
        id
    );
    assert_eq!(p.online()["workers"][0]["rpc_requests"], 0);
    p.ok(&["daemon", "stop"]);
    p.ok(&["agent", "install", "w1", "--binary", AGENT]);
    p.ok(&["daemon", "start"]);
    assert_eq!(p.online()["workers"][0]["rpc"], true);
    let log = p.root().join("workers/w2/.local/state/fleet/logs");
    fs::create_dir_all(&log).unwrap();
    fs::write(log.join(format!("{id}.log")), "other\n").unwrap();
    p.catalog(json!([{"name":"w1","ssh":"w2"}]));
    assert_eq!(p.raw(&["logs", "w1", &id], 0).stdout, b"other\n");
}

#[test]
fn lost_stage_acknowledgment_never_replays_a_submission() {
    let p = Pool::new();
    p.start();
    p.ok(&["daemon", "start"]);
    p.online();
    let fake = include_str!("fixtures/ssh.sh").replace(
        "exec /bin/sh -c \"$*\"",
        r#"
case "$*" in
    *"stage 1"*)
        echo stage >> "$HOME/submissions"
        /bin/sh -c "$*" 2>/dev/null
        exit 255 ;;
    *"exec sh -s"*) echo legacy >> "$HOME/submissions" ;;
esac
exec /bin/sh -c "$*""#,
    );
    executable(&p.root().join("ssh"), &fake);
    let result = p.get(
        &[
            "run",
            "--host",
            "w1",
            "--no-rex",
            "--",
            "echo once >> count",
        ],
        1,
    );
    assert!(
        result["error"].as_str().unwrap().contains("unconfirmed"),
        "{result}"
    );
    // The caller checks the job by this pair and never parses the message.
    assert_eq!(result["host"], "w1", "{result}");
    assert_eq!(result["unconfirmed"], true, "{result}");
    let id = result["job_id"].as_str().unwrap();
    assert_eq!(result["diagnostic"]["kind"], "launch_unconfirmed");
    assert_eq!(
        result["diagnostic"]["next_step"],
        format!("fleet wait w1 {id} --json")
    );
    assert!(result["error"].as_str().unwrap().contains(id), "{result}");
    eventually(|| p.state().join("history.jsonl").is_file().then_some(()));
    assert_eq!(p.ok(&["wait", "w1", id])["status"], "finished");
    assert_eq!(
        fs::read_to_string(p.worker().join("submissions")).unwrap(),
        "stage\n"
    );
    assert_eq!(
        fs::read_to_string(p.worker().join("count")).unwrap(),
        "once\n"
    );
}

#[test]
fn a_lost_ssh_reader_retains_the_original_pair_without_replaying_the_job() {
    let p = Pool::new();
    let id = p.launch("echo once >> count; exit 255");
    let ssh = p.root().join("ssh");
    executable(&ssh, "#!/bin/sh\necho 'connection reset' >&2\nexit 255\n");
    let lost = p.get(&["wait", "--last", "--timeout", "1"], 1);
    assert_eq!(lost["host"], "w1");
    assert_eq!(lost["job_id"], id);
    assert_eq!(lost["stage"], "wait");
    assert_eq!(lost["diagnostic"]["kind"], "connection_lost");
    assert_eq!(
        lost["diagnostic"]["next_step"],
        format!("fleet wait w1 {id} --json")
    );
    assert!(lost.get("exit_code").is_none() && lost.get("stopped").is_none());
    executable(&ssh, include_str!("fixtures/ssh.sh"));
    let done = p.get(&["wait", "w1", &id], 255);
    assert_eq!(done["status"], "finished");
    assert_eq!(done["diagnostic"]["kind"], "command");
    assert_eq!(
        fs::read_to_string(p.worker().join("count")).unwrap(),
        "once\n"
    );
}

#[test]
fn compact_submission_preserves_environment_busy_status_and_failure() {
    let p = Pool::new();
    p.start();
    p.ok(&["daemon", "start"]);
    p.online();
    fs::write(
        p.root().join(".fleet.json"),
        r#"{"env":{"CHECK":"a'b @@q_cmd@@ $HOME","PREFIX":"/usr/local"},"cache":true,"resource_env":["TEST_DB"]}"#,
    )
    .unwrap();
    let output = p.raw(&["--json", "run", "--host", "w1", "--", r#"test -n "$TEST_DB" && test "$TEST_DB" = "$FLEET_RESOURCE_ID" && echo "$CHECK"; exit 7"#], 7);
    eprintln!("launch stderr: {}", String::from_utf8_lossy(&output.stderr));
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["tail"], "a'b @@q_cmd@@ $HOME");
    assert_eq!(result["stage"], "run");
    let job = p.ok(&["stats", "w1", "--job", result["job_id"].as_str().unwrap()]);
    check_submit_details(&job, "agent", false);
    assert!(!job.to_string().contains("@@q_cmd@@"));
    assert!(!job.to_string().contains("TEST_DB"));
    let id = p.launch("sleep 8");
    p.started(&id);
    let blocked = p.get(
        &["run", "--host", "w1", "--exclusive", "--", "touch repeated"],
        75,
    );
    assert_eq!(blocked["status"], "busy");
    assert!(!p.worker().join("repeated").exists());
    p.ok(&["kill", "w1", &id]);
}

fn lock_launch_statistics(p: &Pool) -> rusqlite::Connection {
    p.ok(&["run", "--host", "w1", "--", "true"]);
    let path = fs::read_dir(p.root().join("state/daemon"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "sqlite3"))
        .unwrap();
    let db = rusqlite::Connection::open(path).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    db
}

#[test]
fn background_launch_retries_busy_statistics_once_after_reply() {
    for release_on_reply in [true, false] {
        let p = Pool::new();
        let db = lock_launch_statistics(&p);
        let ssh = include_str!("fixtures/ssh.sh").replace(
            r#"exec /bin/sh -c "$*""#,
            r#"case "$*" in *"exec sh -s"*) echo submit >> "$HOME/submissions" ;; esac
exec /bin/sh -c "$*""#,
        );
        executable(&p.root().join("ssh"), &ssh);
        let mut child = p
            .cmd(CLI)
            .args([
                "--json",
                "run",
                "--host",
                "w1",
                "--bg",
                "--no-rex",
                "--",
                "echo once >> count",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // Keep the first write locked until the CLI actually sends the job ID.
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let line = lines.next().unwrap().unwrap();
        if release_on_reply {
            db.execute_batch("ROLLBACK").unwrap();
        }
        // Even a permanent lock must let the CLI exit with the original reply.
        eventually(|| child.try_wait().unwrap());
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert!(lines.next().is_none());
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["ok"], true);
        assert_eq!(reply["host"], "w1");
        let id = reply["job_id"].as_str().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        if release_on_reply {
            assert!(!stderr.contains("Fleet statistics:"), "{stderr}");
            let job = p.ok(&["stats", "w1", "--job", id]);
            assert!(job["select_ms"].is_u64(), "{job}");
            check_submit_details(&job, "script", false);
        } else {
            assert_eq!(stderr.matches("Fleet statistics:").count(), 1, "{stderr}");
            db.execute_batch("ROLLBACK").unwrap();
        }
        let (rows, at): (usize, Option<i64>) = db
            .query_row(
                "SELECT count(*), max(at) FROM launches WHERE id=?",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(rows, usize::from(release_on_reply));
        if let Some(at) = at {
            let index = fs::read_to_string(p.root().join("state/client-jobs.jsonl")).unwrap();
            let entry: Value = serde_json::from_str(index.lines().next_back().unwrap()).unwrap();
            assert_eq!(entry["id"], id);
            assert!(at <= entry["ts"].as_i64().unwrap());
        }
        assert_eq!(
            fs::read_to_string(p.worker().join("submissions")).unwrap(),
            "submit\n"
        );
        p.ok(&["wait", "w1", id]);
        assert_eq!(
            fs::read_to_string(p.worker().join("count")).unwrap(),
            "once\n"
        );
    }
}

#[test]
fn foreground_launch_recovers_busy_statistics_without_resubmitting() {
    let p = Pool::new();
    let db = lock_launch_statistics(&p);
    let child = p
        .cmd(CLI)
        .args([
            "--json",
            "run",
            "--host",
            "w1",
            "--timeout",
            "20",
            "--",
            r#"echo run >> "$HOME/count"; while [ ! -f "$HOME/go" ]; do sleep 0.05; done; exit 7"#,
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The local index is appended only after the first statistics write returns.
    let index = p.root().join("state/client-jobs.jsonl");
    eventually(|| (fs::read_to_string(&index).ok()?.lines().count() == 2).then_some(()));
    db.execute_batch("ROLLBACK").unwrap();
    fs::write(p.worker().join("go"), "").unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(7), "{output:?}");
    assert_eq!(
        fs::read_to_string(p.worker().join("count")).unwrap(),
        "run\n"
    );
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    let job = p.ok(&["stats", "w1", "--job", result["job_id"].as_str().unwrap()]);
    assert_eq!(job["exit_code"], 7);
    check_submit_details(&job, "script", false);
}

#[test]
fn a_job_ends_with_its_command_and_stops_what_the_command_left_running() {
    for agent in [false, true] {
        let p = Pool::new();
        if agent {
            p.install();
        }
        let home = p.worker();
        // A child that holds the log open. Before, the job lasted as long as the child,
        // even past its time limit.
        let started = Instant::now();
        let head = ["run", "--host", "w1", "--timeout", "4", "--"];
        let job = p.ok(&[&head[..], &["sleep 12 & echo main-done"]].concat());
        assert!(
            started.elapsed() < Duration::from_secs(8),
            "agent={agent} {job}"
        );
        assert!(job.get("timed_out").is_none(), "{job}");
        let tail = job["tail"].as_str().unwrap();
        assert!(tail.contains("main-done"), "{tail}");
        assert!(
            tail.contains("[fleet] Stopping the processes that the command left"),
            "{tail}"
        );

        // A child that lets go of the log is in the group of the command too. Each child
        // sleeps for its own odd time, so that a search by that text finds only this child.
        let gone = |text: &str| {
            eventually(|| {
                let found = Command::new("pgrep").args(["-f", text]).output().unwrap();
                (!found.status.success()).then_some(())
            })
        };
        let quiet = r#"(sleep 41.13; touch "$HOME/late") >/dev/null 2>&1 & echo ok"#;
        let job = p.ok(&["run", "--host", "w1", "--", quiet]);
        assert!(job["tail"].as_str().unwrap().contains("ok"), "{job}");
        gone("sleep 41.13");
        // A child that ignores the first signal is stopped after a short wait.
        // The command waits until the child has set its trap.
        let stubborn = concat!(
            r#"(trap "" TERM; touch "$HOME/ready"; sleep 41.27) & "#,
            r#"while [ ! -f "$HOME/ready" ]; do sleep 0.05; done; echo ok"#
        );
        let started = Instant::now();
        p.ok(&["run", "--host", "w1", "--", stubborn]);
        assert!(started.elapsed() > Duration::from_secs(2), "agent={agent}");
        gone("sleep 41.27");
        // A stop while the runner waits for such a child keeps the code of the command.
        fs::remove_file(home.join("ready")).unwrap();
        let id = p.launch(stubborn);
        let log = p.state().join(format!("logs/{id}.log"));
        eventually(|| {
            let text = fs::read_to_string(&log).unwrap_or_default();
            text.contains("Stopping the processes").then_some(())
        });
        let _ = p.cmd(CLI).args(["kill", "w1", &id]).output().unwrap();
        let ended = p.ok(&["wait", "w1", &id, "--timeout", "10"]);
        assert_eq!(ended["status"], "finished", "{ended}");
        assert_eq!(ended["exit_code"], 0, "{ended}");
        assert!(ended.get("stopped").is_none(), "{ended}");
        gone("sleep 41.27");
        // The exit code of the command stays, and a command that cleans up gets no notice.
        let own = r#"sleep 30 & child=$!; echo work; kill $child; wait $child; exit 7"#;
        let job = p.get(&["run", "--host", "w1", "--", own], 7);
        let tail = job["tail"].as_str().unwrap();
        assert!(!tail.contains("Stopping the processes"), "{job}");
        assert!(!home.join("late").exists());
    }
}

#[test]
fn project_variables_reach_the_job_and_never_change_the_runner() {
    for agent in [false, true] {
        let p = Pool::new();
        if agent {
            p.install();
        }
        let repo = p.root().join("repo");
        fs::create_dir(&repo).unwrap();
        let work = p.worker().join("fleet-work");
        fs::create_dir_all(work.join("other")).unwrap();
        // The runner, its cleanup and the supervisor have variables with these names.
        let mut env = json!({"HOME": p.root(), "WORK_DIR": work.join("other")});
        for name in [
            "PREFIX",
            "STATE",
            "RC_FILE",
            "PGID_FILE",
            "TIMEOUT_S",
            "limit",
            "pgid",
            "timed_out",
        ] {
            env[name] = "mine".into();
        }
        let run = |setup: &str, command: &str, code| {
            let profile = json!({"env": env, "resource_env": ["JOB_ID"], "setup": setup});
            fs::write(repo.join(".fleet.json"), profile.to_string()).unwrap();
            let head = ["run", "--host", "w1", "--no-rex", "--sync", "repo"];
            let tail = ["--isolated", "--timeout", "20", "--", command];
            p.get(&[&head[..], &tail].concat(), code)
        };
        let result = run(
            "true",
            r#"test "$JOB_ID" = "$FLEET_RESOURCE_ID" && touch "$FLEET_OUT/report" &&
echo "$HOME $WORK_DIR $PREFIX $STATE $RC_FILE $PGID_FILE $TIMEOUT_S $limit $pgid $timed_out""#,
            0,
        );
        let expected = format!(
            "{} {}{}",
            p.root().display(),
            work.join("other").display(),
            " mine".repeat(8)
        );
        assert_eq!(result["tail"], expected);
        assert_eq!(result["artifacts_count"], 1);
        // Fleet removes the copy of this job and nothing else. It releases the slot first.
        eventually(|| {
            let left: Vec<_> = fs::read_dir(&work)
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            (left == ["other"]).then_some(())
        });
        assert_eq!(run("exit 3", "true", 3)["stage"], "setup");
        let id = result["job_id"].as_str().unwrap();
        assert!(p.ok(&["stats", "w1", "--job", id])["setup_s"].is_number());
    }
}

#[test]
fn a_one_off_copy_is_removed_only_while_it_is_the_directory_of_the_job() {
    for agent in [false, true] {
        let p = Pool::new();
        if agent {
            p.install();
        }
        let repo = p.root().join("repo");
        fs::create_dir(&repo).unwrap();
        fs::write(repo.join("file"), "").unwrap();
        let work = p.worker().join("fleet-work");
        let run = |command: &str| {
            let head = ["run", "--host", "w1", "--no-rex", "--sync", "repo"];
            p.ok(&[&head[..], &["--isolated", "--", command]].concat())
        };
        let children = |dir: &Path| {
            let mut names: Vec<_> = fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        };
        // The runner reports a kept copy in the job log after it publishes the result.
        let kept = |result: &Value| {
            let id = result["job_id"].as_str().unwrap();
            let log = p.state().join(format!("logs/{id}.log"));
            eventually(|| {
                let text = fs::read_to_string(&log).unwrap();
                let line = text.lines().find(|l| l.starts_with("[fleet] Kept "))?;
                Some(line.to_owned())
            })
        };

        run("test -f file");
        eventually(|| children(&work).is_empty().then_some(()));

        // Another directory under the name of the copy stays, with its files.
        let result =
            run(r#"d="$FLEET_WORK_DIR" && mv "$d" "$d.old" && mkdir "$d" && touch "$d/mine""#);
        assert!(kept(&result).ends_with(": another directory replaced it"));
        let names = children(&work);
        assert_eq!(names.len(), 2, "{names:?}");
        assert!(work.join(&names[0]).join("mine").is_file());
        assert!(work.join(&names[1]).join("file").is_file());
        for name in names {
            fs::remove_dir_all(work.join(name)).unwrap();
        }

        // A link under the name of the copy stays, and so does the directory that it names.
        fs::create_dir(p.worker().join("outside")).unwrap();
        fs::write(p.worker().join("outside/mine"), "").unwrap();
        let result = run(r#"d="$FLEET_WORK_DIR" && rm -rf "$d" && ln -s "$HOME/outside" "$d""#);
        assert!(kept(&result).ends_with(": a link replaced it"));
        let names = children(&work);
        assert_eq!(names.len(), 1, "{names:?}");
        assert!(work.join(&names[0]).is_symlink());
        assert!(p.worker().join("outside/mine").is_file());
        fs::remove_file(work.join(&names[0])).unwrap();

        // With a link in place of ~/fleet-work, the copy stays where the link leads.
        let result = run(r#"w="$HOME/fleet-work" && mv "$w" "$w.real" && ln -s "$w.real" "$w""#);
        assert!(kept(&result).ends_with("/fleet-work is a link"));
        let real = p.worker().join("fleet-work.real");
        let names = children(&real);
        assert_eq!(names.len(), 1, "{names:?}");
        assert!(real.join(&names[0]).join("file").is_file());
    }
}

#[test]
fn cleanup_removes_containers_from_the_docker_that_the_job_used() {
    let p = Pool::new();
    // The runner searches this directory first, ahead of a real Docker on the test machine.
    let bin = p.worker().join(".local/share/mise/shims");
    fs::create_dir_all(&bin).unwrap();
    executable(
        &bin.join("docker"),
        "#!/bin/sh\necho \"$DOCKER_HOST $*\" >> \"$(dirname \"$0\")/calls\"\n[ \"$1\" != ps ] || echo box\n",
    );
    fs::write(
        p.root().join(".fleet.json"),
        r#"{"env":{"DOCKER_HOST":"tcp://project"}}"#,
    )
    .unwrap();
    let args = ["run", "--host", "w1", "--timeout", "1", "--", "sleep 9"];
    assert_eq!(p.get(&args, 124)["timed_out"], true);
    let calls = fs::read_to_string(bin.join("calls")).unwrap();
    assert!(calls.contains("tcp://project rm -f box\n"), "{calls}");
}

#[test]
fn cargo_copies_reuse_a_private_build_directory_with_older_files() {
    let p = Pool::new();
    p.catalog(json!([{"name":"w1","max_jobs":3}]));
    let repo = p.root().join("crates");
    fs::create_dir_all(repo.join("src")).unwrap();
    for file in ["Cargo.lock", "src/lib.rs"] {
        fs::write(repo.join(file), "").unwrap();
    }
    // The runner searches this directory first, ahead of a real Cargo on the test machine.
    let shims = p.worker().join(".local/share/mise/shims");
    fs::create_dir_all(&shims).unwrap();
    executable(
        &shims.join("cargo"),
        r#"#!/bin/sh
[ ! -e "$HOME/old-cargo" ] && echo "$PWD $CARGO_TARGET_DIR $*" >> "$HOME/calls"
"#,
    );
    let days = |n: u64| std::time::SystemTime::now() - Duration::from_secs(n * 86400);
    let age = |path: &Path, time| fs::File::open(path).unwrap().set_modified(time).unwrap();
    let args = |flags: &[&'static str], command: &'static str| {
        let head = ["run", "--host", "w1", "--no-rex", "--sync", "crates"];
        [&head[..], &["--cache"], flags, &["--", command]].concat()
    };
    let run = |flags: &[&'static str], command| {
        let result = p.ok(&args(flags, command));
        PathBuf::from(result["tail"].as_str().unwrap())
    };
    let one_off = ["--isolated"];
    const SHOW: &str = r#"echo "$CARGO_BUILD_BUILD_DIR""#;

    let first = run(
        &one_off,
        r#"cd "$CARGO_BUILD_BUILD_DIR" && mkdir tmp && touch built tmp/report && pwd"#,
    );
    let cache = p.worker().join("fleet-cache/cargo-target/crates");
    assert_eq!(first.parent().unwrap(), cache);
    // Cargo removes the packages of the workspace. It rebuilds any other local package
    // only if the sources are newer than the last build.
    let next = r#"test -z "$(find . -type f ! -newer "$CARGO_BUILD_BUILD_DIR/built")" &&
test -z "$(ls "$CARGO_BUILD_BUILD_DIR/tmp")" && grep -Fx \
"$FLEET_WORK_DIR $CARGO_BUILD_BUILD_DIR clean --workspace --locked" "$HOME/calls" > found &&
echo "$CARGO_BUILD_BUILD_DIR""#;
    assert_eq!(run(&one_off, next), first);

    // A running job keeps its directory. A killed job gives it back.
    let holder = p.ok(&args(&["--isolated", "--bg"], "touch started; sleep 30"));
    let copy = Path::new(holder["cwd"].as_str().unwrap()).to_owned();
    eventually(|| copy.join("started").is_file().then_some(()));
    let second = run(&one_off, SHOW);
    assert_ne!(second, first);
    p.ok(&["kill", "w1", holder["job_id"].as_str().unwrap()]);
    fs::remove_dir_all(&second).unwrap();
    assert_eq!(run(&one_off, SHOW), first);

    // Files from the future would hide a change from Cargo, so the directory goes.
    let future = std::time::SystemTime::now() + Duration::from_secs(3600);
    age(&first.join("built"), future);
    let third = run(&one_off, SHOW);
    assert!(third != first && !first.exists());

    // An unused directory goes after a week.
    let idle = cache.join("build-idle");
    fs::create_dir(&idle).unwrap();
    let lease = cache.join("build-idle.lease-2147483647");
    fs::write(&lease, "").unwrap();
    age(&lease, days(6));
    assert_eq!(run(&one_off, SHOW), third);
    assert!(idle.exists());
    age(&lease, days(9));
    assert_eq!(run(&one_off, SHOW), third);
    assert!(!idle.exists() && !lease.exists());

    // Everywhere else Cargo keeps its default directory.
    let none = PathBuf::new();
    assert_eq!(run(&[], SHOW), none);
    assert_eq!(run(&["--isolated", "--keep"], SHOW), none);
    // A second lock file or an old Cargo leaves a reason in the log.
    let old_cargo = p.worker().join("old-cargo");
    for file in [&repo.join("src/Cargo.lock"), &old_cargo] {
        fs::write(file, "").unwrap();
        let log = run(&one_off, SHOW);
        let log = log.to_str().unwrap();
        assert!(log.starts_with("fleet: no saved") && !log.contains("/build-"));
        fs::remove_file(file).unwrap();
    }
    assert_eq!(run(&one_off, SHOW), third);
    fs::write(
        repo.join(".fleet.json"),
        r#"{"env":{"CARGO_TARGET_DIR":"/own"}}"#,
    )
    .unwrap();
    assert_eq!(run(&one_off, SHOW), none);
}

#[test]
fn parallel_yarn_jobs_get_separate_caches() {
    let p = Pool::new();
    p.catalog(json!([{"name":"w1","max_jobs":4}]));
    let repo = p.root().join("web");
    fs::create_dir_all(repo.join("app")).unwrap();
    // The lock file can be in a subdirectory of the project.
    fs::write(repo.join("app/yarn.lock"), "").unwrap();
    let caches = p.worker().join("fleet-cache");
    let main = caches.join("yarn");
    // An existing cache keeps its packages.
    fs::create_dir_all(&main).unwrap();
    fs::write(main.join("package"), "").unwrap();
    let args = |flags: &[&'static str], command: &'static str| {
        let head = ["run", "--host", "w1", "--no-rex", "--sync", "web"];
        [
            &head[..],
            &["--cache", "--isolated"],
            flags,
            &["--", command],
        ]
        .concat()
    };
    const SHOW: &str = r#"echo "$YARN_CACHE_FOLDER""#;
    let show = || PathBuf::from(p.ok(&args(&[], SHOW))["tail"].as_str().unwrap());
    let hold = || {
        let job = p.ok(&args(
            &["--bg"],
            r#"echo "$YARN_CACHE_FOLDER" > held.tmp; mv held.tmp held; sleep 60"#,
        ));
        let held = Path::new(job["cwd"].as_str().unwrap()).join("held");
        eventually(|| held.is_file().then_some(()));
        let cache = PathBuf::from(fs::read_to_string(held).unwrap().trim());
        (job["job_id"].as_str().unwrap().to_owned(), cache)
    };
    assert_eq!(show(), main);
    assert_eq!(show(), main);

    // Running jobs never share a cache. A killed job gives its cache back.
    let (first, first_cache) = hold();
    let (second, spare) = hold();
    assert_eq!(first_cache, main);
    assert!(spare != main && spare.parent() == Some(caches.as_path()));
    let third = show();
    assert!(third != main && third != spare && third.is_dir());
    p.ok(&["kill", "w1", &first]);
    p.ok(&["kill", "w1", &second]);
    assert_eq!(show(), main);
    assert!(main.join("package").exists());

    // A spare cache goes after a week without use. The main cache stays.
    let lease = |cache: &Path| {
        let prefix = format!("{}.lease-", cache.file_name().unwrap().to_str().unwrap());
        fs::read_dir(&caches)
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|e| {
                let name = e.file_name().unwrap().to_str().unwrap();
                name.starts_with(&prefix)
            })
            .unwrap()
    };
    let old = std::time::SystemTime::now() - Duration::from_secs(9 * 86400);
    for cache in [&main, &spare] {
        let lease = fs::File::open(lease(cache)).unwrap();
        lease.set_modified(old).unwrap();
    }
    assert_eq!(show(), main);
    assert!(!spare.exists() && third.exists());

    // A job without Yarn leaves the main cache free. The profile's own folder wins.
    fs::remove_file(repo.join("app/yarn.lock")).unwrap();
    let (other, _) = hold();
    fs::write(repo.join("app/yarn.lock"), "").unwrap();
    assert_eq!(show(), main);
    p.ok(&["kill", "w1", &other]);
    fs::write(
        repo.join(".fleet.json"),
        r#"{"env":{"YARN_CACHE_FOLDER":"/own"}}"#,
    )
    .unwrap();
    assert_eq!(show(), PathBuf::from("/own"));
}

#[test]
fn oversized_log_uses_direct_ssh_without_losing_bytes() {
    let p = Pool::new();
    p.start();
    p.ok(&["daemon", "start"]);
    p.online();
    fs::create_dir_all(p.state().join("logs")).unwrap();
    let long_line = vec![b'x'; 300_000];
    fs::write(p.state().join("logs/large.log"), &long_line).unwrap();
    assert_eq!(
        p.raw(&["logs", "w1", "large", "-n", "1"], 0).stdout,
        long_line
    );
    assert_eq!(p.online()["workers"][0]["rpc_requests"], 1);
    assert_eq!(p.ok(&["status", "w1"])["hosts"][0]["transport"], "daemon");
}

fn check_submit_details(job: &Value, mode: &str, synced: bool) {
    let details = &job["submit_details"];
    assert_eq!(details["mode"], mode, "{job}");
    assert_eq!(
        details.as_object().unwrap().len(),
        if synced { 5 } else { 4 }
    );
    assert_eq!(details["after_sync_ms"].is_u64(), synced);
    let prepare = details["prepare_ms"].as_u64().unwrap();
    let ssh = details["ssh_ms"].as_u64().unwrap();
    assert_eq!(job["submit_ms"], prepare + ssh);
    assert!(details["request_bytes"].as_u64().unwrap() > 0);
}

#[test]
fn stats_include_the_bytes_and_ssh_wait_of_a_refused_submission() {
    let p = Pool::new();
    p.catalog(json!([{"name":"w1", "primary":true}, {"name":"w2"}]));
    p.fixed_worker_metrics();
    let transport = p.root().join("ssh");
    // Count stdin without saving it. The first worker refuses, the second acknowledges.
    let ssh = fs::read_to_string(&transport).unwrap().replace(
        "exec /bin/sh -c \"$*\"",
        r#"case "$*" in
    *"exec sh -s"*)
        wc -c >> "$FLEET_FAKE_ROOT/sizes"
        if [ "$host" = w1 ]; then
            sleep 0.05
            echo 'FLEET_BUSY: slots full' >&2
            exit 75
        fi
        echo "__FLEET__ STAGED $HOME" >&2
        exit 0 ;;
esac
exec /bin/sh -c "$*""#,
    );
    executable(&transport, &ssh);
    let launch = p.ok(&[
        "run",
        "--host",
        "auto",
        "--bg",
        "--no-rex",
        "--",
        "echo private-argument",
    ]);
    assert_eq!(launch["host"], "w2");
    let job = p.ok(&["stats", "w2", "--job", launch["job_id"].as_str().unwrap()]);
    check_submit_details(&job, "script", false);
    let sizes = fs::read_to_string(p.root().join("workers/sizes")).unwrap();
    let sizes: Vec<u64> = sizes
        .split_whitespace()
        .map(|n| n.parse().unwrap())
        .collect();
    assert_eq!(sizes.len(), 2);
    assert_eq!(job["submit_details"]["request_bytes"], sizes[0] + sizes[1]);
    assert!(job["submit_details"]["ssh_ms"].as_u64().unwrap() >= 40);
    assert!(
        !job["submit_details"]
            .to_string()
            .contains("private-argument")
    );
}

#[test]
fn stats_compare_a_saved_forecast_with_the_matching_job_before_download() {
    use fleet_core::monitor::{
        daemon::{
            Endpoint,
            statistics::{Launch, Outcome, TimeEstimate},
        },
        timestamp,
    };
    let p = Pool::new();
    let config = p.root().join("hosts.json");
    let host = &fleet_core::load_host_configs_from(&config).unwrap()[0];
    let ep = Endpoint::new(&p.root().join("state"), &config, &p.root().join("ssh"));
    let mut launch = Launch {
        select: Duration::from_millis(100),
        sync: Some(Duration::from_millis(700)),
        submit: Some(Duration::from_millis(200)),
        ..Default::default()
    };
    launch.submission.set_forecast(
        [17; 32],
        Some(TimeEstimate {
            samples: 5,
            total_ms: 10_000,
            low_ms: 9_000,
            high_ms: 12_000,
            select_ms: 100,
            wait_ms: 0,
            sync_ms: Some(700),
            submit_ms: 200,
            worker_ms: 9_000,
            setup_ms: Some(2_000),
        }),
    );
    ep.record_launch(
        Some(host),
        Some("forecast"),
        "user",
        Outcome::Accepted,
        &launch,
    )
    .unwrap();
    let args = ["stats", "w1", "--job", "forecast"];
    assert!(p.ok(&args).get("forecast_result").is_none());
    fs::create_dir_all(p.state().join("results")).unwrap();
    let finished_at = timestamp() + 2;
    let job = fleet_core::HistoryJob {
        id: "forecast".into(),
        host: "w1".into(),
        duration_s: 11,
        setup_s: Some(3),
        started_at: finished_at - 11,
        finished_at,
        ..Default::default()
    };
    fs::write(
        p.state().join("results/forecast.json"),
        serde_json::to_vec(&job).unwrap(),
    )
    .unwrap();
    // A worker clock slightly ahead must not hide a successful wait.
    for _ in 0..2 {
        let reply = p.ok(&["wait", "w1", "forecast"]);
        assert_eq!(reply["job"]["finished_at"], finished_at);
        let immediate = p.ok(&args);
        assert_eq!(immediate["result"], "success");
        assert_eq!(immediate["forecast_result"]["actual_ms"], 12_000);
    }
    ep.record_result(host, &job, Some((Duration::from_secs(2), 80)))
        .unwrap();
    let timing = p.ok(&args);
    let report = &timing["forecast_result"];
    assert_eq!(timing["observed_total_ms"], 14_000);
    assert_eq!(report["estimate"]["total_ms"], 10_000);
    assert_eq!(report["actual_ms"], 12_000);
    assert_eq!(report["delta_ms"], 2_000);
    assert_eq!(report["delta_pct"], 20.0);
    assert_eq!(report["phases"].as_array().unwrap().len(), 5);
    assert_eq!(
        report["largest_overrun"],
        json!({
            "phase": "worker", "estimated_ms": 9000, "actual_ms": 11000, "delta_ms": 2000
        })
    );
    assert!(report.get("workload").is_none());
    let text = String::from_utf8(p.raw(&args, 0).stdout).unwrap();
    assert!(text.contains("actual minus forecast +2000 ms (+20.0%)"));
}

#[test]
fn stats_track_one_real_launch_with_setup_wait_and_download() {
    let p = Pool::new();
    p.ok(&["run", "--dry-run", "--", "true"]);
    assert_eq!(p.ok(&["stats"])["analytics"]["attempts"], 0);
    let dir = p.root().join("demo");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join(".fleet.json"), r#"{"setup":"echo ready > ready"}"#).unwrap();
    let launch = p.ok(&[
        "run",
        "--caller",
        "omp",
        "--host",
        "w1",
        "--sync",
        dir.to_str().unwrap(),
        "--isolated",
        "--bg",
        "--no-rex",
        "--",
        r#"cat ready > "$FLEET_OUT/result.txt""#,
    ]);
    let id = launch["job_id"].as_str().unwrap();
    for _ in 0..2 {
        p.ok(&["wait", "w1", id]);
        p.ok(&["pull", "w1", id]);
    }
    let job = p.ok(&["stats", "w1", "--job", id, "--local-seconds", "120"]);
    check_submit_details(&job, "script", true);
    assert_eq!(job["caller"], "omp");
    assert_eq!(job["result"], "success");
    let total = job["duration_s"].as_i64().unwrap() * 1000
        + ["select_ms", "wait_ms", "sync_ms", "submit_ms", "pull_ms"]
            .iter()
            .map(|&field| job[field].as_i64().unwrap())
            .sum::<i64>();
    assert_eq!(job["observed_total_ms"], total);
    assert_eq!(job["estimated_savings_ms"], 120_000 - total);
    // The local measurement is an input to one comparison. Fleet never saves it.
    let unpaired = p.ok(&["stats", "w1", "--job", id]);
    assert!(unpaired.get("local_seconds").is_none());
    assert!(unpaired["estimated_savings_ms"].is_null());
    for key in [
        "setup_s",
        "duration_s",
        "select_ms",
        "sync_ms",
        "wait_ms",
        "submit_ms",
        "pull_ms",
        "execution_delta_s",
    ] {
        assert!(job[key].is_number(), "{job:?} missing {key}");
    }
    let report = p.ok(&["stats", "w1"]);
    let a = &report["analytics"];
    assert_eq!(a["accepted"], 1);
    assert_eq!(a["completed"], 1);
    assert_eq!(a["setup"]["count"], 1);
    assert_eq!(a["pull"]["count"], 1);
    assert_eq!(a["downloaded_bytes"], 6);
    assert_eq!(a["offload"]["jobs"], 1);
    assert_eq!(a["joined_requests"], 0);
    assert_eq!(a["agents"][0]["name"], "omp");
    assert_eq!(a["agents"][0]["jobs"], 1);
    assert!(!report.to_string().contains("result.txt"));
    assert!(!report.to_string().contains("test-one"));
}

#[test]
fn stats_distinguish_availability_from_command_failure() {
    let p = Pool::new();
    p.get(&["run", "--need", "unavailable-platform", "--", "true"], 1);
    p.get(&["run", "--host", "w1", "--", "exit 5"], 5);
    let report = p.ok(&["stats"]);
    let a = &report["analytics"];
    assert_eq!(a["attempts"], 2);
    assert_eq!(a["outcomes"]["no_worker"], 1);
    assert_eq!(a["pressures"]["capability"], 1);
    assert_eq!(a["accepted"], 1);
    assert_eq!(a["failed"], 1);
    assert_eq!(
        a["host_choices"],
        json!([{"name": "w1", "auto": 0, "named": 1}])
    );
    assert_eq!(a["exit_codes"], json!([[5, 1]]));
    assert_eq!(
        a["exit_groups"],
        json!({"command": 1, "not_runnable": 0, "signal": 0, "other": 0})
    );
    let w1 = report["workers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["name"] == "w1")
        .unwrap();
    assert_eq!(
        (&w1["failed"], &w1["failures"]),
        (&json!(1), &json!([[5, 1]]))
    );
    let text = p.raw(&["stats"], 0);
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(text.contains("WORKER   JOBS   NONZERO   AVG"), "{text}");
    assert!(
        text.contains("1 nonzero · 0 setup failures · 0 timeouts\nBy exit code: 1-125 command result × 1\nExit codes: 5 × 1\nCompute"),
        "{text}"
    );
    assert_eq!(p.ok(&["stats", "w1"])["analytics"]["attempts"], 1);
}

#[test]
fn diagnostics_and_statistics_are_observations_until_confirmed() {
    let p = Pool::new();
    p.catalog(
        json!([{"name":"w1","ssh":"w1","docker":"colima"},{"name":"zmissing","ssh":"nowhere"}]),
    );
    let missing = p.ok(&["diagnose", "zmissing"]);
    assert!(missing["ssh_error"].is_string() && missing["ssh_ms"].is_null());
    let first = p.ok(&["diagnose", "w1"]);
    assert!(
        first["ssh_ms"].is_number() && first["agent"].is_null() && first["free_gb"].is_number()
    );
    assert!(
        p.ok(&["stats", "--days", "1"])["workers"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(!p.state().exists());
    p.get(&["diagnose", "w1", "--start-docker-at", "wrong"], 1);
    let agent = p.worker().join(".local/share/fleet/agent/fleet-agent");
    fs::create_dir_all(agent.parent().unwrap()).unwrap();
    executable(&agent, "#!/bin/sh\nexit 1\n");
    let text = String::from_utf8(p.raw(&["diagnose", "w1"], 0).stdout).unwrap();
    assert!(text.contains("Agent Invalid agent status"), "{text}");
    fs::remove_file(agent).unwrap();
    p.start();
    p.ok(&["daemon", "start"]);
    p.online();
    let current = p.ok(&["diagnose", "w1"]);
    assert_eq!(current["compatible"], true);
    assert_eq!(current["connected"], true);
    eventually(|| {
        p.ok(&["stats", "w1", "--days", "7"])["workers"][0]["samples"]
            .as_u64()
            .filter(|n| *n > 0)
    });
    p.ok(&["daemon", "stop"]);
    executable(&p.root().join("ssh"), "#!/bin/sh\nexit 123\n");
    assert_eq!(p.ok(&["stats"])["workers"][0]["name"], "w1");
}

#[test]
fn docker_repair_requires_the_configured_worker_and_a_fresh_check() {
    let p = Pool::new();
    p.catalog(json!([{"name":"w1","ssh":"w1","docker":"colima"}]));
    // This fake transport only records a start request. It cannot run Docker or Colima.
    executable(
        &p.root().join("ssh"),
        r#"#!/bin/sh
case "$*" in
  *'echo docker=yes'*) printf 'platform=Darwin arm64\nfree=1048576\nagent=missing\ndocker=yes\n';;
  *'docker info'*) test -e "$HOME/started";;
  *'colima start'*) echo 1 >> "$HOME/started";;
  *) exit 99;;
esac
"#,
    );
    let status = p.ok(&["diagnose", "w1"]);
    assert_eq!(status["can_start_docker"], true);
    p.get(&["diagnose", "w1", "--start-docker-at", "w2"], 1);
    let marker = p.root().join("started");
    assert!(!marker.exists());
    for _ in 0..2 {
        let repaired = p.ok(&["diagnose", "w1", "--start-docker-at", "w1"]);
        assert_eq!(repaired["docker"], "running");
        assert_eq!(repaired["can_start_docker"], false);
    }
    assert_eq!(fs::read_to_string(marker).unwrap(), "1\n");
}

#[test]
fn desktop_updater_requires_a_live_client_and_an_explicit_handoff() {
    use fleet_core::{
        FleetClient,
        cli::{UpdateOutcome, UpdatePlan},
        monitor::Monitor,
    };
    let plan = UpdatePlan {
        available: true,
        plan: "with-agents".into(),
        client_plan: "client-only".into(),
        scope: "approved".into(),
        ..Default::default()
    };
    assert!(
        FleetClient::discover()
            .apply_update(&plan, true, true)
            .is_err()
    );
    let p = Pool::new();
    let root = p.root();
    // A script written while another test forks can still be open for writing in
    // the child. Execute a fixed fixture so exec cannot race that writer on Linux.
    let helper = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/update-handoff.sh");
    let client = FleetClient::configured(
        Monitor::read_only(root.join("hosts.json"), root.join("ssh"), None),
        helper,
        "/usr/bin:/bin".into(),
        vec![("HOME".into(), root.display().to_string())],
    );
    let UpdateOutcome::Ready(manual) = client.apply_update(&plan, false, false).unwrap() else {
        panic!("missing manual handoff")
    };
    assert!(!root.join("manual").exists());
    manual.confirm().unwrap();
    let UpdateOutcome::Ready(background) = client.apply_update(&plan, true, true).unwrap() else {
        panic!("missing background handoff")
    };
    drop(background);
    for (name, expected) in [("manual", "yes"), ("background", "no")] {
        eventually(|| {
            let text = fs::read_to_string(root.join(name)).ok()?;
            (text.trim() == expected).then_some(())
        });
    }
}

#[test]
fn worker_groups_limit_retries_and_never_redirect_a_named_worker() {
    let p = Pool::new();
    p.catalog(json!([
        {"name":"w1","capabilities":["group:home"],"min_free_disk_gb":0.001,"overflow_priority":10000},
        {"name":"w2","aliases":["signer"],"capabilities":["group:office"],"min_free_disk_gb":0.001}
    ]));
    let ssh = include_str!("fixtures/ssh.sh").replace(
        "export HOME=",
        r#"echo "$host" >> "$FLEET_FAKE_ROOT/probes"
case "$*" in
  *"exec sh -s"*)
    cat >/dev/null
    echo "$host" >> "$FLEET_FAKE_ROOT/attempts"
    echo "slots full" >&2
    exit 75
    ;;
esac
export HOME="#,
    );
    executable(&p.root().join("ssh"), &ssh);
    let probes = p.root().join("workers/probes");
    let attempts = p.root().join("workers/attempts");
    p.raw(&["pick", "--fallback-group", "office"], 2);
    p.raw(&["pick", "--group", "home", "--fallback-group", "home"], 2);
    let no_match = p.get(&["pick", "--group", "missing"], 1);
    assert_eq!(no_match["hosts"], json!([]));
    let denied = p.get(
        &[
            "run", "--host", "signer", "--force", "--group", "home", "--", "true",
        ],
        1,
    );
    assert!(
        denied["error"]
            .as_str()
            .unwrap()
            .contains("outside selected groups")
    );
    p.get(
        &["exec", "--group", "home", "--host", "signer", "--", "true"],
        1,
    );
    let denied_copy = p
        .cmd(CLI)
        .env("FLEET_RSYNC", "/usr/bin/false")
        .args(["sync", ".", "signer", "--group", "home", "--dry-run"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&denied_copy.stderr).contains("outside selected groups"));
    assert!(!probes.exists());
    assert_eq!(p.ok(&["pick", "--group", "home"])["host"], "w1");
    p.get(&["run", "--group", "home", "--", "true"], 75);
    assert_eq!(fs::read_to_string(&attempts).unwrap(), "w1\n");
    assert!(
        fs::read_to_string(&probes)
            .unwrap()
            .lines()
            .all(|h| h == "w1")
    );
    p.get(
        &[
            "run",
            "--group",
            "home",
            "--fallback-group",
            "office",
            "--",
            "true",
        ],
        75,
    );
    assert_eq!(fs::read_to_string(attempts).unwrap(), "w1\nw1\nw2\n");
    let pinned = p.ok(&[
        "run",
        "--host",
        "signer",
        "--group",
        "home",
        "--fallback-group",
        "office",
        "--dry-run",
        "--",
        "true",
    ]);
    assert_eq!(pinned["host"], "w2");
}

#[test]
fn regression_auto_preview_rejects_an_ambiguous_worker_name() {
    let p = Pool::new();
    let mut hosts = [
        json!({"name":"w1", "aliases":["W2"], "capabilities":["macos"], "min_free_disk_gb":0.001}),
        json!({"name":"w2", "capabilities":["linux"], "min_free_disk_gb":0.001}),
    ];
    for _ in 0..2 {
        p.catalog(json!(hosts));
        let preview = p.get(
            &[
                "run",
                "--dry-run",
                "--host",
                "auto",
                "--need",
                "linux",
                "--",
                "true",
            ],
            1,
        );
        assert!(
            preview["error"]
                .as_str()
                .unwrap()
                .contains("Ambiguous host: w2"),
            "{preview}"
        );
        hosts.reverse();
    }
}

#[test]
fn pinned_cache_probe_rejects_ambiguous_canonical_names_before_ssh() {
    let r = SyncRepo::new();
    let p = &r.pool;
    fs::write(r.repo.join("Cargo.lock"), "version = 4\n").unwrap();
    r.git(&["add", "Cargo.lock"]);
    r.git(&["commit", "-qm", "cargo"]);
    let log = p.root().join("workers/contacts");
    p.fixed_worker_metrics();
    let ssh = fs::read_to_string(p.root().join("ssh")).unwrap().replace(
        "export HOME=",
        r#"echo "$host" >> "$FLEET_FAKE_ROOT/contacts"
case "$*" in *===META===*example-project*|*example-project*===META===*) ;; *) exit 99 ;; esac
export HOME="#,
    );
    executable(&p.root().join("ssh"), &ssh);
    executable(
        &r.rsync,
        "#!/bin/sh\necho rsync >> \"$FLEET_FAKE_ROOT/contacts\"\nexit 99\n",
    );
    let run = |options: &[&str]| {
        let args = [
            "--rsync-bin",
            r.rsync.to_str().unwrap(),
            "run",
            "--host",
            "safe",
            "--sync",
            "repo",
            "--isolated",
            "--cache",
            "--project",
            "example-project",
            "--no-profile",
        ];
        p.get(&[&args[..], options, &["--", "true"]].concat(), 1)
    };
    for strict in [false, true] {
        let mut hosts = [
            json!({"name":"w1", "aliases":["W2"], "allowed_projects":[]}),
            json!({"name":"w2", "aliases":["safe"], "fleet_policy":{"enforce_limits":strict}}),
        ];
        for _ in 0..2 {
            p.catalog(json!(hosts));
            for flags in [&[][..], &["--force"], &["--queue", "--wait-lock", "2"]] {
                let result = run(flags);
                assert!(
                    result["error"]
                        .as_str()
                        .unwrap()
                        .contains("Ambiguous host: w2"),
                    "{result}"
                );
                assert!(!log.exists(), "{flags:?}");
            }
            hosts.reverse();
        }
    }

    // A unique alias must still respect the group and the worker's enforced limits.
    p.catalog(json!([
        {"name":"w1", "allowed_projects":[]},
        {"name":"w2", "aliases":["safe"], "capabilities":["group:build"],
         "min_free_ram_gb":16, "fleet_policy":{"enforce_limits":true}},
    ]));
    let denied = run(&["--force", "--group", "other"]);
    assert!(
        denied["error"]
            .as_str()
            .unwrap()
            .contains("outside selected groups"),
        "{denied}"
    );
    assert!(!log.exists());
    let limited = run(&["--force", "--group", "build"]);
    assert!(
        limited["error"]
            .as_str()
            .unwrap()
            .contains("w2: policy: ram"),
        "{limited}"
    );
    assert_eq!(fs::read_to_string(log).unwrap(), "w2\n");
}

#[tokio::test]
async fn launch_probe_rechecks_the_catalog_before_ssh() {
    use fleet_core::monitor::{Monitor, Query};

    let p = Pool::new();
    let ssh = p.root().join("ssh");
    executable(
        &ssh,
        "#!/bin/sh\ntouch \"$(dirname \"$0\")/contacted\"\nexit 99\n",
    );
    let monitor = Monitor::read_only(p.root().join("hosts.json"), ssh, None);
    let original = json!({"name":"w1", "ssh":"w1", "capabilities":["group:build"]});
    p.catalog(json!([original]));
    let catalog = monitor.hosts().unwrap();
    for changed in [
        json!([original, {"name":"w2","aliases":["w1"]}]),
        json!([{"name":"w1","ssh":"w2","capabilities":["group:build"]}]),
        json!([{"name":"w1","ssh":"w1","capabilities":["group:build"],"allowed_projects":[]}]),
        json!([{"name":"w1","ssh":"w1","capabilities":["group:other"]}]),
    ] {
        p.catalog(changed.clone());
        let result = monitor
            .snapshot_for_launch(
                Query {
                    cargo_project: Some("example-project".into()),
                    ..Default::default()
                },
                &[&catalog[0].config],
            )
            .await;
        assert!(result.is_err(), "{changed}");
        assert!(!p.root().join("contacted").exists(), "{changed}");
    }
}

#[tokio::test]
async fn launch_probe_keeps_unchanged_workers_and_never_expands_an_empty_list() {
    use fleet_core::monitor::{Monitor, Query};

    let p = Pool::new();
    let ssh = p.root().join("ssh");
    executable(
        &ssh,
        r#"#!/bin/sh
while [ "$1" = -o ]; do shift 2; done
echo "$1" >> "$(dirname "$0")/contacts"
echo ===META===
"#,
    );
    let monitor = Monitor::read_only(p.root().join("hosts.json"), ssh, None);
    p.catalog(json!([{"name":"w1"}, {"name":"w2"}]));
    let catalog = monitor.hosts().unwrap();
    let approved = [&catalog[0].config, &catalog[1].config];
    p.catalog(json!([{"name":"w1","allowed_projects":[]}, {"name":"w2"}]));
    let rows = monitor
        .snapshot_for_launch(Query::default(), &approved)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].host.name, "w2");
    assert!(rows[0].host.reachable);

    p.catalog(json!([{"name":"w1","allowed_projects":[]}, {"name":"w2","ssh":"other"}]));
    for hosts in [&approved[..], &[]] {
        assert!(
            monitor
                .snapshot_for_launch(Query::default(), hosts)
                .await
                .is_err()
        );
    }
    assert_eq!(
        fs::read_to_string(p.root().join("contacts")).unwrap(),
        "w2\n"
    );
}

#[test]
fn regression_auto_never_retries_a_busy_worker_through_an_alias() {
    let p = Pool::new();
    p.catalog(json!([
        {"name":"w1","ssh":"w1","aliases":["w2"],"primary":true,"min_free_disk_gb":0.001},
        {"name":"w2","ssh":"w2","overflow_priority":10000,"min_free_disk_gb":0.001}
    ]));
    // Refuse the first submission. Fail hard on a second one to bound a broken retry loop.
    let ssh = include_str!("fixtures/ssh.sh").replace(
        "export HOME=",
        r#"case "$*" in
  *"exec sh -s"*)
    cat >/dev/null
    echo "$host" >> "$FLEET_FAKE_ROOT/attempts"
    [ "$(wc -l < "$FLEET_FAKE_ROOT/attempts")" -eq 1 ] || exit 1
    echo "slots full" >&2
    exit 75
    ;;
esac
export HOME="#,
    );
    executable(&p.root().join("ssh"), &ssh);
    let result = p
        .cmd(CLI)
        .args([
            "--json", "run", "--host", "auto", "--bg", "--no-rex", "--", "true",
        ])
        .output()
        .unwrap();
    let attempts = fs::read_to_string(p.root().join("workers/attempts")).unwrap();
    assert_eq!(attempts, "w1\n", "{result:?}");
    assert_eq!(result.status.code(), Some(75), "{result:?}");
    assert!(String::from_utf8_lossy(&result.stdout).contains("Ambiguous host: w2"));
}

#[test]
fn regression_filtered_log_tracks_partial_lines_between_ssh_windows() {
    let p = Pool::new();
    executable(
        &p.root().join("ssh"),
        r#"#!/bin/sh
case "$*" in
  *"W_OFF=0"*)
    [ ! -e "$HOME/window" ] || exit 99
    touch "$HOME/window"
    printf 'ER'
    echo '__FLEET__ OFF 2' >&2
    echo '__FLEET__ RUNNING now=12 started_at=10' >&2
    ;;
  *"W_OFF=2"*)
    printf 'ROR first\nignore\nERROR last'
    echo '__FLEET__ DONE {"id":"sample","exit_code":0}' >&2
    ;;
  *) exit 99 ;;
esac
"#,
    );
    let output = p.raw(&["logs", "w1", "sample", "-f", "--grep", "^ERROR"], 0);
    assert_eq!(output.stdout, b"ERROR first\nERROR last");
}

#[test]
fn auto_selection_skips_statically_ineligible_hosts_without_ssh() {
    let p = Pool::new();
    let log = p.root().join("ssh-targets.log");
    let logged_ssh = format!(
        "#!/bin/sh\nfor a in \"$@\"; do\n  case \"$a\" in\n    w1|w2|w3) echo \"$a\" >> '{}' ;;\n  esac\ndone\nexec '{}' \"$@\"\n",
        log.display(),
        p.root().join("ssh").display()
    );
    let wrapper = p.root().join("logged-ssh");
    executable(&wrapper, &logged_ssh);
    p.catalog(json!([
        {"name":"w1","ssh":"w1","max_jobs":2,"primary":true,"capabilities":["linux"]},
        {"name":"w2","ssh":"w2","max_jobs":2,"primary":true,"capabilities":["macos"]},
        {"name":"w3","ssh":"w3","max_jobs":2,"primary":true,"capabilities":["linux"],"fleet_policy":{"mode":"drain"}}
    ]));

    // Only w1 matches `--need linux` and is active; w2 and w3 must never be probed over SSH.
    let out = p
        .cmd(CLI)
        .env("FLEET_SSH", &wrapper)
        .args([
            "--json", "run", "--host", "auto", "--need", "linux", "--", "true",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let probed = fs::read_to_string(&log).unwrap_or_default();
    assert!(
        probed.lines().any(|l| l == "w1"),
        "expected w1 probe: {probed}"
    );
    assert!(
        !probed.lines().any(|l| matches!(l, "w2" | "w3")),
        "ineligible workers must not be probed: {probed}"
    );

    // When no worker satisfies static requirements, zero SSH calls should occur.
    let _ = fs::remove_file(&log);
    let miss = p
        .cmd(CLI)
        .env("FLEET_SSH", &wrapper)
        .args([
            "--json", "run", "--host", "auto", "--need", "gpu", "--", "true",
        ])
        .output()
        .unwrap();
    assert_ne!(miss.status.code(), Some(0));
    assert!(
        !log.exists(),
        "expected zero SSH calls when no worker matches statically"
    );
}

#[test]
fn doctor_advises_gnu_rsync_for_openrsync_while_staying_ok() {
    let p = Pool::new();
    executable(
        &p.root().join("ssh"),
        "#!/bin/sh\necho 'rsync=rsync version 3.2.7'\n",
    );
    let fake_open = p.root().join("fake-openrsync");
    executable(
        &fake_open,
        "#!/bin/sh\nif [ \"${1:-}\" = \"--version\" ]; then\n  printf 'openrsync: protocol version 29\\nrsync version 2.6.9 compatible\\n'\n  exit 0\nfi\nexec rsync \"$@\"\n",
    );
    let report = p.ok(&["--rsync-bin", fake_open.to_str().unwrap(), "doctor"]);
    let local = &report["client"]["rsync"];
    assert_eq!(local["ok"], true);
    assert!(
        local["advisory"]
            .as_str()
            .is_some_and(|s| s.contains("brew install rsync")),
        "{local}"
    );
}

#[test]
fn pinned_host_checks_admission_before_syncing_and_cleans_orphan_on_race() {
    let p = Pool::new();
    p.catalog(json!([
        {"name":"w1","ssh":"w1","primary":true,"max_jobs":2,"min_free_disk_gb":0.001,"overflow_priority":1},
        {"name":"w2","ssh":"w2","max_jobs":2,"min_free_disk_gb":0.001,"overflow_priority":2}
    ]));
    let src = p.root().join("project");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("file.txt"), "hello\n").unwrap();

    // Part A: Pinned --host checks busy locks before invoking rsync.
    let holder = p.ok(&[
        "run", "--host", "w1", "--lock", "db", "--bg", "--no-rex", "--", "sleep 40",
    ]);
    let holder_id = holder["job_id"].as_str().unwrap();
    p.started(holder_id);
    let spy_log = p.root().join("rsync-called.log");
    let spy_rsync = p.root().join("spy-rsync");
    executable(
        &spy_rsync,
        &format!(
            "#!/bin/sh\necho called >> '{}'\nexit 99\n",
            spy_log.display()
        ),
    );
    let out = p
        .cmd(CLI)
        .env("FLEET_RSYNC", &spy_rsync)
        .args([
            "--json",
            "run",
            "--host",
            "w1",
            "--lock",
            "db",
            "--sync",
            src.to_str().unwrap(),
            "--isolated",
            "--",
            "true",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(75), "{out:?}");
    let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(reply["status"], "busy");
    assert!(
        !spy_log.exists(),
        "rsync must not run when pinned host is busy"
    );
    assert!(
        !p.worker().join("fleet-work").exists(),
        "no work dir should be created on pre-sync refusal"
    );
    p.ok(&["kill", "w1", holder_id]);

    // Part B: Race exit-75 on auto cleans up the unused isolated copy on w1 before failing over to w2.
    let real_ssh = p.root().join("real-ssh");
    executable(&real_ssh, include_str!("fixtures/ssh.sh"));
    executable(
        &p.root().join("ssh"),
        &format!(
            r#"#!/bin/sh
set -eu
for arg in "$@"; do
  case "$arg" in
    *'exec sh -s'*)
      case "$*" in
        *' w1 '*)
          echo "FLEET_LOCKED: slots full (2/2)" >&2
          exit 75
          ;;
      esac
      ;;
  esac
done
exec '{}' "$@"
"#,
            real_ssh.display()
        ),
    );
    let failover = p.ok(&[
        "run",
        "--sync",
        src.to_str().unwrap(),
        "--isolated",
        "--",
        "cat file.txt",
    ]);
    assert_eq!(failover["host"], "w2");
    assert_eq!(failover["tail"], "hello");
    let w1_work = p.worker().join("fleet-work");
    let leftovers: Vec<_> = fs::read_dir(&w1_work)
        .into_iter()
        .flatten()
        .flatten()
        .collect();
    assert!(
        leftovers.is_empty(),
        "expected orphaned isolated copy on w1 to be cleaned up, found: {leftovers:?}"
    );
}

#[test]
fn warm_base_mirror_accelerates_isolated_git_sync_and_gc_reclaims_it() {
    let p = Pool::new();
    let repo = p.root().join("bigrepo");
    fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let result = p.cmd("git").current_dir(&repo).args(args).output().unwrap();
        assert!(result.status.success(), "{args:?}: {result:?}");
        String::from_utf8(result.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-q"]);
    for i in 0..260 {
        fs::write(repo.join(format!("f{i:03}.txt")), format!("base-{i}\n")).unwrap();
    }
    fs::write(repo.join("same_mtime.txt"), "AAAA\n").unwrap();
    fs::write(repo.join("to_delete.txt"), "gone\n").unwrap();
    fs::write(repo.join("to_symlink.txt"), "regular\n").unwrap();
    fs::write(repo.join("dirty_at_seed.txt"), "committed-v1\n").unwrap();
    fs::create_dir(repo.join("sub")).unwrap();
    fs::write(repo.join("sub/nested.txt"), "nested\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "initial"]);
    fs::write(repo.join(".env"), "SECRET=1\n").unwrap();
    // Dirty one tracked file before the cold seed so it is omitted from the base mirror.
    fs::write(repo.join("dirty_at_seed.txt"), "dirty-seed\n").unwrap();

    let count_log = p.root().join("rsync-files.log");
    let spy_rsync = p.root().join("spy-rsync");
    executable(
        &spy_rsync,
        &format!(
            r#"#!/bin/sh
set -eu
if [ "${{1:-}}" = "--version" ]; then
  exec rsync --version
fi
for arg in "$@"; do
  if [ "$arg" = "--files-from=-" ]; then
    tmp=$(mktemp)
    cat > "$tmp"
    cnt=$(tr -cd '\0' < "$tmp" | wc -c | tr -d ' ')
    echo "$cnt" >> '{}'
    rsync "$@" < "$tmp"
    rc=$?
    rm -f "$tmp"
    exit $rc
  fi
done
exec rsync "$@"
"#,
            count_log.display()
        ),
    );
    let sync = || p.isolated_sync(&repo, "w1:~/fleet-work/bigrepo", &spy_rsync);

    // 1. Cold seed sync transfers all 265 files and seeds the base mirror.
    let cold = sync();
    assert!(cold.get("base_hit").is_none(), "{cold}");
    let cold_dir = PathBuf::from(cold["remote"].as_str().unwrap());
    assert_eq!(
        fs::read_to_string(cold_dir.join("dirty_at_seed.txt")).unwrap(),
        "dirty-seed\n"
    );
    assert!(!cold_dir.join(".env").exists());
    let bases_dir = p.state().join("sync/bases");
    assert!(bases_dir.is_dir(), "expected base mirror to be seeded");

    // 2. Apply tricky edits: revert omitted file, same-size+same-mtime edit, delete + empty dir,
    // regular->symlink typechange, and new untracked file.
    git(&["checkout", "--", "dirty_at_seed.txt"]);
    let same_path = repo.join("same_mtime.txt");
    let orig_mtime = fs::metadata(&same_path).unwrap().modified().unwrap();
    fs::write(&same_path, "ZZZZ\n").unwrap();
    fs::File::options()
        .write(true)
        .open(&same_path)
        .unwrap()
        .set_modified(orig_mtime)
        .unwrap();
    fs::remove_file(repo.join("to_delete.txt")).unwrap();
    fs::remove_file(repo.join("sub/nested.txt")).unwrap();
    fs::remove_file(repo.join("to_symlink.txt")).unwrap();
    symlink("f000.txt", repo.join("to_symlink.txt")).unwrap();
    fs::write(repo.join("brand_new.txt"), "untracked\n").unwrap();

    let warm = sync();
    assert_eq!(warm["base_hit"], true, "{warm}");
    let warm_dir = PathBuf::from(warm["remote"].as_str().unwrap());
    assert_eq!(
        fs::read_to_string(warm_dir.join("dirty_at_seed.txt")).unwrap(),
        "committed-v1\n"
    );
    assert_eq!(
        fs::read_to_string(warm_dir.join("same_mtime.txt")).unwrap(),
        "ZZZZ\n"
    );
    assert!(!warm_dir.join("to_delete.txt").exists());
    assert!(!warm_dir.join("sub").exists());
    assert_eq!(
        fs::read_link(warm_dir.join("to_symlink.txt")).unwrap(),
        PathBuf::from("f000.txt")
    );
    assert_eq!(
        fs::read_to_string(warm_dir.join("brand_new.txt")).unwrap(),
        "untracked\n"
    );
    assert_eq!(
        fs::read_to_string(warm_dir.join("f123.txt")).unwrap(),
        "base-123\n"
    );
    assert!(!warm_dir.join(".env").exists());

    let counts: Vec<usize> = fs::read_to_string(&count_log)
        .unwrap()
        .lines()
        .map(|s| s.trim().parse().unwrap())
        .collect();
    assert_eq!(counts.len(), 2, "{counts:?}");
    assert!(
        counts[0] >= 265,
        "cold sync should transfer all files: {counts:?}"
    );
    assert!(
        counts[1] <= 6,
        "warm delta sync should transfer only changed files: {counts:?}"
    );

    // 3. Clean repo at same commit with clean base should skip rsync completely (0 files).
    git(&["checkout", "--", "."]);
    fs::remove_file(repo.join("brand_new.txt")).unwrap();
    // Re-seed clean base by clearing dirty state and making a fresh commit + cold/clean check.
    fs::remove_dir_all(&bases_dir).unwrap();
    let _reseed = sync();
    let before_zero = fs::read_to_string(&count_log).unwrap().lines().count();
    let zero = sync();
    assert_eq!(zero["base_hit"], true, "{zero}");
    assert!(
        zero["stats"]
            .as_str()
            .unwrap()
            .contains("0 files transferred"),
        "{zero}"
    );
    let after_zero = fs::read_to_string(&count_log).unwrap().lines().count();
    assert_eq!(before_zero, after_zero, "0-delta warm hit must skip rsync");

    // 4. `fleet gc --older-than 0 --apply` reclaims the base mirror.
    let gc = p.ok(&["gc", "w1", "--older-than", "0", "--apply"]);
    assert!(gc["hosts"][0]["freed_mb"].as_f64().unwrap() > 0.0, "{gc}");
    let remaining_bases: Vec<_> = fs::read_dir(&bases_dir)
        .into_iter()
        .flatten()
        .flatten()
        .collect();
    assert!(
        remaining_bases.is_empty(),
        "gc must reclaim stale bases: {remaining_bases:?}"
    );
}

struct SyncRepo {
    pool: Pool,
    repo: PathBuf,
    rsync: PathBuf,
}

impl SyncRepo {
    fn new() -> Self {
        let pool = Pool::new();
        let repo = pool.root().join("repo");
        let rsync = pool.root().join("rsync");
        executable(&rsync, "#!/bin/sh\nexec rsync \"$@\"\n");
        let fixture = Self { pool, repo, rsync };
        fs::create_dir(&fixture.repo).unwrap();
        fixture.git(&["init", "-q"]);
        // Stay eligible for a mirror even with just one selected directory.
        for i in 0..256 {
            fs::write(fixture.repo.join(format!("root{i}")), "root").unwrap();
        }
        for dir in ["one", "two"] {
            fs::create_dir(fixture.repo.join(dir)).unwrap();
            fs::write(fixture.repo.join(dir).join("active"), dir).unwrap();
        }
        fixture.git(&["add", "."]);
        fixture.git(&["commit", "-qm", "initial"]);
        fixture
    }

    fn git(&self, args: &[&str]) -> Vec<u8> {
        let out = self
            .pool
            .cmd("git")
            .current_dir(&self.repo)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        out.stdout
    }

    fn sync(&self, expected: &[&str]) -> bool {
        assert!(self.git(&["status", "--porcelain"]).is_empty());
        let result = self
            .pool
            .isolated_sync(&self.repo, "w1:~/fleet-work/repo", &self.rsync);
        let remote = Path::new(result["remote"].as_str().unwrap());
        for dir in ["one", "two"] {
            let path = Path::new(dir).join("active");
            assert_eq!(self.repo.join(&path).is_file(), expected.contains(&dir));
            assert_eq!(
                fs::read(remote.join(&path)).ok(),
                fs::read(self.repo.join(&path)).ok(),
                "{dir}: {result}"
            );
        }
        assert!(remote.join("root255").is_file());
        result["base_hit"] == true
    }
}

#[test]
fn isolated_sync_builds_a_base_for_a_tree_with_many_untracked_files() {
    let r = SyncRepo::new();
    // A delta larger than half of the project never uses a base.
    fs::create_dir(r.repo.join("more")).unwrap();
    for i in 0..500 {
        fs::write(r.repo.join("more").join(format!("t{i}")), "tracked").unwrap();
    }
    r.git(&["add", "."]);
    r.git(&["commit", "-qm", "more"]);
    fs::create_dir(r.repo.join("scratch")).unwrap();
    for i in 0..300 {
        fs::write(r.repo.join("scratch").join(format!("f{i}")), "tmp").unwrap();
    }
    let sync = || {
        let result = r
            .pool
            .isolated_sync(&r.repo, "w1:~/fleet-work/repo", &r.rsync);
        let remote = Path::new(result["remote"].as_str().unwrap()).to_owned();
        assert!(remote.join("root255").is_file());
        assert_eq!(fs::read(remote.join("scratch/f299")).unwrap(), b"tmp");
        result["base_hit"] == true
    };
    assert!(!sync());
    assert!(sync(), "the second copy must start from the base");
}

#[test]
fn logs_until_stops_at_the_first_matching_line() {
    let p = Pool::new();
    let id = p.launch("echo booting; echo ready on 8080; sleep 30");
    let started = std::time::Instant::now();
    let found = p.raw(
        &[
            "logs",
            "w1",
            &id,
            "--until",
            "ready on [0-9]+",
            "--timeout",
            "20",
        ],
        0,
    );
    assert_eq!(found.stdout, b"ready on 8080\n");
    assert!(started.elapsed() < std::time::Duration::from_secs(15));
    p.raw(
        &[
            "logs",
            "w1",
            &id,
            "--until",
            "never printed",
            "--timeout",
            "2",
        ],
        124,
    );
    p.ok(&["kill", "w1", &id]);
    let done = p.launch("echo only this");
    p.ok(&["wait", "w1", &done]);
    p.raw(&["logs", "w1", &done, "--until", "never printed"], 1);
    assert_eq!(
        p.raw(&["logs", "w1", &done, "--until", "only"], 0).stdout,
        b"only this\n"
    );
}

#[test]
fn logs_until_uses_the_whole_time_limit_while_the_job_prints() {
    let p = Pool::new();
    p.start();
    p.ok(&["daemon", "start"]);
    p.online();
    let id = p.launch("while sleep 0.05; do echo tick; done");
    let started = Instant::now();
    let logs = ["logs", "w1", &id, "--until", "never printed"];
    p.raw(&[&logs[..], &["--timeout", "3"]].concat(), 124);
    assert!(started.elapsed() >= Duration::from_secs(3), "{started:?}");
    p.ok(&["kill", "w1", &id]);
}

#[test]
fn isolated_sync_matches_sparse_and_full_checkouts_at_the_same_commit() {
    let r = SyncRepo::new();
    r.git(&["sparse-checkout", "init", "--cone"]);
    r.git(&["sparse-checkout", "set", "one"]);
    r.sync(&["one"]);
    r.git(&["sparse-checkout", "set", "two"]);
    r.sync(&["two"]);
    r.git(&["sparse-checkout", "disable"]);
    r.sync(&["one", "two"]);
    assert!(
        r.sync(&["one", "two"]),
        "full checkout should reuse the base"
    );
    r.git(&["sparse-checkout", "init", "--cone"]);
    r.git(&["sparse-checkout", "set", "one"]);
    r.sync(&["one"]);
    r.git(&["sparse-checkout", "disable"]);
    assert!(
        r.sync(&["one", "two"]),
        "sparse sync must preserve the full base"
    );
}

#[test]
fn isolated_sync_does_not_cache_edits_made_during_transfer() {
    let r = SyncRepo::new();
    executable(
        &r.rsync,
        r#"#!/bin/sh
set -eu
if [ "$1" != "--version" ] && [ ! -e "$HOME/edited" ]; then
    echo temporary > "$HOME/repo/one/active"
    touch "$HOME/edited"
fi
exec rsync "$@"
"#,
    );
    let all = &["one", "two"];
    assert!(!r.sync(all));
    assert_eq!(
        fs::read_to_string(r.repo.join("one/active")).unwrap(),
        "temporary\n"
    );
    r.git(&["restore", "one/active"]);
    assert!(!r.sync(all), "a racing edit must prevent seeding");
    assert!(r.sync(all), "stable sync should still seed the cache");
}

#[test]
fn isolated_sync_copies_assume_unchanged_files_from_disk() {
    let r = SyncRepo::new();
    let all = &["one", "two"];
    assert!(!r.sync(all));
    r.git(&["update-index", "--assume-unchanged", "one/active"]);
    fs::write(r.repo.join("one/active"), "local edit").unwrap();
    assert!(!r.sync(all));
}

#[test]
fn base_apply_rejects_a_generation_removed_after_the_initial_check() {
    let p = Pool::new();
    let source = p.state().join("sync/bases/base-a/g-1");
    fs::create_dir_all(&source).unwrap();
    fs::write(source.join("tracked"), "important").unwrap();
    fs::write(p.state().join("sync/bases/base-a.meta"), "DIR=g-1\n").unwrap();
    let dest = p.worker().join("dest");
    fs::create_dir(&dest).unwrap();
    // Simulate GC after the directory check, before copying any file.
    let script = format!(
        "mkdir() {{ command mkdir \"$@\" && mv \"$SRC\" \"$HOME/expired\"; }}\n{}",
        include_str!("../src/worker/base_apply.sh")
    );
    let out = p
        .cmd("sh")
        .env("HOME", p.worker())
        .env("RDIR", &dest)
        .env("BKEY", "base-a")
        .env("BGEN", "g-1")
        .args(["-c", &script])
        .output()
        .unwrap();
    assert!(p.worker().join("expired/tracked").is_file(), "{out:?}");
    assert!(!out.status.success(), "{out:?}");
    assert!(dest.is_dir(), "full rsync needs the prepared directory");
}

#[test]
fn directory_inline_base_apply_recovers_from_retired_generation_and_respects_omit_cap() {
    let p = Pool::new();
    let commit = "0123456789abcdef0123456789abcdef01234567";
    let source = p.state().join("sync/bases/base-a/g-1");
    fs::create_dir_all(&source).unwrap();
    fs::write(source.join("tracked"), "important").unwrap();
    let meta = p.state().join("sync/bases/base-a.meta");
    fs::write(&meta, format!("DIR=g-1\nCOMMIT={commit}\n")).unwrap();

    // Part A: If GC retires the generation while cp is running, directory.sh cleans up its
    // temporary copy, drains stdin, and leaves an empty RDIR ready for a full rsync.
    let dest = p.worker().join("fleet-work/race-010203-abcd");
    let script = format!(
        "cp() {{ command cp \"$@\" || return $?; [ ! -d \"$src\" ] || mv \"$src\" \"$HOME/expired\"; }}\n{}",
        include_str!("../src/worker/directory.sh")
    );
    let mut child = p
        .cmd("sh")
        .env("HOME", p.worker())
        .env("RDIR", &dest)
        .env("ISOLATED", "1")
        .env("DRY", "0")
        .env("CACHE", "0")
        .env("MKEY", "")
        .env("BKEY", "base-a")
        .env("BCOMMIT", commit)
        .env("BMAX_OMITS", "10")
        .args(["-c", &script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"gone.txt\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(p.worker().join("expired/tracked").is_file(), "{stdout}");
    assert!(
        stdout.contains(&format!("FLEET_RDIR={}", dest.display())),
        "{stdout}"
    );
    assert!(!stdout.contains("FLEET_BASE_APPLIED="), "{stdout}");
    assert!(!stdout.contains("FLEET_BASE_DIR="), "{stdout}");
    assert!(dest.is_dir(), "full rsync needs the prepared directory");
    assert!(
        fs::read_dir(&dest).unwrap().next().is_none(),
        "prepared directory must stay empty after inline apply failure"
    );
    let leftovers: Vec<_> = fs::read_dir(dest.parent().unwrap())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".base."))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");

    // Part B: When OMIT entries exceed BMAX_OMITS, directory.sh skips inline apply and returns
    // the full metadata so the client can check exact overlap before falling back to base_apply.
    fs::rename(p.worker().join("expired"), &source).unwrap();
    fs::write(
        &meta,
        format!("DIR=g-1\nCOMMIT={commit}\nOMIT=a.txt\nOMIT=b.txt\n"),
    )
    .unwrap();
    let dest2 = p.worker().join("fleet-work/omits-010203-abcd");
    let mut child = p
        .cmd("sh")
        .env("HOME", p.worker())
        .env("RDIR", &dest2)
        .env("ISOLATED", "1")
        .env("DRY", "0")
        .env("CACHE", "0")
        .env("MKEY", "")
        .env("BKEY", "base-a")
        .env("BCOMMIT", commit)
        .env("BMAX_OMITS", "1")
        .args(["-c", include_str!("../src/worker/directory.sh")])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"gone.txt\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("FLEET_BASE_DIR=g-1"), "{stdout}");
    assert!(
        stdout.contains(&format!("FLEET_BASE_COMMIT={commit}")),
        "{stdout}"
    );
    assert!(stdout.contains("FLEET_BASE_OMIT=a.txt"), "{stdout}");
    assert!(stdout.contains("FLEET_BASE_OMIT=b.txt"), "{stdout}");
    assert!(!stdout.contains("FLEET_BASE_APPLIED="), "{stdout}");
    assert!(dest2.is_dir() && fs::read_dir(&dest2).unwrap().next().is_none());
}

#[test]
fn warm_isolated_git_sync_applies_same_commit_base_in_one_ssh_round_trip() {
    let p = Pool::new();
    let repo = p.root().join("fastrepo");
    fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let out = p.cmd("git").current_dir(&repo).args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-q"]);
    for i in 0..260 {
        fs::write(repo.join(format!("f{i:03}.txt")), format!("v1-{i}\n")).unwrap();
    }
    fs::write(repo.join(".gitignore"), "ignored.txt\n").unwrap();
    fs::write(repo.join("edit.txt"), "before\n").unwrap();
    fs::write(repo.join("drop.txt"), "remove-me\n").unwrap();
    fs::write(repo.join("replace_unstaged.txt"), "regular-1\n").unwrap();
    fs::write(repo.join("replace_staged.txt"), "regular-2\n").unwrap();
    fs::write(repo.join("uncached.txt"), "tracked-first\n").unwrap();
    fs::create_dir(repo.join("nested")).unwrap();
    fs::write(repo.join("nested/leaf.txt"), "leaf\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "initial"]);
    fs::write(repo.join(".env"), "SECRET=1\n").unwrap();
    fs::write(repo.join("ignored.txt"), "skip-me\n").unwrap();

    let ssh_log = p.root().join("ssh-calls.log");
    let spy_ssh = p.root().join("spy-ssh");
    executable(
        &spy_ssh,
        &format!(
            r#"#!/bin/sh
set -eu
case "$*" in
  *"rsync --server"*) echo rsync >> '{}' ;;
  *) echo ssh >> '{}' ;;
esac
exec '{}' "$@"
"#,
            ssh_log.display(),
            ssh_log.display(),
            p.root().join("ssh").display(),
        ),
    );
    let rsync = p.root().join("rsync");
    executable(&rsync, "#!/bin/sh\nexec rsync \"$@\"\n");

    let run_sync = |extra_args: &[&str]| -> (Value, Vec<String>) {
        let _ = fs::remove_file(&ssh_log);
        let mut args = vec![
            "--json",
            "sync",
            repo.to_str().unwrap(),
            "w1:~/fleet-work/fastrepo",
            "--isolated",
        ];
        args.extend_from_slice(extra_args);
        let out = p
            .cmd(CLI)
            .env("FLEET_SSH", &spy_ssh)
            .env("FLEET_RSYNC", &rsync)
            .args(&args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
        let calls: Vec<String> = fs::read_to_string(&ssh_log)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect();
        (reply, calls)
    };

    // 1. Cold isolated git sync: prepare + rsync + base_seed.
    let (cold, cold_calls) = run_sync(&["--git"]);
    assert!(cold.get("base_hit").is_none(), "{cold}");
    assert!(cold.get("base_applied_in_prepare").is_none(), "{cold}");
    assert_eq!(cold_calls, vec!["ssh", "rsync", "ssh"], "{cold_calls:?}");

    // 2. Clean warm hit at the same commit: single SSH call, no base_apply, no rsync.
    let (clean, clean_calls) = run_sync(&["--git"]);
    assert_eq!(clean["base_hit"], true, "{clean}");
    assert_eq!(clean["base_applied_in_prepare"], true, "{clean}");
    assert!(
        clean["stats"]
            .as_str()
            .unwrap()
            .contains("0 files transferred"),
        "{clean}"
    );
    assert_eq!(clean_calls, vec!["ssh"], "{clean_calls:?}");
    let clean_dir = PathBuf::from(clean["remote"].as_str().unwrap());
    assert_eq!(
        fs::read_to_string(clean_dir.join("edit.txt")).unwrap(),
        "before\n"
    );
    assert!(!clean_dir.join(".env").exists());
    assert!(!clean_dir.join("ignored.txt").exists());

    // 3. Dirty warm hit at the same commit: inline base apply + delta rsync only.
    fs::write(repo.join("edit.txt"), "after\n").unwrap();
    fs::remove_file(repo.join("drop.txt")).unwrap();
    fs::remove_file(repo.join("nested/leaf.txt")).unwrap();
    fs::remove_file(repo.join("replace_unstaged.txt")).unwrap();
    symlink("f000.txt", repo.join("replace_unstaged.txt")).unwrap();
    git(&["rm", "-q", "replace_staged.txt"]);
    symlink("f001.txt", repo.join("replace_staged.txt")).unwrap();
    fs::write(repo.join(".gitignore"), "ignored.txt\nuncached.txt\n").unwrap();
    git(&["rm", "-q", "--cached", "uncached.txt"]);
    fs::write(repo.join("brand_new.txt"), "fresh\n").unwrap();

    let (dirty, dirty_calls) = run_sync(&["--git"]);
    assert_eq!(dirty["base_hit"], true, "{dirty}");
    assert_eq!(dirty["base_applied_in_prepare"], true, "{dirty}");
    assert_eq!(dirty_calls, vec!["ssh", "rsync"], "{dirty_calls:?}");
    let dirty_dir = PathBuf::from(dirty["remote"].as_str().unwrap());
    assert_eq!(
        fs::read_to_string(dirty_dir.join("edit.txt")).unwrap(),
        "after\n"
    );
    assert!(!dirty_dir.join("drop.txt").exists());
    assert!(!dirty_dir.join("nested").exists());
    assert_eq!(
        fs::read_link(dirty_dir.join("replace_unstaged.txt")).unwrap(),
        PathBuf::from("f000.txt")
    );
    assert_eq!(
        fs::read_link(dirty_dir.join("replace_staged.txt")).unwrap(),
        PathBuf::from("f001.txt")
    );
    assert!(!dirty_dir.join("uncached.txt").exists());
    assert_eq!(
        fs::read_to_string(dirty_dir.join("brand_new.txt")).unwrap(),
        "fresh\n"
    );
    assert_eq!(
        fs::read_to_string(dirty_dir.join("f123.txt")).unwrap(),
        "v1-123\n"
    );
    assert!(!dirty_dir.join(".env").exists());
    assert!(!dirty_dir.join("ignored.txt").exists());

    // 4. Moved commit (< refresh threshold) falls back cleanly to prepare + base_apply + rsync.
    git(&[
        "add",
        "-A",
        "--",
        "edit.txt",
        "drop.txt",
        "nested",
        "replace_unstaged.txt",
        "replace_staged.txt",
        ".gitignore",
        "brand_new.txt",
    ]);
    git(&["commit", "-qm", "second"]);
    let (moved, moved_calls) = run_sync(&["--git"]);
    assert_eq!(moved["base_hit"], true, "{moved}");
    assert!(moved.get("base_applied_in_prepare").is_none(), "{moved}");
    assert_eq!(moved_calls, vec!["ssh", "ssh", "rsync"], "{moved_calls:?}");
    let moved_dir = PathBuf::from(moved["remote"].as_str().unwrap());
    assert_eq!(
        fs::read_to_string(moved_dir.join("edit.txt")).unwrap(),
        "after\n"
    );
    assert!(!moved_dir.join("drop.txt").exists());
    assert!(!moved_dir.join("uncached.txt").exists());
    assert_eq!(
        fs::read_link(moved_dir.join("replace_staged.txt")).unwrap(),
        PathBuf::from("f001.txt")
    );

    // 5. --ref stays isolated from working-tree edits and does not use the warm base path.
    fs::write(repo.join("edit.txt"), "uncommitted\n").unwrap();
    let (by_ref, by_ref_calls) = run_sync(&["--ref", "HEAD"]);
    assert_eq!(by_ref["mode"], "ref", "{by_ref}");
    assert!(by_ref.get("base_hit").is_none(), "{by_ref}");
    assert!(by_ref.get("base_applied_in_prepare").is_none(), "{by_ref}");
    assert_eq!(by_ref_calls, vec!["ssh", "rsync"], "{by_ref_calls:?}");
    let ref_dir = PathBuf::from(by_ref["remote"].as_str().unwrap());
    assert_eq!(
        fs::read_to_string(ref_dir.join("edit.txt")).unwrap(),
        "after\n"
    );
    assert!(!ref_dir.join(".env").exists());
    assert!(!ref_dir.join("ignored.txt").exists());
}

#[test]
fn base_scripts_preserve_existing_temp_directory_when_mkdir_fails() {
    let p = Pool::new();
    let commit = "0123456789abcdef0123456789abcdef01234567";
    let source = p.state().join("sync/bases/base-a/g-1");
    fs::create_dir_all(&source).unwrap();
    fs::write(source.join("tracked"), "important").unwrap();
    fs::write(
        p.state().join("sync/bases/base-a.meta"),
        format!("DIR=g-1\nCOMMIT={commit}\n"),
    )
    .unwrap();

    // Part A: base_apply.sh must not delete a pre-existing $RDIR.base.$$ when mkdir fails.
    let dest = p.worker().join("fleet-work/existing-tmp-010203-abcd");
    fs::create_dir_all(&dest).unwrap();
    let sentinel = p.worker().join("sentinel-apply-path");
    let apply_script = format!(
        "mkdir \"$RDIR.base.$$\"\nprintf 'keep\\n' > \"$RDIR.base.$$/sentinel\"\nprintf '%s' \"$RDIR.base.$$/sentinel\" > '{}'\n{}",
        sentinel.display(),
        include_str!("../src/worker/base_apply.sh")
    );
    let out = p
        .cmd("sh")
        .env("HOME", p.worker())
        .env("RDIR", &dest)
        .env("BKEY", "base-a")
        .env("BGEN", "g-1")
        .args(["-c", &apply_script])
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    let apply_sentinel = PathBuf::from(fs::read_to_string(&sentinel).unwrap());
    assert_eq!(fs::read_to_string(&apply_sentinel).unwrap(), "keep\n");
    assert!(dest.is_dir());

    // Part B: directory.sh inline base apply must not delete a pre-existing $RDIR.base.$$ either.
    let dest2 = p.worker().join("fleet-work/existing-dir-010203-abcd");
    let sentinel2 = p.worker().join("sentinel-dir-path");
    let dir_script = format!(
        "mkdir -p \"${{RDIR%/*}}\"\nmkdir \"$RDIR.base.$$\"\nprintf 'keep\\n' > \"$RDIR.base.$$/sentinel\"\nprintf '%s' \"$RDIR.base.$$/sentinel\" > '{}'\n{}",
        sentinel2.display(),
        include_str!("../src/worker/directory.sh")
    );
    let mut child = p
        .cmd("sh")
        .env("HOME", p.worker())
        .env("RDIR", &dest2)
        .env("ISOLATED", "1")
        .env("DRY", "0")
        .env("CACHE", "0")
        .env("MKEY", "")
        .env("BKEY", "base-a")
        .env("BCOMMIT", commit)
        .env("BMAX_OMITS", "10")
        .args(["-c", &dir_script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"gone.txt\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(!stdout.contains("FLEET_BASE_APPLIED="), "{stdout}");
    assert!(!stdout.contains("FLEET_BASE_DIR="), "{stdout}");
    assert!(dest2.is_dir() && fs::read_dir(&dest2).unwrap().next().is_none());
    let dir_sentinel = PathBuf::from(fs::read_to_string(&sentinel2).unwrap());
    assert_eq!(fs::read_to_string(&dir_sentinel).unwrap(), "keep\n");
}

/// On macOS the installed agent copies a base with a few calls. `cp` stays for every other case.
#[test]
fn base_scripts_clone_with_the_agent_and_fall_back_to_cp() {
    let mac = cfg!(target_os = "macos");
    let real = format!("#!/bin/sh\necho \"$1\" >> \"$HOME/agent.log\"\nexec '{AGENT}' \"$@\"\n");
    let log = "#!/bin/sh\necho \"$1\" >> \"$HOME/agent.log\"\n";
    let agents = [
        ("none", String::new(), 1),
        ("current", real, usize::from(!mac)),
        // Agents before this command print the usage and return 1.
        ("old", format!("{log}echo Usage >&2\nexit 1\n"), 1),
        ("reads input", format!("{log}cat >/dev/null\nexit 1\n"), 1),
        (
            "killed halfway",
            format!(
                "{log}mkdir -p \"$3/sub\"; echo bad > \"$3/sub/extra\"; echo bad > \"$3/kept\"\nkill -9 $$\n"
            ),
            1,
        ),
        (
            "killed without a directory",
            format!("{log}rmdir \"$3\"\nkill -9 $$\n"),
            1,
        ),
    ];
    for (name, agent, copies) in agents {
        let p = Pool::new();
        let home = p.worker();
        fs::create_dir_all(&home).unwrap();
        executable(
            &p.root().join("bin/cp"),
            "#!/bin/sh\necho \"$*\" >> \"$HOME/cp.log\"\nexec /bin/cp \"$@\"\n",
        );
        if !agent.is_empty() {
            let bin = home.join(".local/share/fleet/agent");
            fs::create_dir_all(&bin).unwrap();
            executable(&bin.join("fleet-agent"), &agent);
        }
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let bases = p.state().join("sync/bases");
        let source = bases.join("base-a/g-1");
        fs::create_dir_all(source.join("sub/deep")).unwrap();
        for file in ["kept", "gone", "sub/deep/kept", "sub/gone"] {
            fs::write(source.join(file), file).unwrap();
        }
        symlink("kept", source.join("link")).unwrap();
        let meta = bases.join("base-a.meta");
        fs::write(&meta, format!("DIR=g-1\nCOMMIT={commit}\n")).unwrap();
        let run = |script: &str, dest: &Path, extra: &[(&str, &str)], input: &str| {
            let mut child = p
                .cmd("sh")
                .env("HOME", &home)
                .env("RDIR", dest)
                .env("BKEY", "base-a")
                .env("BCOMMIT", commit)
                .envs(extra.iter().copied())
                .args(["-c", script])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let mut stdin = child.stdin.take().unwrap();
            stdin.write_all(input.as_bytes()).unwrap();
            drop(stdin);
            let out = child.wait_with_output().unwrap();
            assert!(out.status.success(), "{name}: {out:?}");
            String::from_utf8(out.stdout).unwrap()
        };
        let check = |dir: &Path| {
            let list = p
                .cmd("sh")
                .current_dir(dir)
                .args(["-c", "find . | LC_ALL=C sort"])
                .output()
                .unwrap();
            assert_eq!(
                String::from_utf8(list.stdout).unwrap(),
                ".\n./kept\n./link\n./sub\n./sub/deep\n./sub/deep/kept\n",
                "{name}: {}",
                dir.display()
            );
            assert_eq!(fs::read(dir.join("kept")).unwrap(), b"kept", "{name}");
            let parent = fs::read_dir(dir.parent().unwrap()).unwrap().flatten();
            let left: Vec<_> = parent
                .map(|e| e.file_name().into_string().unwrap())
                .filter(|s| s.contains(".base.") || s.starts_with('.'))
                .collect();
            assert!(left.is_empty(), "{name}: {left:?}");
        };
        let work = home.join("fleet-work");
        let inline = [
            ("ISOLATED", "1"),
            ("DRY", "0"),
            ("CACHE", "0"),
            ("MKEY", ""),
            ("BMAX_OMITS", "10"),
        ];
        let first = work.join("first-010203-abcd");
        let script = include_str!("../src/worker/directory.sh");
        let out = run(script, &first, &inline, "gone\nsub/gone\n");
        assert!(out.contains("FLEET_BASE_APPLIED=1"), "{name}: {out}");
        check(&first);

        let second = work.join("second-010203-abcd");
        fs::create_dir(&second).unwrap();
        let script = include_str!("../src/worker/base_apply.sh");
        run(script, &second, &[("BGEN", "g-1")], "gone\nsub/gone\n/\n");
        check(&second);

        fs::write(second.join("gone"), "").unwrap();
        let script = include_str!("../src/worker/base_seed.sh");
        run(script, &second, &[("BGEN", "g-2")], "S\tgone\n/\n");
        check(&bases.join("base-a/g-2"));
        assert!(second.join("gone").is_file(), "{name}");

        let lines =
            |file: &str| fs::read_to_string(home.join(file)).map_or(0, |text| text.lines().count());
        assert_eq!(lines("cp.log"), 3 * copies, "{name}");
        // Linux workers never start the agent for this.
        let calls = if mac && !agent.is_empty() { 3 } else { 0 };
        assert_eq!(lines("agent.log"), calls, "{name}");
    }
}

/// The agent can return success after cleanup has removed a part of the base.
#[cfg(target_os = "macos")]
#[test]
fn base_scripts_refuse_a_clone_of_a_retired_generation() {
    let commit = "0123456789abcdef0123456789abcdef01234567";
    // `fleet gc` removes the metadata first. A new base replaces them before it removes old ones.
    for retire in [
        "rm \"$2/../../base-a.meta\"; rm -r \"$2/sub\"",
        "echo DIR=g-2 > \"$2/../../base-a.meta\"; rm -r \"$2/sub\"",
        "rm -r \"$2\"",
    ] {
        let p = Pool::new();
        let home = p.worker();
        let bin = home.join(".local/share/fleet/agent");
        fs::create_dir_all(&bin).unwrap();
        let agent = format!("#!/bin/sh\n{retire}\nmkdir -p \"$3\"\nexit 0\n");
        executable(&bin.join("fleet-agent"), &agent);
        let bases = p.state().join("sync/bases");
        let reset = || {
            fs::create_dir_all(bases.join("base-a/g-1/sub")).unwrap();
            fs::write(bases.join("base-a/g-1/sub/file"), "x").unwrap();
            let meta = format!("DIR=g-1\nCOMMIT={commit}\n");
            fs::write(bases.join("base-a.meta"), meta).unwrap();
        };
        let dest = home.join("fleet-work/x-010203-abcd");
        let run = |script: &str| {
            p.cmd("sh")
                .env("HOME", &home)
                .env("RDIR", &dest)
                .env("BKEY", "base-a")
                .env("BGEN", "g-1")
                .env("BCOMMIT", commit)
                .env("BMAX_OMITS", "10")
                .env("ISOLATED", "1")
                .env("DRY", "0")
                .env("CACHE", "0")
                .env("MKEY", "")
                .args(["-c", script])
                .stdin(Stdio::null())
                .output()
                .unwrap()
        };
        let empty = || {
            let left: Vec<_> = fs::read_dir(dest.parent().unwrap())
                .unwrap()
                .flatten()
                .map(|e| e.path())
                .collect();
            assert_eq!(left, [dest.as_path()], "{retire}");
            assert_eq!(fs::read_dir(&dest).unwrap().count(), 0, "{retire}");
        };
        reset();
        let out = run(include_str!("../src/worker/directory.sh"));
        assert!(out.status.success(), "{retire}: {out:?}");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(!text.contains("FLEET_BASE"), "{retire}: {text}");
        empty();
        reset();
        let out = run(include_str!("../src/worker/base_apply.sh"));
        assert!(!out.status.success(), "{retire}: {out:?}");
        empty();
    }
}

#[test]
fn warm_isolated_git_sync_detects_local_edits_made_before_directory_prepare() {
    let p = Pool::new();
    let repo = p.root().join("racerepo");
    fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let out = p.cmd("git").current_dir(&repo).args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-q"]);
    for i in 0..260 {
        fs::write(repo.join(format!("f{i:03}.txt")), format!("v1-{i}\n")).unwrap();
    }
    git(&["add", "."]);
    git(&["commit", "-qm", "initial"]);

    let ssh_log = p.root().join("race-ssh.log");
    let trigger_edit = p.root().join("trigger-edit");
    let trigger_delete = p.root().join("trigger-delete");
    let trigger_commit = p.root().join("trigger-commit");
    let spy_ssh = p.root().join("race-ssh");
    executable(
        &spy_ssh,
        &format!(
            r#"#!/bin/sh
set -eu
case "$*" in
  *"rsync --server"*) echo rsync >> '{}' ;;
  *)
    if [ -f '{}' ]; then
      rm -f '{}'
      printf 'edited-before-directory\n' > '{}/f010.txt'
    elif [ -f '{}' ]; then
      rm -f '{}'
      rm -f '{}/f011.txt'
    elif [ -f '{}' ]; then
      rm -f '{}'
      printf 'committed-during-ssh\n' > '{}/f012.txt'
      printf 'new-in-commit\n' > '{}/added_in_commit.txt'
      rm -f '{}/f013.txt'
      git -C '{}' add -A -- f012.txt added_in_commit.txt f013.txt
      git -C '{}' commit -qm 'during-ssh'
    fi
    echo ssh >> '{}'
    ;;
esac
exec '{}' "$@"
"#,
            ssh_log.display(),
            trigger_edit.display(),
            trigger_edit.display(),
            repo.display(),
            trigger_delete.display(),
            trigger_delete.display(),
            repo.display(),
            trigger_commit.display(),
            trigger_commit.display(),
            repo.display(),
            repo.display(),
            repo.display(),
            repo.display(),
            repo.display(),
            ssh_log.display(),
            p.root().join("ssh").display(),
        ),
    );
    let rsync = p.root().join("rsync");
    executable(&rsync, "#!/bin/sh\nexec rsync \"$@\"\n");

    let run_sync = |expected_code: i32| -> (Value, Vec<String>) {
        let _ = fs::remove_file(&ssh_log);
        let out = p
            .cmd(CLI)
            .env("FLEET_SSH", &spy_ssh)
            .env("FLEET_RSYNC", &rsync)
            .args([
                "--json",
                "sync",
                repo.to_str().unwrap(),
                "w1:~/fleet-work/racerepo",
                "--git",
                "--isolated",
            ])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(expected_code), "{out:?}");
        let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
        let calls: Vec<String> = fs::read_to_string(&ssh_log)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect();
        (reply, calls)
    };
    let work_dir = p.worker().join("fleet-work");
    let list_work_dirs = || -> std::collections::BTreeSet<_> {
        fs::read_dir(&work_dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name())
            .collect()
    };

    // 1. Cold seed builds the base mirror on w1.
    let (cold, _) = run_sync(0);
    assert!(cold.get("base_hit").is_none(), "{cold}");

    // Keep an unrelated isolated copy on w1 to confirm retry cleanup never touches it.
    let other_job = work_dir.join("other-010203-beef");
    fs::create_dir(&other_job).unwrap();
    fs::write(other_job.join("keep"), "stay\n").unwrap();

    // 2. A clean tracked file edited after git status and before directory.sh must be delivered
    // without adding a second SSH base_apply round trip.
    fs::write(&trigger_edit, "").unwrap();
    let (edited, edit_calls) = run_sync(0);
    assert_eq!(edited["base_hit"], true, "{edited}");
    assert_eq!(edited["base_applied_in_prepare"], true, "{edited}");
    assert_eq!(edited["dirty"], true, "{edited}");
    assert_eq!(edit_calls, vec!["ssh", "rsync"], "{edit_calls:?}");
    let edited_dir = PathBuf::from(edited["remote"].as_str().unwrap());
    assert_eq!(
        fs::read_to_string(edited_dir.join("f010.txt")).unwrap(),
        "edited-before-directory\n"
    );
    assert_eq!(
        fs::read_to_string(edited_dir.join("f000.txt")).unwrap(),
        "v1-0\n"
    );

    // 3. A clean tracked file deleted before directory.sh triggers one clean retry without
    // inline base, removing the stale first directory and succeeding without losing a queue slot.
    git(&["checkout", "--", "f010.txt"]);
    let before_del = list_work_dirs();
    fs::write(&trigger_delete, "").unwrap();
    let (deleted, _) = run_sync(0);
    assert_eq!(deleted["base_hit"], true, "{deleted}");
    assert!(
        deleted.get("base_applied_in_prepare").is_none(),
        "{deleted}"
    );
    assert_eq!(deleted["dirty"], true, "{deleted}");
    let deleted_dir = PathBuf::from(deleted["remote"].as_str().unwrap());
    assert!(!deleted_dir.join("f011.txt").exists());
    assert_eq!(
        fs::read_to_string(deleted_dir.join("f010.txt")).unwrap(),
        "v1-10\n"
    );
    let after_del = list_work_dirs();
    let added_del: Vec<_> = after_del.difference(&before_del).cloned().collect();
    assert_eq!(
        added_del,
        vec![deleted_dir.file_name().unwrap().to_os_string()],
        "stale isolated copy from the first attempt must be cleaned up"
    );

    // 4. A commit made before directory.sh also retries once without inline base, using a fresh
    // snapshot and fresh isolated directory, and matches the new commit.
    git(&["checkout", "--", "f011.txt"]);
    let before_commit = list_work_dirs();
    fs::write(&trigger_commit, "").unwrap();
    let (committed, _) = run_sync(0);
    let head_after = git(&["rev-parse", "HEAD"]);
    assert_eq!(committed["commit"], head_after, "{committed}");
    assert_eq!(committed["dirty"], false, "{committed}");
    assert_eq!(committed["base_hit"], true, "{committed}");
    assert!(
        committed.get("base_applied_in_prepare").is_none(),
        "{committed}"
    );
    let committed_dir = PathBuf::from(committed["remote"].as_str().unwrap());
    assert_eq!(
        fs::read_to_string(committed_dir.join("f012.txt")).unwrap(),
        "committed-during-ssh\n"
    );
    assert_eq!(
        fs::read_to_string(committed_dir.join("added_in_commit.txt")).unwrap(),
        "new-in-commit\n"
    );
    assert!(!committed_dir.join("f013.txt").exists());
    let after_commit = list_work_dirs();
    let added_commit: Vec<_> = after_commit.difference(&before_commit).cloned().collect();
    assert_eq!(
        added_commit,
        vec![committed_dir.file_name().unwrap().to_os_string()],
        "stale isolated copy from the first attempt must be cleaned up"
    );
    assert_eq!(
        fs::read_to_string(other_job.join("keep")).unwrap(),
        "stay\n"
    );
}

#[test]
fn warm_isolated_git_sync_detects_commit_during_second_snapshot() {
    let p = Pool::new();
    let repo = p.root().join("p1repo");
    fs::create_dir(&repo).unwrap();
    let real_git = String::from_utf8(
        p.cmd("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_owned();
    assert!(!real_git.is_empty());

    let git = |args: &[&str]| {
        let out = p
            .cmd(&real_git)
            .current_dir(&repo)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-q"]);
    for i in 0..260 {
        fs::write(repo.join(format!("f{i:03}.txt")), format!("v1-{i}\n")).unwrap();
    }
    git(&["add", "."]);
    git(&["commit", "-qm", "initial"]);
    let head_x = git(&["rev-parse", "HEAD"]);

    let armed = p.root().join("p1-armed");
    let after_prepare = p.root().join("p1-after-prepare");
    let triggered = p.root().join("p1-triggered");
    executable(
        &p.root().join("bin/git"),
        &format!(
            r#"#!/bin/sh
set -eu
real_git='{}'
if [ -f '{}' ]; then
  case " $* " in
    *" status "*)
      rm -f '{}'
      "$real_git" -C '{}' add -- f010.txt g.txt
      "$real_git" -C '{}' commit -qm 'during-second-snapshot'
      : > '{}'
      exec "$real_git" "$@"
      ;;
  esac
fi
exec "$real_git" "$@"
"#,
            real_git,
            after_prepare.display(),
            after_prepare.display(),
            repo.display(),
            repo.display(),
            triggered.display(),
        ),
    );
    let spy_ssh = p.root().join("p1-ssh");
    executable(
        &spy_ssh,
        &format!(
            r#"#!/bin/sh
set -eu
if [ -f '{}' ]; then
  case "$*" in
    *"rsync --server"*) ;;
    *)
      rm -f '{}'
      : > '{}'
      ;;
  esac
fi
exec '{}' "$@"
"#,
            armed.display(),
            armed.display(),
            after_prepare.display(),
            p.root().join("ssh").display(),
        ),
    );
    let rsync = p.root().join("rsync");
    executable(&rsync, "#!/bin/sh\nexec rsync \"$@\"\n");

    let run_sync = || -> Value {
        let out = p
            .cmd(CLI)
            .env("FLEET_SSH", &spy_ssh)
            .env("FLEET_RSYNC", &rsync)
            .args([
                "--json",
                "sync",
                repo.to_str().unwrap(),
                "w1:~/fleet-work/p1repo",
                "--git",
                "--isolated",
            ])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    };

    // 1. Cold seed builds the base at commit X.
    let cold = run_sync();
    assert!(cold.get("base_hit").is_none(), "{cold}");

    // 2. Edit f010.txt and add untracked g.txt; commit them right between rev-parse and status
    // of the post-prepare snapshot. Sync must detect the torn read and deliver both files.
    fs::write(repo.join("f010.txt"), "edited-f\n").unwrap();
    fs::write(repo.join("g.txt"), "new-g\n").unwrap();
    let work_dir = p.worker().join("fleet-work");
    let before_dirs: std::collections::BTreeSet<_> = fs::read_dir(&work_dir)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name())
        .collect();
    fs::write(&armed, "").unwrap();
    let synced = run_sync();
    assert!(
        triggered.is_file(),
        "commit must have triggered during second snapshot"
    );
    let head_y = git(&["rev-parse", "HEAD"]);
    assert_ne!(head_y, head_x);
    assert_eq!(synced["commit"], head_y, "{synced}");
    assert_eq!(synced["dirty"], false, "{synced}");
    assert_eq!(synced["base_hit"], true, "{synced}");
    assert!(synced.get("base_applied_in_prepare").is_none(), "{synced}");
    let synced_dir = PathBuf::from(synced["remote"].as_str().unwrap());
    assert_eq!(
        fs::read_to_string(synced_dir.join("f010.txt")).unwrap(),
        "edited-f\n"
    );
    assert_eq!(
        fs::read_to_string(synced_dir.join("g.txt")).unwrap(),
        "new-g\n"
    );
    let after_dirs: std::collections::BTreeSet<_> = fs::read_dir(&work_dir)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name())
        .collect();
    let added: Vec<_> = after_dirs.difference(&before_dirs).cloned().collect();
    assert_eq!(
        added,
        vec![synced_dir.file_name().unwrap().to_os_string()],
        "stale isolated copy from the first attempt must be cleaned up"
    );
}

#[test]
fn warm_isolated_git_sync_detects_commit_during_prepare_with_old_base() {
    let p = Pool::new();
    let repo = p.root().join("oldbaserepo");
    fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let out = p.cmd("git").current_dir(&repo).args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-q"]);
    for i in 0..260 {
        fs::write(repo.join(format!("f{i:03}.txt")), format!("v1-{i}\n")).unwrap();
    }
    git(&["add", "."]);
    git(&["commit", "-qm", "base-x"]);

    let trigger_z = p.root().join("trigger-z");
    let spy_ssh = p.root().join("oldbase-ssh");
    executable(
        &spy_ssh,
        &format!(
            r#"#!/bin/sh
set -eu
case "$*" in
  *"rsync --server"*) ;;
  *)
    if [ -f '{}' ]; then
      rm -f '{}'
      printf 'from-z\n' > '{}/f002.txt'
      printf 'new-in-z\n' > '{}/added_in_z.txt'
      rm -f '{}/f003.txt'
      git -C '{}' add -A -- f002.txt added_in_z.txt f003.txt
      git -C '{}' commit -qm 'commit-z'
    fi
    ;;
esac
exec '{}' "$@"
"#,
            trigger_z.display(),
            trigger_z.display(),
            repo.display(),
            repo.display(),
            repo.display(),
            repo.display(),
            repo.display(),
            p.root().join("ssh").display(),
        ),
    );
    let rsync = p.root().join("rsync");
    executable(&rsync, "#!/bin/sh\nexec rsync \"$@\"\n");

    let run_sync = || -> Value {
        let out = p
            .cmd(CLI)
            .env("FLEET_SSH", &spy_ssh)
            .env("FLEET_RSYNC", &rsync)
            .args([
                "--json",
                "sync",
                repo.to_str().unwrap(),
                "w1:~/fleet-work/oldbaserepo",
                "--git",
                "--isolated",
            ])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    };

    // 1. Seed base on commit X.
    let cold = run_sync();
    assert!(cold.get("base_hit").is_none(), "{cold}");

    // 2. Advance local HEAD to Y so worker base X is from a different commit.
    fs::write(repo.join("f001.txt"), "from-y\n").unwrap();
    git(&["add", "f001.txt"]);
    git(&["commit", "-qm", "commit-y"]);
    let head_y = git(&["rev-parse", "HEAD"]);

    // 3. During prepare, another agent commits Z (edits f002, adds added_in_z, deletes f003).
    // Sync must refresh after prepare before diffing against base X and report commit Z.
    fs::write(&trigger_z, "").unwrap();
    let synced = run_sync();
    assert!(!trigger_z.exists());
    let head_z = git(&["rev-parse", "HEAD"]);
    assert_ne!(head_z, head_y);
    assert_eq!(synced["ok"], true, "{synced}");
    assert_eq!(synced["base_hit"], true, "{synced}");
    assert!(synced.get("base_applied_in_prepare").is_none(), "{synced}");
    assert_eq!(synced["commit"], head_z, "{synced}");
    assert_eq!(synced["dirty"], false, "{synced}");
    let synced_dir = PathBuf::from(synced["remote"].as_str().unwrap());
    assert_eq!(
        fs::read_to_string(synced_dir.join("f000.txt")).unwrap(),
        "v1-0\n"
    );
    assert_eq!(
        fs::read_to_string(synced_dir.join("f001.txt")).unwrap(),
        "from-y\n"
    );
    assert_eq!(
        fs::read_to_string(synced_dir.join("f002.txt")).unwrap(),
        "from-z\n"
    );
    assert_eq!(
        fs::read_to_string(synced_dir.join("added_in_z.txt")).unwrap(),
        "new-in-z\n"
    );
    assert!(!synced_dir.join("f003.txt").exists());
}

#[test]
fn warm_isolated_git_sync_outside_fleet_work_defers_base_and_reuses_directory() {
    let p = Pool::new();
    let repo = p.root().join("outrepo");
    fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let out = p.cmd("git").current_dir(&repo).args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
    };
    git(&["init", "-q"]);
    for i in 0..260 {
        fs::write(repo.join(format!("f{i:03}.txt")), format!("v1-{i}\n")).unwrap();
    }
    git(&["add", "."]);
    git(&["commit", "-qm", "initial"]);

    let trigger_delete = p.root().join("out-delete");
    let spy_ssh = p.root().join("out-ssh");
    executable(
        &spy_ssh,
        &format!(
            r#"#!/bin/sh
set -eu
case "$*" in
  *"rsync --server"*) ;;
  *)
    if [ -f '{}' ]; then
      rm -f '{}'
      rm -f '{}/f015.txt'
    fi
    ;;
esac
exec '{}' "$@"
"#,
            trigger_delete.display(),
            trigger_delete.display(),
            repo.display(),
            p.root().join("ssh").display(),
        ),
    );
    let rsync = p.root().join("rsync");
    executable(&rsync, "#!/bin/sh\nexec rsync \"$@\"\n");

    let run_sync = || -> Value {
        let out = p
            .cmd(CLI)
            .env("FLEET_SSH", &spy_ssh)
            .env("FLEET_RSYNC", &rsync)
            .args([
                "--json",
                "sync",
                repo.to_str().unwrap(),
                "w1:~/build/outrepo",
                "--git",
                "--isolated",
            ])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    };

    // 1. Cold sync seeds the base mirror while targeting ~/build outside ~/fleet-work.
    let cold = run_sync();
    assert!(cold.get("base_hit").is_none(), "{cold}");

    let build_dir = p.worker().join("build");
    let before_dirs: std::collections::BTreeSet<_> = fs::read_dir(&build_dir)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name())
        .collect();

    // 2. Deleting a tracked file during prepare must reuse the same ~/build directory
    // without creating a second uncollectable copy.
    fs::write(&trigger_delete, "").unwrap();
    let synced = run_sync();
    assert!(!trigger_delete.exists());
    assert_eq!(synced["ok"], true, "{synced}");
    assert_eq!(synced["base_hit"], true, "{synced}");
    assert!(synced.get("base_applied_in_prepare").is_none(), "{synced}");
    assert_eq!(synced["dirty"], true, "{synced}");
    let synced_dir = PathBuf::from(synced["remote"].as_str().unwrap());
    assert!(!synced_dir.join("f015.txt").exists());
    assert_eq!(
        fs::read_to_string(synced_dir.join("f000.txt")).unwrap(),
        "v1-0\n"
    );
    let after_dirs: std::collections::BTreeSet<_> = fs::read_dir(&build_dir)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name())
        .collect();
    let added: Vec<_> = after_dirs.difference(&before_dirs).cloned().collect();
    assert_eq!(
        added,
        vec![synced_dir.file_name().unwrap().to_os_string()],
        "deferred base apply outside ~/fleet-work must leave only one isolated directory"
    );
}

#[test]
fn prepare_falls_back_to_unpacked_directory_script_when_worker_lacks_gzip() {
    let p = Pool::new();
    let repo = p.root().join("nogziprepo");
    fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let out = p.cmd("git").current_dir(&repo).args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
    };
    git(&["init", "-q"]);
    for i in 0..260 {
        fs::write(repo.join(format!("f{i:03}.txt")), format!("v1-{i}\n")).unwrap();
    }
    git(&["add", "."]);
    git(&["commit", "-qm", "initial"]);

    let no_gzip_bin = p.root().join("no-gzip-bin");
    fs::create_dir(&no_gzip_bin).unwrap();
    executable(&no_gzip_bin.join("gzip"), "#!/bin/sh\nexit 127\n");

    let no_gzip_flag = p.root().join("disable-gzip");
    fs::write(&no_gzip_flag, "").unwrap();
    let ssh_log = p.root().join("nogzip-ssh.log");
    let spy_ssh = p.root().join("nogzip-ssh");
    executable(
        &spy_ssh,
        &format!(
            r#"#!/bin/sh
set -eu
case "$*" in
  *"rsync --server"*) echo rsync >> '{}' ;;
  *"FLEET_NO_PACK"*) echo packed >> '{}' ;;
  *) echo plain >> '{}' ;;
esac
if [ -f '{}' ]; then
  PATH='{}:'"$PATH" exec '{}' "$@"
fi
exec '{}' "$@"
"#,
            ssh_log.display(),
            ssh_log.display(),
            ssh_log.display(),
            no_gzip_flag.display(),
            no_gzip_bin.display(),
            p.root().join("ssh").display(),
            p.root().join("ssh").display(),
        ),
    );
    let rsync = p.root().join("rsync");
    executable(&rsync, "#!/bin/sh\nexec rsync \"$@\"\n");

    let run_sync_code = |args: &[&str], code: i32| -> (Value, Vec<String>) {
        let _ = fs::remove_file(&ssh_log);
        let out = p
            .cmd(CLI)
            .env("FLEET_SSH", &spy_ssh)
            .env("FLEET_RSYNC", &rsync)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code), "{args:?}: {out:?}");
        let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
        let calls: Vec<String> = fs::read_to_string(&ssh_log)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect();
        (reply, calls)
    };
    let run_sync = |args: &[&str]| run_sync_code(args, 0);

    // 1. Seed a warm base on a worker without gzip: packed prepare falls back to plain script.
    let (cold, cold_calls) = run_sync(&[
        "--json",
        "sync",
        repo.to_str().unwrap(),
        "w1:~/fleet-work/nogziprepo",
        "--git",
        "--isolated",
    ]);
    assert!(cold.get("base_hit").is_none(), "{cold}");
    assert_eq!(
        cold_calls,
        vec!["packed", "plain", "rsync", "plain"],
        "{cold_calls:?}"
    );

    // 2. Warm inline hit with a deleted file (non-empty stdin) still falls back cleanly without
    // Broken pipe and delivers the exact deletion.
    fs::remove_file(repo.join("f010.txt")).unwrap();
    fs::write(repo.join("f011.txt"), "edited-nogzip\n").unwrap();
    let (warm, warm_calls) = run_sync(&[
        "--json",
        "sync",
        repo.to_str().unwrap(),
        "w1:~/fleet-work/nogziprepo",
        "--git",
        "--isolated",
    ]);
    assert_eq!(warm["base_hit"], true, "{warm}");
    assert_eq!(warm["base_applied_in_prepare"], true, "{warm}");
    assert_eq!(
        warm_calls,
        vec!["packed", "plain", "rsync"],
        "{warm_calls:?}"
    );
    let warm_dir = PathBuf::from(warm["remote"].as_str().unwrap());
    assert!(!warm_dir.join("f010.txt").exists());
    assert_eq!(
        fs::read_to_string(warm_dir.join("f011.txt")).unwrap(),
        "edited-nogzip\n"
    );
    assert_eq!(
        fs::read_to_string(warm_dir.join("f000.txt")).unwrap(),
        "v1-0\n"
    );

    // 3. Plain non-git sync also works seamlessly through packed fallback without gzip.
    let plain_dir = p.root().join("plain-src");
    fs::create_dir(&plain_dir).unwrap();
    fs::write(plain_dir.join("note.txt"), "plain-content\n").unwrap();
    let (plain, plain_calls) = run_sync(&[
        "--json",
        "sync",
        plain_dir.to_str().unwrap(),
        "w1:~/plain-dst",
    ]);
    assert_eq!(plain["ok"], true, "{plain}");
    assert_eq!(plain["mode"], "rsync", "{plain}");
    assert_eq!(
        plain_calls,
        vec!["packed", "plain", "rsync"],
        "{plain_calls:?}"
    );
    assert_eq!(
        fs::read_to_string(p.worker().join("plain-dst/note.txt")).unwrap(),
        "plain-content\n"
    );

    // 4. An ordinary directory.sh failure must not retry with an unpacked fallback.
    fs::remove_file(&no_gzip_flag).unwrap();
    symlink(p.worker().join("plain-dst"), p.worker().join("linked-dst")).unwrap();
    let (failed, fail_calls) = run_sync_code(
        &[
            "--json",
            "sync",
            plain_dir.to_str().unwrap(),
            "w1:~/linked-dst",
        ],
        1,
    );
    assert_eq!(failed["ok"], false, "{failed}");
    assert!(
        failed["error"]
            .as_str()
            .unwrap()
            .contains("Refusing linked directory"),
        "{failed}"
    );
    assert_eq!(fail_calls, vec!["packed"], "{fail_calls:?}");
}

#[test]
fn warm_isolated_git_sync_falls_back_to_full_rsync_after_inline_prepare_timeout() {
    let p = Pool::new();
    let repo = p.root().join("timeoutrepo");
    fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let out = p.cmd("git").current_dir(&repo).args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-q"]);
    for i in 0..260 {
        fs::write(repo.join(format!("f{i:03}.txt")), format!("v1-{i}\n")).unwrap();
    }
    git(&["add", "."]);
    git(&["commit", "-qm", "initial"]);

    let trigger_timeout = p.root().join("trigger-timeout");
    let timed_out_name = p.root().join("timed-out-name");
    let work_dir = p.worker().join("fleet-work");
    let spy_ssh = p.root().join("timeout-ssh");
    executable(
        &spy_ssh,
        &format!(
            r#"#!/bin/sh
set -eu
case "$*" in
  *"rsync --server"*) ;;
  *)
    if [ -f '{}' ]; then
      rm -f '{}'
      rm -f '{}/f020.txt'
      name=$(printf '%s\n' "$*" | sed -n 's/.*\(timeoutrepo-[0-9][0-9][0-9][0-9][0-9][0-9]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]\).*/\1/p')
      [ -n "$name" ]
      mkdir -p '{}/'"$name" '{}/'"$name.base.777"
      printf 'keep-rdir\n' > '{}/'"$name/foreign-rdir"
      printf 'keep-777\n' > '{}/'"$name.base.777/foreign-base"
      printf '%s' "$name" > '{}'
      exec sleep 5
    fi
    ;;
esac
exec '{}' "$@"
"#,
            trigger_timeout.display(),
            trigger_timeout.display(),
            repo.display(),
            work_dir.display(),
            work_dir.display(),
            work_dir.display(),
            work_dir.display(),
            timed_out_name.display(),
            p.root().join("ssh").display(),
        ),
    );
    let rsync = p.root().join("rsync");
    executable(&rsync, "#!/bin/sh\nexec rsync \"$@\"\n");

    let run_sync = |timeout_s: Option<&str>| -> Value {
        let mut cmd = p.cmd(CLI);
        cmd.env("FLEET_SSH", &spy_ssh).env("FLEET_RSYNC", &rsync);
        if let Some(secs) = timeout_s {
            cmd.env("FLEET_INLINE_BASE_TIMEOUT_S", secs);
        }
        let out = cmd
            .args([
                "--json",
                "sync",
                repo.to_str().unwrap(),
                "w1:~/fleet-work/timeoutrepo",
                "--git",
                "--isolated",
            ])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    };

    // 1. Cold seed builds the base mirror on w1.
    let cold = run_sync(None);
    assert!(cold.get("base_hit").is_none(), "{cold}");

    let other_job = work_dir.join("other-010203-cafe");
    fs::create_dir(&other_job).unwrap();
    fs::write(other_job.join("keep"), "untouched\n").unwrap();

    // 2. Inline prepare times out while a foreign existing RDIR and foreign RDIR.base.777
    // exist under the attempted name, and f020.txt is removed concurrently. Sync must NOT
    // delete unconfirmed paths and must succeed once via full rsync under a new name.
    fs::write(&trigger_timeout, "").unwrap();
    let recovered = run_sync(Some("1"));
    assert!(!trigger_timeout.exists());
    assert_eq!(recovered["ok"], true, "{recovered}");
    assert!(recovered.get("base_hit").is_none(), "{recovered}");
    assert!(
        recovered.get("base_applied_in_prepare").is_none(),
        "{recovered}"
    );
    assert_eq!(recovered["dirty"], true, "{recovered}");
    let attempted = fs::read_to_string(&timed_out_name).unwrap();
    let recovered_dir = PathBuf::from(recovered["remote"].as_str().unwrap());
    assert_ne!(
        recovered_dir.file_name().unwrap().to_str().unwrap(),
        attempted,
        "retry must pick a new isolated directory name"
    );
    assert_eq!(
        fs::read_to_string(recovered_dir.join("f000.txt")).unwrap(),
        "v1-0\n"
    );
    assert_eq!(
        fs::read_to_string(recovered_dir.join("f259.txt")).unwrap(),
        "v1-259\n"
    );
    assert!(!recovered_dir.join("f020.txt").exists());
    assert_eq!(
        fs::read_to_string(work_dir.join(&attempted).join("foreign-rdir")).unwrap(),
        "keep-rdir\n",
        "timeout fallback must never delete an unconfirmed existing RDIR"
    );
    assert_eq!(
        fs::read_to_string(
            work_dir
                .join(format!("{attempted}.base.777"))
                .join("foreign-base")
        )
        .unwrap(),
        "keep-777\n",
        "timeout fallback must never delete a foreign RDIR.base.777 directory"
    );
    assert_eq!(
        fs::read_to_string(other_job.join("keep")).unwrap(),
        "untouched\n"
    );
}

#[test]
fn git_sync_handles_unborn_repo_and_fails_on_repeatedly_moving_head() {
    let p = Pool::new();
    let rsync = p.root().join("rsync");
    executable(&rsync, "#!/bin/sh\nexec rsync \"$@\"\n");

    // Part A: An unborn Git repository (no commits yet) is stable and syncs cleanly.
    let unborn = p.root().join("unborn");
    fs::create_dir(&unborn).unwrap();
    let init = p
        .cmd("git")
        .current_dir(&unborn)
        .args(["init", "-q"])
        .output()
        .unwrap();
    assert!(init.status.success(), "{init:?}");
    fs::write(unborn.join("hello.txt"), "unborn\n").unwrap();
    let out = p
        .cmd(CLI)
        .env("FLEET_RSYNC", &rsync)
        .args([
            "--json",
            "sync",
            unborn.to_str().unwrap(),
            "w1:~/fleet-work/unborn",
            "--git",
            "--isolated",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let unborn_reply: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(unborn_reply["ok"], true, "{unborn_reply}");
    assert!(unborn_reply.get("commit").is_none(), "{unborn_reply}");
    assert!(unborn_reply.get("base_hit").is_none(), "{unborn_reply}");
    let unborn_dir = PathBuf::from(unborn_reply["remote"].as_str().unwrap());
    assert_eq!(
        fs::read_to_string(unborn_dir.join("hello.txt")).unwrap(),
        "unborn\n"
    );

    // Part B: If HEAD changes during both snapshot attempts, sync must fail with a clear error
    // instead of syncing a potentially stale file list.
    let real_git = String::from_utf8(
        p.cmd("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_owned();
    assert!(!real_git.is_empty());

    let repo = p.root().join("moving");
    fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let out = p
            .cmd(&real_git)
            .current_dir(&repo)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
    };
    git(&["init", "-q"]);
    for i in 0..260 {
        fs::write(repo.join(format!("f{i:03}.txt")), format!("v1-{i}\n")).unwrap();
    }
    fs::write(repo.join("moving.txt"), "initial\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "initial"]);

    let moves_left = p.root().join("moves-left");
    let arm_after_prepare = p.root().join("arm-after-prepare");
    executable(
        &p.root().join("bin/git"),
        &format!(
            r#"#!/bin/sh
set -eu
real_git='{}'
if [ -f '{}' ]; then
  case " $* " in
    *" status "*)
      n=$(cat '{}')
      if [ "$n" -gt 0 ]; then
        echo $((n - 1)) > '{}'
        printf 'rev-%s\n' "$n" > '{}/moving.txt'
        "$real_git" -C '{}' add -- moving.txt
        "$real_git" -C '{}' commit -qm "move-$n"
      fi
      ;;
  esac
fi
exec "$real_git" "$@"
"#,
            real_git,
            moves_left.display(),
            moves_left.display(),
            moves_left.display(),
            repo.display(),
            repo.display(),
            repo.display(),
        ),
    );
    let spy_ssh = p.root().join("moving-ssh");
    executable(
        &spy_ssh,
        &format!(
            r#"#!/bin/sh
set -eu
if [ -f '{}' ]; then
  case "$*" in
    *"rsync --server"*) ;;
    *)
      rm -f '{}'
      printf '2\n' > '{}'
      ;;
  esac
fi
exec '{}' "$@"
"#,
            arm_after_prepare.display(),
            arm_after_prepare.display(),
            moves_left.display(),
            p.root().join("ssh").display(),
        ),
    );

    let sync_moving = |expected_code: i32| -> Value {
        let out = p
            .cmd(CLI)
            .env("FLEET_SSH", &spy_ssh)
            .env("FLEET_RSYNC", &rsync)
            .args([
                "--json",
                "sync",
                repo.to_str().unwrap(),
                "w1:~/fleet-work/moving",
                "--git",
                "--isolated",
            ])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(expected_code), "{out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    };

    let work_dir = p.worker().join("fleet-work");
    let list_work_dirs = || -> std::collections::BTreeSet<_> {
        fs::read_dir(&work_dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name())
            .collect()
    };

    // Initial snapshot sees HEAD move on both attempts -> fail before prepare.
    let before_dirs = list_work_dirs();
    fs::write(&moves_left, "2\n").unwrap();
    let reply = sync_moving(1);
    assert_eq!(reply["ok"], false, "{reply}");
    assert!(
        reply["error"]
            .as_str()
            .unwrap()
            .contains("HEAD changed repeatedly"),
        "{reply}"
    );
    assert_eq!(fs::read_to_string(&moves_left).unwrap().trim(), "0");
    assert_eq!(list_work_dirs(), before_dirs);

    // Seed a warm base once HEAD settles, then trigger repeated HEAD moves after prepare.
    let cold = sync_moving(0);
    assert!(cold.get("base_hit").is_none(), "{cold}");
    let before_post = list_work_dirs();
    fs::write(&arm_after_prepare, "").unwrap();
    let post_fail = sync_moving(1);
    assert_eq!(post_fail["ok"], false, "{post_fail}");
    assert!(
        post_fail["error"]
            .as_str()
            .unwrap()
            .contains("HEAD changed repeatedly"),
        "{post_fail}"
    );
    assert_eq!(fs::read_to_string(&moves_left).unwrap().trim(), "0");
    assert_eq!(
        list_work_dirs(),
        before_post,
        "confirmed isolated directory must be cleaned up when post-prepare snapshot fails"
    );
}

#[test]
fn background_synced_run_reports_compact_sync_summary_without_paths() {
    let p = Pool::new();
    let repo = p.root().join("bgsync");
    fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let out = p.cmd("git").current_dir(&repo).args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
    };
    git(&["init", "-q"]);
    for i in 0..260 {
        fs::write(repo.join(format!("f{i:03}.txt")), format!("v1-{i}\n")).unwrap();
    }
    git(&["add", "."]);
    git(&["commit", "-qm", "initial"]);

    let rsync = p.root().join("rsync");
    executable(&rsync, "#!/bin/sh\nexec rsync \"$@\"\n");

    // 1. Background run without --sync has no `sync` field.
    let plain = p.ok(&["run", "--host", "w1", "--bg", "--no-rex", "--", "true"]);
    assert!(plain.get("sync").is_none(), "{plain}");
    p.ok(&["wait", "w1", plain["job_id"].as_str().unwrap()]);

    let run_synced = || -> Value {
        let out = p
            .cmd(CLI)
            .env("FLEET_RSYNC", &rsync)
            .args([
                "--json",
                "run",
                "--host",
                "w1",
                "--sync",
                repo.to_str().unwrap(),
                "--isolated",
                "--no-profile",
                "--bg",
                "--no-rex",
                "--",
                "true",
            ])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
        p.ok(&["wait", "w1", reply["job_id"].as_str().unwrap()]);
        reply
    };

    // 2. Cold synced run reports only duration_s (no paths, no free-form text).
    let cold = run_synced();
    assert_eq!(cold["ok"], true, "{cold}");
    assert_eq!(cold["host"], "w1", "{cold}");
    assert!(cold["job_id"].is_string(), "{cold}");
    let cold_sync = cold["sync"].as_object().unwrap();
    assert_eq!(cold_sync.len(), 1, "{cold_sync:?}");
    assert!(
        cold_sync
            .get("duration_s")
            .and_then(Value::as_f64)
            .is_some_and(|d| d >= 0.0),
        "{cold_sync:?}"
    );

    // 3. Warm same-commit run reports duration_s, base_hit=true, base_applied_in_prepare=true.
    let warm = run_synced();
    let warm_sync = warm["sync"].as_object().unwrap();
    assert_eq!(warm_sync.len(), 3, "{warm_sync:?}");
    assert!(
        warm_sync
            .get("duration_s")
            .and_then(Value::as_f64)
            .is_some_and(|d| d >= 0.0),
        "{warm_sync:?}"
    );
    assert_eq!(warm_sync["base_hit"], true, "{warm_sync:?}");
    assert_eq!(warm_sync["base_applied_in_prepare"], true, "{warm_sync:?}");

    // 4. Warm moved-commit run reports only duration_s and base_hit=true.
    fs::write(repo.join("f000.txt"), "v2-0\n").unwrap();
    git(&["add", "f000.txt"]);
    git(&["commit", "-qm", "second"]);
    let moved = run_synced();
    let moved_sync = moved["sync"].as_object().unwrap();
    assert_eq!(moved_sync.len(), 2, "{moved_sync:?}");
    assert!(
        moved_sync
            .get("duration_s")
            .and_then(Value::as_f64)
            .is_some_and(|d| d >= 0.0),
        "{moved_sync:?}"
    );
    assert_eq!(moved_sync["base_hit"], true, "{moved_sync:?}");
    assert!(
        moved_sync.get("base_applied_in_prepare").is_none(),
        "{moved_sync:?}"
    );
}

#[test]
fn isolated_sync_copies_filtered_bytes_even_when_git_reports_no_changes() {
    let r = SyncRepo::new();
    let all = &["one", "two"];
    r.git(&["config", "filter.dropdigits.clean", "tr -d 0-9"]);
    fs::write(
        r.repo.join(".gitattributes"),
        "one/active filter=dropdigits\n",
    )
    .unwrap();
    r.git(&["add", ".gitattributes"]);
    r.git(&["commit", "-qm", "filter generated digits"]);

    let index = r.git(&["write-tree"]);
    for content in ["one1", "one22"] {
        fs::write(r.repo.join("one/active"), content).unwrap();
        // Refresh the index stat data while the clean filter preserves the Git blob.
        r.git(&["add", "one/active"]);
        assert!(r.git(&["diff", "HEAD"]).is_empty());
        assert_eq!(r.git(&["write-tree"]), index);
        assert!(!r.sync(all), "filtered paths require a full sync");
    }
    assert!(!r.pool.state().join("sync/bases").exists());

    // An override can enable and disable the filter without changing HEAD.
    let attrs = r.repo.join(".git/info/attributes");
    fs::create_dir_all(attrs.parent().unwrap()).unwrap();
    fs::write(&attrs, "one/active -filter\n").unwrap();
    fs::write(r.repo.join("one/active"), "one").unwrap();
    r.git(&["add", "one/active"]);
    assert!(!r.sync(all));
    assert!(r.sync(all));
    fs::remove_file(attrs).unwrap();
    fs::write(r.repo.join("one/active"), "one333").unwrap();
    r.git(&["add", "one/active"]);
    assert_eq!(r.git(&["write-tree"]), index);
    assert!(
        !r.sync(all),
        "a preexisting unfiltered base cannot be reused"
    );
}

#[test]
fn isolated_sync_preserves_crlf_despite_a_clean_text_diff() {
    let r = SyncRepo::new();
    r.git(&["config", "core.autocrlf", "false"]);
    fs::write(r.repo.join(".gitattributes"), "one/active text\n").unwrap();
    let path = r.repo.join("one/active");
    fs::write(&path, "a\nb\n").unwrap();
    r.git(&["add", ".gitattributes", "one/active"]);
    r.git(&["commit", "-qm", "use text normalization"]);
    let index = r.git(&["write-tree"]);
    assert!(!r.sync(&["one", "two"]));
    fs::write(&path, "a\r\nb\r\n").unwrap();
    r.git(&["add", "one/active"]);
    assert_eq!(r.git(&["write-tree"]), index);
    assert!(r.git(&["diff", "HEAD"]).is_empty());
    assert_eq!(fs::read(&path).unwrap(), b"a\r\nb\r\n");
    assert!(!r.sync(&["one", "two"]));
}

#[test]
fn isolated_sync_checks_local_conversions_before_reusing_a_base() {
    let r = SyncRepo::new();
    let all = &["one", "two"];
    r.git(&["config", "core.autocrlf", "false"]);
    assert!(!r.sync(all));
    assert!(r.sync(all));
    for mode in ["true", "input"] {
        r.git(&["config", "core.autocrlf", mode]);
        assert!(!r.sync(all), "core.autocrlf={mode}");
    }
    r.git(&["config", "core.autocrlf", "false"]);
    let attrs = r.repo.join(".git/info/attributes");
    fs::create_dir_all(attrs.parent().unwrap()).unwrap();
    for attr in [
        "text=auto",
        "eol=lf",
        "crlf",
        "ident",
        "working-tree-encoding=UTF-8",
    ] {
        fs::write(&attrs, format!("one/active {attr}\n")).unwrap();
        assert!(!r.sync(all), "{attr}");
    }
    fs::write(attrs, "one/active -text\n").unwrap();
    assert!(r.sync(all), "an unconverted file still permits a cache hit");
}

#[test]
fn both_command_references_name_every_command_and_every_option_of_a_run() {
    let p = Pool::new();
    let help = |args: &[&str]| {
        let output = p.cmd(CLI).args(args).output().unwrap();
        String::from_utf8(output.stdout).unwrap()
    };
    let main = help(&["--help"]);
    let commands = main.split("Commands:\n").nth(1).unwrap();
    let commands: Vec<_> = commands
        .lines()
        .take_while(|line| !line.is_empty())
        .filter_map(|line| line.split_whitespace().next())
        .filter(|name| *name != "help")
        .collect();
    assert!(commands.contains(&"run") && commands.contains(&"container"));
    // Programs that only a changed setup needs are in the help.
    let rare = ["--rex-bin", "--mutagen-bin", "--help"];
    let run = help(&["run", "--help"]);
    let options: Vec<_> = run
        .lines()
        .filter_map(|line| {
            line.trim_start()
                .split([' ', ','])
                .find(|w| w.starts_with("--"))
        })
        .filter(|option| !rare.contains(option))
        .collect();
    assert!(options.contains(&"--sync") && options.contains(&"--wait-lock"));
    for (file, text) in [
        ("commands.md", include_str!("../../../docs/commands.md")),
        (
            "commands.ru.md",
            include_str!("../../../docs/commands.ru.md"),
        ),
    ] {
        for name in &commands {
            assert!(text.contains(&format!("`fleet {name}")), "{file}: {name}");
        }
        for option in &options {
            let named = [format!("`{option}`"), format!("`{option} ")];
            assert!(named.iter().any(|n| text.contains(n)), "{file}: {option}");
        }
    }
}

#[test]
fn shared_sync_prepare_skips_docker_probe() {
    let p = Pool::new();
    let src = p.root().join("project");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("file.txt"), "hello\n").unwrap();
    let real_ssh = p.root().join("ssh");
    let spy_ssh = p.root().join("spy-ssh");
    let probe_log = p.root().join("probes.log");
    executable(
        &spy_ssh,
        &format!(
            r#"#!/bin/sh
case "$*" in
  *"===META==="*)
    case "$*" in
      *"SKIP_DOCKER=1"*) echo "skip_docker=1" >> '{}' ;;
      *) echo "skip_docker=0" >> '{}' ;;
    esac
    ;;
esac
exec '{}' "$@"
"#,
            probe_log.display(),
            probe_log.display(),
            real_ssh.display()
        ),
    );
    let out = p
        .cmd(CLI)
        .env("FLEET_SSH", &spy_ssh)
        .args([
            "sync",
            src.to_str().unwrap(),
            "w1:fleet-work/shared",
            "--delete",
            "--dry-run",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let log = fs::read_to_string(&probe_log).unwrap();
    assert!(!log.is_empty(), "expected snapshot_for_launch probe");
    assert!(
        log.lines().all(|line| line == "skip_docker=1"),
        "expected SKIP_DOCKER=1 in prepare probes:\n{log}"
    );
}
