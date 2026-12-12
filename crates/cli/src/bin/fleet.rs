//! Real worker entry point. Renaming the preview executable cannot activate this mode.
fn main() -> std::process::ExitCode {
    fleet_next_rs::start(fleet_next_rs::Mode::Fleet)
}
