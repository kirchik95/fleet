//! Small artifacts come with the manifest over the daemon. Everything else uses rsync.
use super::*;
use std::os::unix::fs::{MetadataExt, symlink};

struct Files {
    p: Pool,
    rsync: PathBuf,
}

impl Files {
    fn new() -> Self {
        let p = Pool::new();
        p.start();
        let rsync = p.root().join("bin/logged-rsync");
        executable(
            &rsync,
            "#!/bin/sh\n[ \"$1\" = --version ] || echo \"$*\" >> \"$HOME/rsync.log\"\nexec rsync \"$@\"\n",
        );
        p.ok(&["daemon", "start"]);
        p.online();
        Self { p, rsync }
    }

    /// Start the stream of the worker through this shell script.
    fn agent(&self, script: &str) {
        self.p.ok(&["daemon", "stop"]);
        let bin = self.p.worker().join(".local/share/fleet/agent/fleet-agent");
        let new = bin.with_extension("new");
        executable(&new, &format!("#!/bin/sh\nagent='{AGENT}'\n{script}\n"));
        fs::rename(new, &bin).unwrap();
        self.p.ok(&["daemon", "start"]);
        self.p.online();
    }

    fn job(&self, cmd: &str) -> String {
        let id = self.p.launch(&format!("cd \"$FLEET_OUT\"; {cmd}"));
        self.p.raw(&["wait", "w1", &id], 0);
        id
    }

    /// The answer of the pull and the number of rsync starts.
    fn pull(&self, id: &str, args: &[&str]) -> (Value, usize) {
        let log = self.p.root().join("rsync.log");
        let _ = fs::remove_file(&log);
        let mut cmd = self.p.cmd(CLI);
        cmd.env("FLEET_RSYNC", &self.rsync);
        let output = cmd.args(["--json", "pull", "w1", id]).args(args).output();
        let starts = fs::read_to_string(log).unwrap_or_default().lines().count();
        let answer = serde_json::from_slice(&output.unwrap().stdout).unwrap();
        (answer, starts)
    }

    fn target(&self, id: &str) -> PathBuf {
        self.p.root().join("fleet-out/w1").join(id)
    }

    fn source(&self, id: &str) -> PathBuf {
        self.p.state().join("out").join(id)
    }
}

#[test]
fn small_artifacts_arrive_with_the_manifest_and_keep_their_attributes() {
    let f = Files::new();
    let id = f.job(
        "mkdir -p a/b; printf 'x\\n\\000\\377\\n' > a/b/binary; echo 'exit 0' > a/tool; \
         chmod 750 a/tool; : > empty; head -c 100000 /dev/urandom > 'big one'; \
         touch -t 202001020304.05 a/tool; chmod 400 empty",
    );
    let files = ["a/b/binary", "a/tool", "empty", "big one"];
    let check = || {
        for name in files {
            let (new, old) = (f.target(&id).join(name), f.source(&id).join(name));
            assert!(fs::read(&new).unwrap() == fs::read(&old).unwrap(), "{name}");
            let info = |path: PathBuf| {
                let info = path.metadata().unwrap();
                (info.mode(), info.mtime())
            };
            assert_eq!(info(new), info(old), "{name}");
        }
        let receipt = fs::read(f.target(&id).join("result.json")).unwrap();
        let receipt: Value = serde_json::from_slice(&receipt).unwrap();
        assert_eq!(receipt["artifacts"].as_array().unwrap().len(), files.len());
    };
    let (answer, starts) = f.pull(&id, &[]);
    assert_eq!((&answer["files"], starts), (&json!(4), 0), "{answer}");
    check();
    // A repeated pull changes nothing. A damaged copy needs --overwrite.
    let (again, starts) = f.pull(&id, &[]);
    assert_eq!((&again["reused"], starts), (&json!(true), 0), "{again}");
    fs::write(f.target(&id).join("a/tool"), "other").unwrap();
    assert_eq!(f.pull(&id, &[]).0["ok"], false);
    assert_eq!(f.pull(&id, &["--overwrite"]).0["ok"], true);
    check();
    assert_eq!(f.p.online()["workers"][0]["retries"], 0);
    // The same result with rsync.
    fs::remove_dir_all(f.target(&id)).unwrap();
    f.p.ok(&["daemon", "stop"]);
    assert_eq!(f.pull(&id, &[]), (answer, 1));
    check();
}

#[test]
fn other_artifacts_use_rsync_and_links_are_never_followed() {
    let f = Files::new();
    let id = f.job("head -c 131073 /dev/zero > zeros");
    assert_eq!(f.pull(&id, &[]).1, 1);
    let id = f.job("for i in $(seq 257); do echo $i > $i; done");
    let (answer, starts) = f.pull(&id, &[]);
    assert_eq!((&answer["files"], starts), (&json!(257), 1), "{answer}");

    // The files changed after the manifest. rsync skips links, and a wrong hash stops the pull.
    let secret = f.p.root().join("workers/secret");
    fs::create_dir(&secret).unwrap();
    fs::write(secret.join("x"), "same\n").unwrap();
    for change in ["content", "file", "parent", "root"] {
        let id = f.job("mkdir d; echo same > d/x");
        let source = f.source(&id);
        match change {
            "content" => fs::write(source.join("d/x"), "diff\n").unwrap(),
            "file" => {
                fs::remove_file(source.join("d/x")).unwrap();
                symlink(secret.join("x"), source.join("d/x")).unwrap();
            }
            "parent" => {
                fs::remove_dir_all(source.join("d")).unwrap();
                symlink(&secret, source.join("d")).unwrap();
            }
            _ => {
                fs::remove_dir_all(&source).unwrap();
                fs::create_dir(secret.join("d")).unwrap();
                fs::write(secret.join("d/x"), "same\n").unwrap();
                symlink(&secret, &source).unwrap();
            }
        }
        let (answer, starts) = f.pull(&id, &[]);
        assert_eq!(starts, 1, "{change}: {answer}");
        if matches!(change, "content" | "file") {
            assert_eq!(answer["ok"], false, "{change}: {answer}");
            assert!(!f.target(&id).exists(), "{change}");
        }
    }
    assert_eq!(f.p.online()["workers"][0]["retries"], 0);
}

#[test]
fn an_older_agent_never_gets_the_query_for_files() {
    let f = Files::new();
    f.agent("unset FLEET_WIRE_FILES; exec \"$agent\" \"$@\"");
    let id = f.job("echo a > a");
    let (answer, starts) = f.pull(&id, &[]);
    assert_eq!((&answer["ok"], starts), (&json!(true), 1), "{answer}");
    let worker = &f.p.online()["workers"][0];
    assert_eq!(
        (&worker["rpc"], &worker["retries"]),
        (&json!(true), &json!(0))
    );

    // An older daemon does not set the flag. The greeting stays the same for it.
    let mut stream = f
        .p
        .cmd(AGENT)
        .args(["stream", "1"])
        .env("HOME", f.p.worker())
        .envs(
            ["READ_RPC", "WIRE_ZLIB", "WIRE_LZ4", "WIRE_TAIL"].map(|n| (format!("FLEET_{n}"), "1")),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    let mut out = BufReader::new(stream.stdout.take().unwrap());
    out.read_line(&mut line).unwrap();
    assert_eq!(line, "{\"rpc\":1,\"stage\":1}\n");
    drop(stream.stdin.take());
    stream.wait().unwrap();
}

#[test]
fn a_connection_too_slow_for_files_is_asked_once() {
    let f = Files::new();
    // The files never arrive, all other replies do.
    f.agent(
        r#"[ "$1" = stream ] || exec "$agent" "$@"
while IFS= read -r line; do
    case "$line" in
        *'"files"'*) echo asked >> "$HOME/asked" ;;
        *) printf '%s\n' "$line" ;;
    esac
done | "$agent" "$@""#,
    );
    let id = f.job("echo a > a");
    for _ in 0..3 {
        let (answer, starts) = f.pull(&id, &["--overwrite"]);
        assert_eq!((&answer["ok"], starts), (&json!(true), 1), "{answer}");
    }
    let asked = fs::read_to_string(f.p.worker().join("asked")).unwrap();
    assert_eq!(asked, "asked\n");
    assert_eq!(f.p.online()["workers"][0]["retries"], 0);
}
