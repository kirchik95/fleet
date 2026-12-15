use fleet_core::RunTaskRequest;

#[test]
fn run_task_preview_builds_expected_flags() {
    let req = RunTaskRequest {
        host: "auto".into(),
        label: "vitest-import-time".into(),
        cwd: "~/fleet-work/my-app".into(),
        cmd: "yarn test --run --maxWorkers=6".into(),
        bg: true,
        exclusive: false,
        locks: vec!["shared-service".into()],
        fast_single: true,
        sync_local_dir: None,
    };
    let preview = req.cli_preview();
    assert!(preview.contains("--host auto"));
    assert!(preview.contains("--fast-single"));
    assert!(preview.contains("--lock shared-service"));
    assert!(preview.contains("--bg"));
    assert!(preview.contains("--label vitest-import-time"));
    assert!(preview.contains("--cwd '~/fleet-work/my-app'"));
    assert!(preview.contains("'yarn test --run --maxWorkers=6'"));
}
