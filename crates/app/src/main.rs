fn main() -> anyhow::Result<()> {
    fleet_core::initialize_next()?;
    fleet_app::run();
    Ok(())
}
