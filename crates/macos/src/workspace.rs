use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSPasteboard, NSPasteboardTypeString};
use objc2_foundation::NSString;
use std::path::Path;
use std::process::Command;

pub fn reduce_motion() -> bool {
    objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

pub fn activate_app() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
}

pub fn copy_to_clipboard(text: &str) {
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    unsafe {
        pb.setString_forType(&NSString::from_str(text), NSPasteboardTypeString);
    }
}

pub fn open_ssh_in_terminal(ssh_host: &str) {
    let clean = ssh_host.replace(['"', '\\'], "");
    let script =
        format!("tell application \"Terminal\"\n  activate\n  do script \"ssh {clean}\"\nend tell");
    let _ = Command::new("osascript").args(["-e", &script]).spawn();
}

pub fn open_rex_for_host(rex_host: Option<&str>, ssh_host: &str) {
    // Try activating Rex.app first; if not installed, fall back to SSH in Terminal.
    let status = Command::new("open").args(["-a", "Rex"]).status();
    if status.is_ok_and(|s| s.success()) {
        return;
    }
    let _ = rex_host;
    open_ssh_in_terminal(ssh_host);
}

/// Opens a text/config file (such as `hosts.json`) in the user's default editor.
pub fn open_file_in_editor(path: &Path) {
    let status = Command::new("open").arg("-t").arg(path).status();
    if status.is_ok_and(|s| s.success()) {
        return;
    }
    let _ = Command::new("open").arg(path).spawn();
}
