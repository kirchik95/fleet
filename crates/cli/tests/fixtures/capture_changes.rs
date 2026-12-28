use super::*;

#[test]
fn capture_requires_an_isolated_sync_and_a_compatible_worker_before_transfer() {
    let p = Pool::new();
    fs::create_dir(p.root().join("repo")).unwrap();
    let cases: &[(&[&str], &str)] = &[
        (&[], "--sync --isolated"),
        (&["--sync", "repo"], "--sync --isolated"),
        (&["--sync", "repo", "--isolated", "--join"], "--join"),
        (
            &["--sync", "repo", "--isolated", "--cwd", "../outside"],
            "inside the isolated copy",
        ),
        (&["--sync", "repo", "--isolated"], "compatible fleet-agent"),
    ];
    for &(flags, reason) in cases {
        let mut args = vec!["run", "--host", "w1", "--capture-changes"];
        args.extend_from_slice(flags);
        args.extend(["--", "true"]);
        let failure = p.get(&args, 1);
        assert!(
            failure["error"].as_str().unwrap().contains(reason),
            "{failure}"
        );
    }
    assert!(!p.worker().join("fleet-work").exists());
    // Existing launches still use the runner fallback without the capture helper.
    let plain = p.ok(&["run", "--host", "w1", "--", "true"]);
    assert!(plain["job"].get("capture_changes").is_none());
}

#[test]
fn remote_changes_survive_cleanup_and_never_replace_local_edits() {
    let p = Pool::new();
    p.install();
    let src = p.root().join("repo");
    fs::create_dir_all(src.join("src/logs")).unwrap();
    let modules = [
        "reset_password.py",
        "src/design-tokens.css",
        "src/logs/view.rs",
        "src/tokenizer.rs",
    ];
    for path in modules {
        fs::write(src.join(path), "original\n").unwrap();
    }
    fs::write(src.join("src/main.rs"), "uncommitted source\n").unwrap();
    fs::write(src.join("src/old.rs"), "still local\n").unwrap();
    fs::write(
        src.join(".fleet.json"),
        r#"{"sync":{"exclude":["ignore*.txt","don't sync"]}}"#,
    )
    .unwrap();
    let shim = p.root().join("rsync");
    executable(&shim, "#!/bin/sh\nexec rsync \"$@\"\n");
    let run = |args: &[&str]| {
        let o = p
            .cmd(CLI)
            .env("FLEET_RSYNC", &shim)
            .arg("--json")
            .args(args)
            .output()
            .unwrap();
        assert!(o.status.success(), "{args:?} {o:?}");
        serde_json::from_slice::<Value>(&o.stdout).unwrap()
    };
    let command = r#"set -e
echo formatted > src/main.rs
for module in reset_password.py src/design-tokens.css src/logs/view.rs src/tokenizer.rs; do
  echo updated > "$module"
done
echo new > 'src/new file.rs'
rm src/old.rs
mkdir target
echo ignore > target/binary
echo ignore > .env.local
echo ignore > src/ignore.txt
ln -s "$HOME" link
echo log > "$FLEET_OUT/report.txt""#;
    let job = run(&[
        "run",
        "--host",
        "w1",
        "--sync",
        "repo",
        "--isolated",
        "--capture-changes",
        "--no-rex",
        "--bg",
        "--",
        command,
    ]);
    let id = job["job_id"].as_str().unwrap();
    let host = job["host"].as_str().unwrap();
    fs::write(src.join("src/main.rs"), "more local edits\n").unwrap();
    let finished = run(&["wait", host, id]);
    assert_eq!(finished["job"]["capture_changes"], true);
    let work = Path::new(finished["job"]["cwd"].as_str().unwrap());
    eventually(|| (!work.exists()).then_some(()));
    let pulled = run(&["pull", host, id]);
    let dest = Path::new(pulled["dest"].as_str().unwrap());
    let changes = dest.join("changes");
    let manifest: Value =
        serde_json::from_slice(&fs::read(changes.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(
        manifest,
        json!({
            "added": ["src/new file.rs"],
            "modified": ["reset_password.py", "src/design-tokens.css", "src/logs/view.rs", "src/main.rs", "src/tokenizer.rs"],
            "deleted": ["src/old.rs"],
            "skipped": 5,
            "preview_truncated": false,
        })
    );
    assert_eq!(
        fs::read_to_string(changes.join("files/src/main.rs")).unwrap(),
        "formatted\n"
    );
    assert_eq!(
        fs::read_to_string(changes.join("files/src/new file.rs")).unwrap(),
        "new\n"
    );
    assert!(!changes.join("files/src/old.rs").exists());
    let preview = fs::read_to_string(pulled["changes_preview"].as_str().unwrap()).unwrap();
    // The profile, target directory, .env file, ignored file and link count once each.
    assert!(preview.starts_with("[fleet] Skipped 5 paths. Changes there are unknown.\n"));
    assert!(!preview.contains(".env.local"));
    for path in modules {
        assert!(preview.contains(&format!("+++ b/{path}\n")));
        assert_eq!(
            fs::read_to_string(changes.join("files").join(path)).unwrap(),
            "updated\n"
        );
        assert_eq!(fs::read_to_string(src.join(path)).unwrap(), "original\n");
    }
    assert!(
        preview.contains("-uncommitted source\n+formatted\n"),
        "{preview}"
    );
    assert!(preview.contains("-still local\n") && preview.contains("+new\n"));
    assert_eq!(
        fs::read_to_string(dest.join("report.txt")).unwrap(),
        "log\n"
    );
    assert_eq!(
        fs::read_to_string(src.join("src/main.rs")).unwrap(),
        "more local edits\n"
    );
    assert_eq!(
        fs::read_to_string(src.join("src/old.rs")).unwrap(),
        "still local\n"
    );
    assert!(!src.join("src/new file.rs").exists());
}
