//! Opt-in per-user login item. Changing it never terminates the current monitor.
use crate::client::{Client, Writer, value};
use anyhow::{Context, Result, ensure};
use clap::{Arg, Command};
use serde_json::json;
use std::{fs, io::Write, path::Path};

const LABEL: &str = "io.github.kirchik95.fleet.monitor";

pub fn command() -> Command {
    Command::new("autostart")
        .about("macOS login setting for the installed daemon. Takes effect at next login")
        .arg(
            Arg::new("action")
                .value_parser(["status", "enable", "disable"])
                .default_value("status"),
        )
}

fn plist(home: &Path) -> Result<String> {
    let bin = home.join(".local/bin/fleet");
    let path = bin.to_str().context("Unsupported home directory")?;
    ensure!(
        !path.chars().any(char::is_control),
        "Invalid home directory"
    );
    let program = path
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{program}</string>
    <string>daemon</string>
    <string>serve</string>
  </array>
  <key>RunAtLoad</key><true/>
</dict>
</plist>
"#
    ))
}

fn apply(home: &Path, action: &str) -> Result<bool> {
    let dir = home.join("Library/LaunchAgents");
    let file = dir.join(format!("{LABEL}.plist"));
    ensure!(
        !home.join("Library").is_symlink() && !dir.is_symlink() && !file.is_symlink(),
        "Unexpected linked login item"
    );
    let content = plist(home)?;
    let installed = match fs::read_to_string(&file) {
        Ok(existing) => {
            ensure!(
                existing == content,
                "An unmanaged login item already exists"
            );
            true
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(e.into()),
    };
    match action {
        "enable" if !installed => {
            let bin = home.join(".local/bin/fleet");
            let path = bin.canonicalize().context("Install Fleet first")?;
            ensure!(
                path.starts_with(home.join(".local/share/fleet/releases").canonicalize()?)
                    && path.is_file(),
                "Expected the managed Fleet CLI"
            );
            fs::create_dir_all(&dir)?;
            let mut temp = tempfile::NamedTempFile::new_in(&dir)?;
            temp.write_all(content.as_bytes())?;
            temp.persist_noclobber(file)?;
            Ok(true)
        }
        "disable" if installed => {
            fs::remove_file(file)?;
            Ok(false)
        }
        _ => Ok(installed),
    }
}

pub fn run(c: &Client<'_>, out: Writer<'_>) -> Result<u8> {
    let home = std::env::var_os("HOME").context("Missing HOME")?;
    let home = Path::new(&home);
    let action = value(c.a, "action");
    let supported = cfg!(target_os = "macos");
    ensure!(supported || action == "status", "Login items require macOS");
    if action == "enable" {
        ensure!(
            c.monitor.path() == home.join(".config/fleet/hosts.json")
                && c.path("state-dir") == Some(home.join(".local/state/fleet").as_path())
                && c.path("ssh")
                    .is_some_and(|p| p == Path::new("ssh") || p == Path::new("/usr/bin/ssh")),
            "Login monitoring requires the default catalog, state and SSH"
        );
    }
    let enabled = supported && apply(home, action)?;
    c.emit(
        out,
        &json!({"ok":true,"supported":supported,"enabled":enabled}),
        if enabled {
            "Monitor starts at the next login"
        } else {
            "Login monitoring off"
        },
    )?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn managed_launch_agent_is_idempotent_and_does_not_replace_user_content() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("User & Test");
        let binary = home.join(".local/share/fleet/releases/test/fleet");
        fs::create_dir_all(binary.parent().unwrap()).unwrap();
        fs::write(&binary, "").unwrap();
        fs::create_dir_all(home.join(".local/bin")).unwrap();
        std::os::unix::fs::symlink(binary, home.join(".local/bin/fleet")).unwrap();
        assert!(!apply(&home, "status").unwrap());
        assert!(apply(&home, "enable").unwrap() && apply(&home, "enable").unwrap());
        let path = home.join(format!("Library/LaunchAgents/{LABEL}.plist"));
        assert!(fs::read_to_string(&path).unwrap().contains("&amp;"));
        #[cfg(target_os = "macos")]
        assert!(
            std::process::Command::new("/usr/bin/plutil")
                .arg("-lint")
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        assert!(!apply(&home, "disable").unwrap());
        fs::write(&path, "mine").unwrap();
        assert!(apply(&home, "disable").is_err());
        assert!(apply(&home, "enable").is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), "mine");
    }
}
