//! Exercise the built binary, not a second implementation of its argument parser.
#[cfg(unix)]
#[test]
fn python_reference_matches_rust_on_local_workers() {
    let script =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../cli/tests/compare_native.py");
    let result = std::process::Command::new("python3")
        .arg("-B")
        .arg(script)
        .arg(env!("CARGO_BIN_EXE_fleet-next-rs"))
        .output()
        .expect("run offline compatibility tests");
    assert!(
        result.status.success(),
        "{}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}
