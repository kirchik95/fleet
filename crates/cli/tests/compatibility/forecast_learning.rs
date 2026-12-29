use super::*;

// Drop the worker history before predicting. Only the local, command-free
// index can associate these completed jobs with this request.
#[test]
fn accepted_launches_teach_a_local_estimate_without_picking_a_different_host() {
    let p = Pool::new();
    p.fixed_worker_metrics();
    let command = "sleep 1 # forecast_probe_42";
    let common = ["--project", "shop", "--branch", "main"];
    let launch = || {
        let reply = p.ok(&[
            &["run", "--host", "w1", "--bg", "--no-rex"][..],
            &common,
            &["--", command],
        ]
        .concat());
        let id = reply["job_id"].as_str().unwrap();
        p.ok(&["wait", "w1", id]);
    };
    let predict = |cmd: &str| p.ok(&[&["predict"][..], &common, &["--", cmd]].concat());
    for _ in 0..3 {
        launch();
    }
    fs::write(p.state().join("history.jsonl"), "").unwrap();
    let report = predict(command);
    assert_eq!(report["host"], "w1", "{report}");
    let row = &report["forecast"]["workers"][0];
    assert_eq!(row["host"], "w1", "{report}");
    assert_eq!(row["estimate"]["samples"], 3, "{report}");
    assert!(row["estimate"]["sync_ms"].is_null());
    assert!(row["estimate"]["total_ms"].as_u64().unwrap() >= 1000);
    assert!(!report.to_string().contains("forecast_probe_42"));
    assert!(predict("sleep 2")["forecast"]["workers"][0]["estimate"].is_null());
    // Repeated previews do not become attempts or measurements.
    assert_eq!(p.ok(&["stats", "w1"])["analytics"]["accepted"], 3);
}
