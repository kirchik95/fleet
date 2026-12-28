use super::*;

#[test]
fn shipped_skill_checks_each_background_target_even_when_one_copy_fails() {
    let p = Pool::new();
    let installed = p.ok(&["skill", "sync"]);
    let guide = fs::read_to_string(installed["path"].as_str().unwrap()).unwrap();
    let example = guide
        .lines()
        .find_map(|line| line.strip_prefix("fleet test "))
        .expect("missing distributed test preview in the installed skill");
    let mut args: Vec<_> = example.split_ascii_whitespace().collect();
    let delimiter = args.iter().position(|&arg| arg == "--").unwrap();
    assert!(args[..delimiter].contains(&"--dry-run"));
    assert_eq!(&args[delimiter + 1..], ["cargo", "test", "--test"]);

    let suite = p.root().join("suite");
    fs::create_dir(&suite).unwrap();
    fs::write(suite.join("input"), "sample").unwrap();
    let rsync = p.root().join("rsync");
    executable(
        &rsync,
        r#"#!/bin/sh
for arg do
    case "$arg" in w1:*) exit 23;; esac
done
exec rsync "$@"
"#,
    );
    let invoke = |args: &[&str], code| {
        let out = p
            .cmd(CLI)
            .current_dir(&suite)
            .env("FLEET_RSYNC", &rsync)
            .arg("test")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code), "{out:?}");
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };

    // With only one worker Fleet rejects the entire plan before submission.
    let rejected = invoke(&args, 1);
    assert_eq!(rejected["stage"], "select");
    assert!(rejected.get("targets").is_none());

    p.catalog(json!([
        {"name":"w1","min_free_disk_gb":0.001},
        {"name":"w2","min_free_disk_gb":0.001}
    ]));
    let preview = invoke(&args, 0);
    assert_eq!(preview["dry_run"], true);
    assert_eq!(preview["bg"], true);
    let plans = preview["targets"].as_array().unwrap();
    assert_eq!(plans.len(), 2);
    assert_ne!(plans[0]["host"], plans[1]["host"]);
    for (row, target) in plans.iter().zip(["users", "orders"]) {
        assert_eq!(row["target"], target);
        assert_eq!(row["cmd"], format!("cargo test --test {target}"));
        assert_eq!(row["sync"]["isolated"], true);
        assert!(row.get("job_id").is_none());
    }

    // Removing only --dry-run gives a submission receipt even for a suite that fails.
    let shims = p.root().join("workers/w2/.local/share/mise/shims");
    fs::create_dir_all(&shims).unwrap();
    executable(
        &shims.join("cargo"),
        r#"#!/bin/sh
test -f input || exit 9
echo 'running 1 test'
echo 'test example ... FAILED'
echo 'test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out'
exit 7
"#,
    );
    args.retain(|&arg| arg != "--dry-run");
    let result = invoke(&args, 1);
    assert_eq!(result["bg"], true);
    assert_eq!(result["ok"], false);
    let rows = result["targets"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{result}");
    let refused = rows.iter().find(|row| row["host"] == "w1").unwrap();
    assert_eq!(refused["stage"], "sync");
    assert_eq!(refused["ok"], false);
    assert!(refused.get("job_id").is_none());

    let accepted = rows.iter().find(|row| row["host"] == "w2").unwrap();
    assert_eq!(accepted["ok"], true);
    assert!(accepted.get("exit_code").is_none());
    let host = accepted["host"].as_str().unwrap();
    let id = accepted["job_id"].as_str().unwrap();
    let done = p.get(&["wait", host, id, "--timeout", "10"], 7);
    assert_eq!(done["status"], "finished");
    assert_eq!(done["exit_code"], 7);
    assert_eq!(done["tests"]["failed"], 1, "{done}");
}
