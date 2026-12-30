use super::unreachable::{agent, broken_pool, feed, off};
use super::*;
use std::process::{Child, ChildStdout};

struct Session {
    child: Child,
    replies: BufReader<ChildStdout>,
    id: u64,
}

impl Session {
    fn open(p: &Pool, logs: bool) -> Self {
        let mut cmd = p.cmd(CLI);
        cmd.args(["mcp", "--project", "app"]);
        if logs {
            cmd.arg("--logs");
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let replies = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            replies,
            id: 0,
        }
    }

    fn send(&mut self, data: impl std::fmt::Display) {
        writeln!(self.child.stdin.as_mut().unwrap(), "{data}").unwrap();
    }

    fn reply(&mut self) -> Value {
        let mut line = String::new();
        let n = self.replies.read_line(&mut line).unwrap();
        assert!((1..=65537).contains(&n), "{n}");
        let msg: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(msg["jsonrpc"], "2.0");
        msg
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        self.send(json!({"jsonrpc":"2.0", "id":self.id, "method":method, "params":params}));
        let msg = self.reply();
        assert_eq!(msg["id"], self.id, "{msg}");
        msg
    }

    fn initialize(&mut self) {
        let response = self.request("initialize", json!({
            "protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}
        }));
        assert_eq!(response["result"]["capabilities"], json!({"tools":{}}));
        self.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    }

    fn call(&mut self, name: &str, args: Value) -> Value {
        self.request("tools/call", json!({"name":name,"arguments":args}))
    }

    fn read(&mut self, name: &str, args: Value) -> Value {
        let msg = self.call(name, args);
        assert_eq!(msg["result"]["isError"], false, "{msg}");
        serde_json::from_str(msg["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    fn close(mut self) {
        drop(self.child.stdin.take());
        assert!(self.child.wait().unwrap().success());
        assert!(self.replies.fill_buf().unwrap().is_empty());
    }
}

#[test]
fn explicit_consent_handshake_strict_schema_and_revocation() {
    let p = Pool::new();
    fs::create_dir(p.root().join("app")).unwrap();
    let disabled = p.raw(&["mcp", "--project", "app", "--logs"], 1);
    assert!(disabled.stdout.is_empty());
    assert!(String::from_utf8_lossy(&disabled.stderr).contains("MCP is disabled"));
    let settings = p.root().join("settings.json");
    fs::write(&settings, r#"{"mcp":true}"#).unwrap();
    p.raw(&["mcp"], 2);
    let mut rpc = Session::open(&p, false);
    rpc.send("{");
    assert_eq!(rpc.reply()["error"]["code"], -32700);
    rpc.send("x".repeat(17_000));
    assert_eq!(rpc.reply()["error"]["code"], -32600);
    assert_eq!(
        rpc.request("tools/list", json!({}))["error"]["code"],
        -32002
    );
    rpc.initialize();
    rpc.send(json!({"jsonrpc":"2.0","method":"tools/call","params":{"name":"fleet_status"}}));
    assert_eq!(rpc.request("ping", json!({}))["result"], json!({}));
    let catalog = rpc.request("tools/list", json!({}));
    let tools = catalog["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 3);
    assert!(
        tools
            .iter()
            .all(|t| t["annotations"]["readOnlyHint"] == true)
    );
    for tool in ["fleet_run", "fleet_kill", "fleet_exec", "fleet_logs"] {
        assert_eq!(
            rpc.call(tool, json!({"host":"w1","job_id":"test"}))["error"]["code"],
            -32602
        );
    }
    for args in [
        json!({"host":"w1","job_id":"a; touch marker"}),
        json!({"host":"w1","job_id":"../test"}),
        json!({"host":"w1","job_id":"test","project":"other"}),
        json!({"host":"w1","job_id":"test","cmd":"touch marker"}),
        json!({"job_id":"test"}),
    ] {
        assert_eq!(rpc.call("fleet_tests", args)["error"]["code"], -32602);
    }
    assert_eq!(rpc.request("run", json!({}))["error"]["code"], -32601);
    fs::write(settings, r#"{"mcp":false}"#).unwrap();
    assert_eq!(rpc.call("fleet_status", json!({}))["error"]["code"], -32001);
    rpc.close();
    assert!(!p.worker().join("marker").exists());
    assert!(!p.state().exists());
}

#[test]
fn scope_follows_local_sync_directory_and_current_worker_permissions() {
    let p = Pool::new();
    let project = p.root().join("app");
    fs::create_dir(&project).unwrap();
    fs::create_dir(p.root().join("other")).unwrap();
    fs::write(p.root().join("settings.json"), r#"{"mcp":true}"#).unwrap();
    let rsync = p.root().join("fake-rsync");
    executable(&rsync, "#!/bin/sh\nexit 0\n");
    let run = |source| {
        let output = p.cmd(CLI).env("FLEET_RSYNC", &rsync).args([
            "run","--json","--host","w1","--no-rex","--sync",source,
            "--label","checks","--project","app","--",
            r#"printf 'running 1 test\ntest private_name ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n'"#,
        ]).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(!result.to_string().contains("sync_dir"));
        result["job_id"].as_str().unwrap().to_owned()
    };
    let id = run("app");
    let other = run("other");
    let args = json!({"host":"w1","job_id":id});
    p.catalog(
        json!([{"name":"w1","allowed_projects":[project]},{"name":"w2","allowed_projects":[]}]),
    );
    let mut rpc = Session::open(&p, true);
    rpc.initialize();
    let machines = rpc.read("fleet_status", json!({}));
    assert_eq!(machines["hosts"].as_array().unwrap().len(), 1);
    assert_eq!(machines["hosts"][0]["host"], "w1");
    assert!(machines["hosts"][0].get("ssh").is_none());
    let jobs = rpc.read("fleet_jobs", json!({"host":"w1"}));
    assert_eq!(jobs["jobs"].as_array().unwrap().len(), 1, "{jobs}");
    assert_eq!(jobs["jobs"][0]["job_id"], id);
    assert!(!jobs.to_string().contains("private_name"));
    for denied in [
        json!({"host":"w1","job_id":other}),
        json!({"host":"w2","job_id":id}),
    ] {
        assert_eq!(rpc.call("fleet_logs", denied)["result"]["isError"], true);
    }
    let summary = rpc.read("fleet_tests", args.clone());
    assert_eq!(summary["tests"]["passed"], 1, "{summary}");
    assert_eq!(summary["exit_code"], 0);
    assert!(!summary.to_string().contains("private_name"));
    let log_file = p.state().join(format!("logs/{id}.log"));
    fs::write(&log_file, format!("hidden{}end", "x".repeat(10_000))).unwrap();
    let tail = rpc.read("fleet_logs", args.clone());
    assert_eq!(tail["truncated"], true);
    let text = tail["log"].as_str().unwrap();
    assert!(text.len() == 8192 && text.ends_with("end") && !text.contains("hidden"));
    fs::remove_file(&log_file).unwrap();
    symlink(p.root().join("hosts.json"), log_file).unwrap();
    assert_eq!(
        rpc.call("fleet_logs", args.clone())["result"]["isError"],
        true
    );
    p.catalog(json!([{"name":"w1","allowed_projects":[]}]));
    assert_eq!(rpc.read("fleet_status", json!({}))["hosts"], json!([]));
    assert_eq!(rpc.call("fleet_tests", args)["result"]["isError"], true);
    rpc.close();
}

#[test]
fn an_old_failure_has_an_age_and_a_short_reason() {
    let p = broken_pool();
    let project = p.root().join("app");
    fs::create_dir(&project).unwrap();
    fs::write(p.root().join("settings.json"), r#"{"mcp":true}"#).unwrap();
    p.catalog(json!([
        {"name":"w1","ssh":"w1","allowed_projects":[project]},
        {"name":"w2","ssh":"w2","allowed_projects":[project]}
    ]));
    agent(&p, "w1");
    off(&p, "w2", "timeout");
    p.ok(&["daemon", "start"]);
    eventually(|| {
        (feed(&p, 0)["connected"] == true && feed(&p, 1)["last_try_ms"].is_u64()).then_some(())
    });
    let mut rpc = Session::open(&p, false);
    rpc.initialize();
    let rows = rpc.read("fleet_status", json!({}))["hosts"].clone();
    assert_eq!(rows[0]["reachable"], true);
    assert!(rows[0].get("last_try_s").is_none(), "{rows}");
    let jobs = rpc.read("fleet_jobs", json!({"host":"w2"}));
    for row in [&rows[1], &jobs] {
        assert_eq!(row["reachable"], false);
        assert!(row["last_try_s"].is_u64(), "{row}");
        // The words of SSH can contain an address and a user name.
        assert_eq!(row["error"], "no answer");
    }
    rpc.close();
}
