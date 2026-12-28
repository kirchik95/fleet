use super::*;
use fleet_core::settings::templates::{TaskTemplate, save};

fn build() -> TaskTemplate {
    TaskTemplate {
        name: "Build app".into(),
        host: "w1".into(),
        group: None,
        cwd: String::new(),
        sync_local_dir: None,
        locks: vec!["compiler".into()],
        exclusive: false,
        bg: true,
        command: Some("touch SAVED_COMMAND".into()),
    }
}

#[test]
fn list_only_names_from_the_selected_private_library() {
    let p = Pool::new();
    executable(
        &p.root().join("ssh"),
        "#!/bin/sh\ntouch contacted\nexit 99\n",
    );
    assert_eq!(p.ok(&["templates"]), json!({"ok":true,"templates":[]}));
    let other = p.root().join("other.json");
    save(&other, &[], &[build()]).unwrap();
    assert_eq!(p.raw(&["templates"], 0).stdout, b"");
    let listing = p.raw(&["templates", "--config", "other.json"], 0);
    assert_eq!(listing.stdout, b"Build app\n");
    assert!(listing.stderr.is_empty());
    assert_eq!(
        p.ok(&["--config", "other.json", "templates"]),
        json!({"ok":true,"templates":["Build app"]})
    );
    let missing = p.get(&["run", "--template", "Build app", "--", "true"], 2);
    assert_eq!(missing["ok"], false);
    let file = other.with_extension("templates.json");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    p.get(&["templates", "--config", "other.json"], 2);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(&file, r#"[{"bg":"SENSITIVE_VALUE"}]"#).unwrap();
    for args in [
        &["templates"][..],
        &["run", "--template", "Build app", "--", "true"],
    ] {
        for prefix in [&["--json"][..], &[]] {
            let out = p.raw(&[prefix, &["--config", "other.json"], args].concat(), 2);
            assert!(!format!("{out:?}").contains("SENSITIVE_VALUE"));
        }
    }
    assert!(!p.root().join("contacted").exists());
}

#[test]
fn only_the_callers_command_can_run_and_detach() {
    let p = Pool::new();
    p.catalog(json!([{"name":"w1","rex":"w1"}]));
    executable(
        &p.root().join("bin/rex"),
        "#!/bin/sh\ntouch rex-called\nexit 1\n",
    );
    let mut task = build();
    task.bg = false;
    save(&p.root().join("hosts.json"), &[], &[task]).unwrap();
    let start = &["run", "--template", "Build app"][..];
    for invalid in [&[][..], &["--"], &["--", " "], &["echo", "--", "ignored"]] {
        let out = p.raw(&[start, invalid].concat(), 2);
        assert!(!format!("{out:?}").contains("SAVED_COMMAND"));
    }
    let job = p.ok(&[start, &["--bg", "--", "touch submitted"]].concat());
    assert_eq!(job["host"], "w1");
    p.ok(&["wait", "w1", job["job_id"].as_str().unwrap()]);
    assert!(p.worker().join("submitted").is_file());
    assert!(!p.worker().join("SAVED_COMMAND").exists());
    assert!(!p.root().join("rex-called").exists());
    assert!(!job.to_string().contains("SAVED_COMMAND"));
}

#[test]
fn preview_merges_options_before_worker_selection_and_reservation_checks() {
    let p = Pool::new();
    p.fixed_worker_metrics();
    p.catalog(json!([
        {"name":"w1","capabilities":["group:home"]},
        {"name":"w2","capabilities":["group:office"]}
    ]));
    let mut task = build();
    task.group = Some("home".into());
    task.cwd = "~/work".into();
    let exclusive = TaskTemplate {
        name: "Whole".into(),
        locks: Vec::new(),
        exclusive: true,
        ..task.clone()
    };
    let no_group = TaskTemplate {
        name: "No group".into(),
        ..build()
    };
    save(
        &p.root().join("hosts.json"),
        &[],
        &[task, exclusive, no_group],
    )
    .unwrap();
    let preview = |name, flags: &[&str], code| {
        p.get(
            &[
                &["run", "--dry-run", "--template", name][..],
                flags,
                &["--", "echo", "--template", "Whole"],
            ]
            .concat(),
            code,
        )
    };
    let dry = preview("Build app", &[], 0);
    assert_eq!(dry["host"], "w1");
    assert_eq!(dry["label"], "Build app");
    assert_eq!(dry["cwd"], "~/work");
    assert_eq!(dry["locks"], json!(["compiler"]));
    assert_eq!(dry["bg"], false);
    assert_eq!(dry["cmd"], "echo --template Whole");
    assert!(!dry.to_string().contains("SAVED_COMMAND"));
    let manual = preview(
        "Whole",
        &[
            "--host", "auto", "--group", "office", "--lock", "db", "--cwd", "src", "--task",
            "Manual",
        ],
        0,
    );
    assert_eq!(manual["host"], "w2");
    assert_eq!(manual["label"], "Manual");
    assert_eq!(manual["cwd"], "src");
    assert_eq!(manual["locks"], json!(["db"]));
    assert_eq!(manual["exclusive"], false);
    let reserved = preview("Build app", &["--exclusive"], 0);
    assert_eq!(reserved["exclusive"], true);
    assert!(reserved.get("locks").is_none());
    assert_eq!(preview("Build app", &["--force"], 2)["ok"], false);
    let denied = preview("Build app", &["--host", "w2"], 1);
    assert!(
        denied["error"]
            .as_str()
            .unwrap()
            .contains("outside selected groups")
    );
    let allowed = preview(
        "Build app",
        &["--host", "w2", "--fallback-group", "office"],
        0,
    );
    assert_eq!(allowed["host"], "w2");
    preview("Build app", &["--fallback-group", "home"], 2);
    preview("No group", &["--fallback-group", "office"], 2);
    for name in ["run", "exec"] {
        p.raw(&[name, "--fallback-group", "office", "--", "true"], 2);
    }
    assert!(!p.state().join("jobs").exists());
}

#[test]
fn preview_checks_project_rules_and_rejects_only_ambiguous_directory_pairs() {
    let p = Pool::new();
    let project = p.root().join("project");
    fs::create_dir(&project).unwrap();
    let task = TaskTemplate {
        sync_local_dir: Some("~/project".into()),
        ..build()
    };
    let both = TaskTemplate {
        name: "Both".into(),
        cwd: "~/another".into(),
        ..task.clone()
    };
    save(&p.root().join("hosts.json"), &[], &[task, both]).unwrap();
    let rsync = p.root().join("rsync");
    executable(&rsync, "#!/bin/sh\ntouch \"$HOME/copied\"\nexit 0\n");
    let preview = |name, flags: &[&str], code| {
        let out = p
            .cmd(CLI)
            .env("FLEET_RSYNC", &rsync)
            .args(["run", "--dry-run", "--json", "--template", name])
            .args(flags)
            .args(["--", "true"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code), "{out:?}");
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    preview("Both", &[], 2);
    preview("Both", &["--sync", "bin"], 2);
    preview("Build app", &["--cwd", "~/another"], 2);
    fs::write(project.join(".fleet.json"), r#"{"cwd":"backend"}"#).unwrap();
    p.catalog(json!([{"name":"w1","allowed_projects":[]}]));
    let denied = preview("Build app", &["--no-profile"], 1);
    assert!(
        denied["error"]
            .as_str()
            .unwrap()
            .contains("allowed_projects")
    );
    assert!(!p.root().join("copied").exists());
    p.catalog(json!([{"name":"w1"}]));
    let profile = preview("Build app", &[], 0);
    assert_eq!(profile["sync"]["local"], json!(project));
    assert_eq!(profile["cwd"], "~/fleet-work/project/backend");
    let dry = preview("Both", &["--cwd=", "--isolated"], 0);
    assert_eq!(dry["sync"]["local"], json!(project));
    assert_eq!(dry["sync"]["isolated"], true);
    assert_eq!(dry["cwd"], dry["sync"]["remote"]);
    let manual = preview("Both", &["--sync", "bin", "--cwd", "src"], 0);
    assert_eq!(manual["sync"]["local"], json!(p.root().join("bin")));
    assert_eq!(manual["cwd"], "~/fleet-work/bin/src");
}

#[test]
fn launching_from_another_checkout_requires_an_explicit_source_before_copying() {
    let p = Pool::new();
    let project = p.root().join("project");
    let backend = project.join("backend");
    let nested = project.join("checkout");
    let other = p.root().join("other");
    for dir in [&backend, &nested, &other] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(nested.join(".git"), "gitdir: ../elsewhere").unwrap();
    fs::write(project.join(".fleet.json"), r#"{"cwd":"backend"}"#).unwrap();
    fs::write(backend.join("input"), "selected from profile").unwrap();
    fs::write(other.join("input"), "explicit source").unwrap();
    symlink(&other, project.join("link")).unwrap();
    let task = TaskTemplate {
        sync_local_dir: Some("~/project".into()),
        ..build()
    };
    save(&p.root().join("hosts.json"), &[], &[task]).unwrap();
    let rsync = p.root().join("rsync");
    executable(
        &rsync,
        "#!/bin/sh\ntouch \"$HOME/copied\"\nexec rsync \"$@\"\n",
    );
    let run = |cwd: &Path, flags: &[&str], code| {
        let out = p
            .cmd(CLI)
            .current_dir(cwd)
            .env("FLEET_RSYNC", &rsync)
            .args(["run", "--template", "Build app", "--isolated", "--json"])
            .args(flags)
            .args(["--", "cat input"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code), "{out:?}");
        assert!(!String::from_utf8_lossy(&out.stderr).contains(project.to_str().unwrap()));
        let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(!reply.to_string().contains(project.to_str().unwrap()));
        reply
    };
    for dir in [&other, &nested, &project.join("link")] {
        let denied = run(dir, &["--bg"], 2);
        assert!(denied["error"].as_str().unwrap().contains("--sync DIR"));
    }
    assert!(!p.root().join("copied").exists());
    assert!(!p.state().join("jobs").exists());
    let inherited = run(&backend, &[], 0);
    assert!(
        inherited["tail"]
            .as_str()
            .unwrap()
            .contains("selected from profile")
    );
    let manual = run(&other, &["--sync", ".", "--cwd", "."], 0);
    assert!(manual["tail"].as_str().unwrap().contains("explicit source"));
}
