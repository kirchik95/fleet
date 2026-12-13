//! Run both CLI profiles against isolated workers using their actual executables.
#![cfg(unix)]

fn check(script: &str, binary: &str) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../cli/tests")
        .join(script);
    let result = std::process::Command::new("python3")
        .arg("-B")
        .arg(path)
        .arg(binary)
        .output()
        .expect("run offline compatibility tests");
    assert!(
        result.status.success(),
        "{script}: {}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn python_reference_matches_rust_on_local_workers() {
    check("compare_native.py", env!("CARGO_BIN_EXE_fleet-next-rs"));
}

#[test]
fn installed_commands_skills_and_shared_history() {
    check("compatibility.py", env!("CARGO_BIN_EXE_fleet"));
}

#[test]
fn live_daemon_with_local_workers() {
    check("daemon.py", env!("CARGO_BIN_EXE_fleet"));
}
