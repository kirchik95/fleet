//! Dashboard behavior with no external transport.
use super::*;
use std::collections::BTreeSet;

#[tokio::test]
async fn dashboard_updates_without_an_external_executable() {
    let dir = tempfile::tempdir().unwrap();
    let mut client = FleetClient::discover();
    client.monitor = Monitor::demo_at(dir.path().to_path_buf());
    client.fleet_bin = dir.path().join("no-executable");
    client.enriched_path.clear();
    let (tx, mut rx) = tokio::sync::mpsc::channel(4);
    client.stream_status(true, &[], tx).await.unwrap();
    let mut names = BTreeSet::new();
    while let Some((_, row)) = rx.recv().await {
        assert_eq!(row.transport, "simulation");
        names.insert(row.name);
    }
    assert_eq!(names.len(), 3);
    assert!(client.fetch_mutagen_issues().await.unwrap().is_empty());
}
