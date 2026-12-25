fn main() -> anyhow::Result<()> {
    #[cfg(feature = "screenshots")]
    if std::env::args().nth(1).as_deref() == Some("--screenshots") {
        let out = std::env::args_os()
            .nth(2)
            .ok_or_else(|| anyhow::anyhow!("Specify an empty output directory"))?;
        // Optional name prefixes, such as `map menu`, limit the export to some views.
        let only = std::env::args().skip(3).collect();
        return fleet_app::screenshots::export(std::path::PathBuf::from(out), only);
    }
    anyhow::ensure!(
        !std::env::args().any(|arg| arg == "--check-live"),
        "Use FleetLive to check real workers"
    );
    fleet_core::initialize_next()?;
    if std::env::args().any(|arg| arg == "--check-next") {
        return check_next();
    }
    fleet_app::run(fleet_core::FleetClient::discover());
    Ok(())
}

/// Exercise the dashboard's native status stream without opening a window.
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
        println!("Fleet Next (Rust): {count} simulated hosts in {elapsed} ms");
        Ok(())
    })
}
