//! Separate entry point for real workers. The preview has no live-mode toggle.
fn main() -> anyhow::Result<()> {
    let check = std::env::args().any(|arg| arg == "--check-live");
    anyhow::ensure!(
        !std::env::args().any(|arg| arg == "--check-next"),
        "Use FleetNext to check the simulator"
    );
    let client = fleet_core::FleetClient::live()?;
    if !check {
        fleet_app::run(client);
        return Ok(());
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            client.check_live_cli().await?;
            let snapshot = client.fetch_status_opts(true).await?;
            let hosts = snapshot.response.hosts;
            let online = hosts.iter().filter(|h| h.reachable).count();
            anyhow::ensure!(
                hosts
                    .iter()
                    .all(|h| matches!(h.transport.as_str(), "ssh" | "disabled")),
                "Unexpected worker transport"
            );
            anyhow::ensure!(online > 0, "No reachable SSH workers");
            println!(
                "Fleet Next Live: {online}/{} SSH workers online in {} ms",
                hosts.len(),
                snapshot.elapsed_ms
            );
            Ok(())
        })
}
