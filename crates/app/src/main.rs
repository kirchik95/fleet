fn main() -> anyhow::Result<()> {
    fleet_core::initialize_next()?;
    if std::env::args().any(|arg| arg == "--check-next") {
        return check_next();
    }
    fleet_app::run();
    Ok(())
}

/// Exercise the bundled driver and the same stream as the dashboard without opening a window.
fn check_next() -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let client = fleet_core::FleetClient::discover();
        let (tx, mut rx) = tokio::sync::mpsc::channel::<(usize, fleet_core::HostStatus)>(16);
        let read = async {
            let mut count = 0;
            while let Some((_, host)) = rx.recv().await {
                anyhow::ensure!(
                    host.transport == "simulation",
                    "Unexpected worker transport"
                );
                count += 1;
            }
            anyhow::ensure!(count > 0, "Empty simulation");
            Ok::<_, anyhow::Error>(count)
        };
        let (elapsed, count) = tokio::try_join!(client.stream_status(true, &[], tx), read)?;
        client.fetch_mutagen_issues().await?;
        println!("Fleet Next: {count} simulated hosts in {elapsed} ms");
        Ok(())
    })
}
