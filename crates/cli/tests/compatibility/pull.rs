//! How the files of a job get from the worker to the client.
use super::*;
use std::os::unix::fs::MetadataExt;

#[test]
fn a_link_in_place_of_a_directory_on_the_worker_stops_the_pull() {
    let p = Pool::new();
    // The same bytes, so the hash alone does not notice the change.
    let other = p.root().join("workers/other");
    fs::create_dir_all(other.join("d")).unwrap();
    for name in ["x", "d/x"] {
        fs::write(other.join(name), "same\n").unwrap();
    }
    let cmd = "cd \"$FLEET_OUT\"; mkdir d \"$(printf 'e\\nf')\"; echo same > d/x; \
               echo same > \"$(printf 'e\\nf')/x\"; ln -s d latest; ln -s d/x file";
    for change in ["none", "d", "e\nf", "."] {
        let id = p.launch(cmd);
        p.raw(&["wait", "w1", &id], 0);
        let out = p.state().join("out").join(&id);
        match change {
            "none" => {}
            "." => {
                fs::create_dir_all(other.join("e\nf")).unwrap();
                fs::write(other.join("e\nf/x"), "same\n").unwrap();
                fs::remove_dir_all(&out).unwrap();
                symlink(&other, &out).unwrap();
            }
            dir => {
                fs::remove_dir_all(out.join(dir)).unwrap();
                symlink(&other, out.join(dir)).unwrap();
            }
        }
        // Links that the manifest does not need stay on the worker and change nothing.
        let answer = p.get(&["pull", "w1", &id], i32::from(change != "none"));
        let files = p.root().join("fleet-out/w1");
        assert_eq!(files.join(&id).exists(), change == "none", "{answer}");
        if change == "none" {
            assert_eq!(answer["files"], 2);
            assert!(files.join(&id).join("latest").symlink_metadata().is_err());
        } else {
            let error = answer["error"].as_str().unwrap();
            assert!(error.starts_with("Refusing a link"), "{change:?}: {error}");
            assert_eq!(fs::read_dir(files).unwrap().count(), 1, "{change:?}");
        }
    }
}

/// Small files come with the manifest over the daemon. Everything else uses rsync.
struct Files(Pool);

impl Files {
    fn new() -> Self {
        let p = Pool::new();
        p.start();
        executable(
            &p.root().join("bin/logged-rsync"),
            "#!/bin/sh\n[ \"$1\" = --version ] && exec rsync \"$@\"\n\
             for to; do :; done\nls -ld \"$to/..\" >> \"$HOME/rsync.log\"\nexec rsync \"$@\"\n",
        );
        p.ok(&["daemon", "start"]);
        p.online();
        Self(p)
    }

    /// Start the agent of the worker through this shell script.
    fn agent(&self, script: &str) {
        self.0.ok(&["daemon", "stop"]);
        let bin = self.0.worker().join(".local/share/fleet/agent/fleet-agent");
        let new = bin.with_extension("new");
        let script = format!(
            "#!/bin/sh\nagent='{AGENT}'\n[ \"$1\" = stream ] || exec \"$agent\" \"$@\"\n{script}\n"
        );
        executable(&new, &script);
        fs::rename(new, &bin).unwrap();
        self.0.ok(&["daemon", "start"]);
        self.0.online();
    }

    fn job(&self, cmd: &str) -> String {
        let id = self.0.launch(&format!("cd \"$FLEET_OUT\"; {cmd}"));
        self.0.raw(&["wait", "w1", &id], 0);
        id
    }

    fn command(&self, umask: &str, args: &[&str]) -> Command {
        let mut cmd = self.0.cmd("/bin/sh");
        cmd.env("FLEET_RSYNC", self.0.root().join("bin/logged-rsync"))
            .args(["-c", "umask \"$0\"; exec \"$@\"", umask, CLI, "--json"])
            .args(args);
        cmd
    }

    /// The answer of the command and the number of rsync starts.
    fn run(&self, mut cmd: Command) -> (Value, usize) {
        let log = self.0.root().join("rsync.log");
        let _ = fs::remove_file(&log);
        let output = cmd.output().unwrap();
        let starts = fs::read_to_string(log).unwrap_or_default();
        // The files of rsync are as private as the small ones until the end of the download.
        assert!(starts.lines().all(|l| l.starts_with("drwx------")));
        let answer = serde_json::from_slice(&output.stdout).unwrap();
        (answer, starts.lines().count())
    }

    fn pull(&self, id: &str, args: &[&str]) -> (Value, usize) {
        self.run(self.command("022", &[&["pull", "w1", id], args].concat()))
    }

    fn target(&self, id: &str) -> PathBuf {
        self.0.root().join("fleet-out/w1").join(id)
    }
}

/// What another user of the computer can notice about a downloaded directory.
fn tree(dir: &Path) -> Vec<(String, String, u32, u32)> {
    let mut rows = Vec::new();
    let mut paths = vec![dir.to_owned()];
    while let Some(path) = paths.pop() {
        let info = path.symlink_metadata().unwrap();
        if info.is_dir() {
            paths.extend(fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
        }
        let name = path.strip_prefix(dir).unwrap().to_str().unwrap().to_owned();
        rows.push((name, format!("{:o}", info.mode()), info.uid(), info.gid()));
    }
    rows.sort();
    rows
}

#[test]
fn small_files_arrive_with_the_manifest_and_keep_their_attributes() {
    let f = Files::new();
    let id = f.job(
        "printf 'x\\n\\000\\377\\r\\n\\303\\251' > binary; echo 'exit 0' > tool; \
         chmod 750 tool; : > empty; chmod 400 empty; seq -f 'test number %g passed' 1000 > 'big text'; \
         touch -t 202001020304.05 tool",
    );
    let (answer, starts) = f.pull(&id, &[]);
    assert_eq!((&answer["files"], starts), (&json!(4), 0), "{answer}");
    for name in ["binary", "tool", "empty", "big text"] {
        let old = f.0.state().join("out").join(&id).join(name);
        let new = f.target(&id).join(name);
        assert!(fs::read(&new).unwrap() == fs::read(&old).unwrap(), "{name}");
        let [new, old] = [new, old].map(|path| path.metadata().unwrap());
        assert_eq!((new.mode(), new.mtime()), (old.mode(), old.mtime()));
    }
    // A repeated pull changes nothing. A damaged copy needs --overwrite.
    let (again, starts) = f.pull(&id, &[]);
    assert_eq!((&again["reused"], starts), (&json!(true), 0), "{again}");
    fs::write(f.target(&id).join("tool"), "other").unwrap();
    assert_eq!(f.pull(&id, &[]).0["ok"], false);
    assert_eq!(f.pull(&id, &["--overwrite"]), (answer, 0));
    assert_eq!(fs::read(f.target(&id).join("tool")).unwrap(), b"exit 0\n");
    assert_eq!(f.0.online()["workers"][0]["retries"], 0);
}

#[test]
fn small_files_get_the_same_permissions_as_from_rsync() {
    let f = Files::new();
    for (dir, fast) in [
        ("", true),
        ("mkdir -m 700 d;", false),
        ("mkdir -m 755 d;", false),
    ] {
        let id = f.job(&format!(
            "echo 1 > open; echo 2 > private; echo 3 > tool; chmod 644 open; chmod 600 private; \
             chmod 751 tool; {dir} [ ! -d d ] || echo 4 > d/file"
        ));
        for umask in ["022", "002", "077", "027"] {
            let trees = [true, false].map(|daemon| {
                let to = format!("{umask}-{daemon}");
                let mut cmd = f.command(umask, &["pull", "w1", &id, "--to", &to]);
                if !daemon {
                    cmd.env("FLEET_STATE_DIR", f.0.root().join("no-daemon"));
                }
                let (answer, starts) = f.run(cmd);
                assert_eq!(answer["ok"], true, "{answer}");
                let expected = usize::from(!(daemon && fast));
                assert_eq!(starts, expected, "{dir} {umask} {daemon}");
                tree(&f.0.root().join(to).join("w1").join(&id))
            });
            assert_eq!(trees[0], trees[1], "{dir} {umask}");
        }
    }
}

#[test]
fn large_and_changed_files_use_rsync() {
    let f = Files::new();
    // Random text stays as long as it is, so a slow link would carry it for too long.
    let random = |size: usize| format!("head -c {size} /dev/urandom | base64 > random");
    for (cmd, files, starts) in [
        ("head -c 3000 /dev/urandom > binary".into(), 1, 0),
        (random(5_000), 1, 0),
        (random(7_000), 1, 1),
        ("head -c 65536 /dev/zero > zeros".into(), 1, 0),
        ("head -c 65537 /dev/zero > zeros".into(), 1, 1),
        ("for i in $(seq 257); do : > $i; done".into(), 257, 1),
    ] {
        let (answer, started) = f.pull(&f.job(&cmd), &[]);
        assert_eq!(
            (&answer["files"], started),
            (&json!(files), starts),
            "{cmd}"
        );
    }
    let other = f.0.root().join("workers/other");
    fs::create_dir(&other).unwrap();
    fs::write(other.join("x"), "same\n").unwrap();
    for change in ["content", "file", "directory"] {
        let id = f.job("echo same > x");
        let dir = f.0.state().join("out").join(&id);
        fs::remove_file(dir.join("x")).unwrap();
        match change {
            "content" => fs::write(dir.join("x"), "diff\n").unwrap(),
            "file" => symlink(other.join("x"), dir.join("x")).unwrap(),
            _ => {
                fs::remove_dir(&dir).unwrap();
                symlink(&other, &dir).unwrap();
            }
        }
        let (answer, starts) = f.pull(&id, &[]);
        assert_eq!((&answer["ok"], starts), (&json!(false), 1), "{change}");
        assert!(!f.target(&id).exists(), "{change}");
    }
    assert_eq!(f.0.online()["workers"][0]["retries"], 0);
}

#[test]
fn an_older_agent_never_gets_the_request_for_files() {
    let f = Files::new();
    // An agent up to 0.36.1 has another greeting. It ends the stream on an unknown request.
    f.agent(
        "tee -a \"$HOME/requests\" | \"$agent\" \"$@\" | { IFS= read -r hello\n\
         printf '%s\\n' '{\"rpc\":1,\"stage\":1}'; exec cat; }",
    );
    let id = f.job("echo a > a");
    let (answer, starts) = f.pull(&id, &[]);
    assert_eq!((&answer["ok"], starts), (&json!(true), 1), "{answer}");
    let requests = fs::read_to_string(f.0.worker().join("requests")).unwrap();
    let about = |op: &str| requests.contains(&format!("{{\"op\":\"{op}\",\"id\":\"{id}\"}}"));
    assert!(about("manifest") && !about("files"), "{requests}");
    assert_eq!(f.0.online()["workers"][0]["retries"], 0);
}

#[test]
fn logs_and_snapshots_pass_a_slow_link_during_a_pull() {
    let f = Files::new();
    // Only the connection of the daemon works for a command with this variable.
    let ssh = include_str!("../fixtures/ssh.sh");
    let ssh = ssh.replacen('\n', "\n[ -z \"$ONLY_DAEMON\" ] || exit 255\n", 1);
    executable(&f.0.root().join("ssh"), &ssh);
    f.agent(
        "tee -a \"$HOME/requests\" | \"$agent\" \"$@\" | perl -e '$| = 1; \
         while ($n = sysread STDIN, $b, 1024) { print $b; select undef, undef, undef, $n / 40960 }'",
    );
    let log = f.job("echo from the log");
    // The second set takes more than three seconds on this link.
    for (size, starts) in [(5_000, 0), (96_000, 1)] {
        let id = f.job(&format!("head -c {size} /dev/urandom | base64 > random"));
        let (answer, started) = thread::scope(|s| {
            let pull = s.spawn(|| f.pull(&id, &[]));
            eventually(|| {
                let requests = fs::read_to_string(f.0.worker().join("requests")).ok()?;
                requests
                    .contains(&format!("{{\"op\":\"files\",\"id\":\"{id}\"}}"))
                    .then_some(())
            });
            let mut logs = f.0.cmd(CLI);
            let logs = logs.env("ONLY_DAEMON", "1").args(["logs", "w1", &log]);
            let output = logs.output().unwrap();
            assert!(output.status.success(), "{size}: {output:?}");
            assert!(String::from_utf8_lossy(&output.stdout).contains("from the log"));
            pull.join().unwrap()
        });
        assert_eq!((&answer["ok"], started), (&json!(true), starts), "{answer}");
    }
    let worker = &f.0.online()["workers"][0];
    assert_eq!(
        (&worker["rpc"], &worker["retries"]),
        (&json!(true), &json!(0))
    );
}
