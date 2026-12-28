use std::process::Command;

pub fn reduce_motion() -> bool {
    objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

/// Blocks until Terminal answers. macOS can ask the user for permission first.
pub fn open_ssh_in_terminal(ssh_host: &str) -> Result<(), String> {
    let clean = ssh_host.replace(['"', '\\'], "");
    let script =
        format!("tell application \"Terminal\"\n  activate\n  do script \"ssh {clean}\"\nend tell");
    match Command::new("osascript").args(["-e", &script]).output() {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => Err(String::from_utf8_lossy(&out.stderr).trim().to_owned()),
        Err(error) => Err(error.to_string()),
    }
}

/// Without Rex, open Terminal. Blocks like `open_ssh_in_terminal`.
pub fn open_rex_for_host(ssh_host: &str) -> Result<(), String> {
    let status = Command::new("open").args(["-a", "Rex"]).status();
    if status.is_ok_and(|s| s.success()) {
        Ok(())
    } else {
        open_ssh_in_terminal(ssh_host)
    }
}
