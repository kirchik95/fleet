use fleet_core::{FleetClient, RunTaskRequest};

#[tokio::test]
#[ignore = "requires local ~/.config/fleet/hosts.json and reachable SSH workers"]
async fn live_fleet_status_and_clean_parse() {
    let client = FleetClient::discover();
    let snap = client
        .fetch_status()
        .await
        .expect("fleet status --json should succeed");
    assert!(snap.response.ok);
    assert!(!snap.response.hosts.is_empty());
    for h in &snap.response.hosts {
        assert!(!h.name.is_empty());
        if h.reachable {
            assert!(h.cores > 0);
            assert!(h.effective_disk_total_gb() > 0.0);
        }
    }

    let clean = client
        .fetch_clean_audit()
        .await
        .expect("fleet clean --json should succeed");
    assert!(clean.ok);
}

#[test]
fn run_task_preview_builds_expected_flags() {
    let req = RunTaskRequest {
        host: "auto".into(),
        label: "vitest-import-time".into(),
        cwd: "~/fleet-work/my-app".into(),
        cmd: "yarn test --run --maxWorkers=6".into(),
        bg: true,
        exclusive: false,
        fast_single: true,
        sync_local_dir: None,
    };
    let preview = req.cli_preview();
    assert!(preview.contains("--host auto"));
    assert!(preview.contains("--fast-single"));
    assert!(preview.contains("--bg"));
    assert!(preview.contains("--label vitest-import-time"));
    assert!(preview.contains("--cwd ~/fleet-work/my-app"));
    assert!(preview.contains("'yarn test --run --maxWorkers=6'"));
}

#[tokio::test]
#[ignore = "requires local ~/.config/fleet/hosts.json and reachable SSH workers"]
async fn live_run_task_and_stream_logs() {
    let client = FleetClient::discover();
    let req = RunTaskRequest {
        host: "auto".into(),
        label: "fleet-app-live-test".into(),
        cwd: String::new(),
        cmd: "echo first; sleep 2; echo last".into(),
        bg: false,
        exclusive: false,
        fast_single: false,
        sync_local_dir: None,
    };
    let resp = client
        .run_task(&req)
        .await
        .expect("fleet run should start");
    assert!(!resp.job_id.is_empty());

    // The stream must deliver the whole log and end by itself when the job ends.
    let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(16);
    let (host, job) = (resp.host.clone(), resp.job_id.clone());
    let streamer = tokio::spawn(async move { client.stream_logs(&host, &job, 80, tx).await });
    let mut text = String::new();
    while let Some(chunk) = rx.recv().await {
        text.push_str(&chunk);
    }
    streamer.await.unwrap().unwrap();
    assert!(
        text.contains("first") && text.contains("last"),
        "log was: {text:?}"
    );
}
