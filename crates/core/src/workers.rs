//! Local settings shared by the real-worker CLI and desktop client.
use anyhow::{Context, Result, ensure};
use std::env;
use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub fn expand_local_path(path: &str) -> Result<PathBuf> {
    if path == "~" || path.starts_with("~/") {
        Ok(PathBuf::from(env::var_os("HOME").context("Missing HOME")?)
            .join(path.get(2..).unwrap_or("")))
    } else {
        Ok(PathBuf::from(path))
    }
}

/// Use the same physical directory for worker selection, access rules and transfer.
pub fn project_source(path: &str) -> Result<PathBuf> {
    let dir = expand_local_path(path)?
        .canonicalize()
        .context("Missing local directory")?;
    ensure!(
        dir.is_dir() && dir.file_name().is_some() && dir.to_str().is_some(),
        "Invalid source directory"
    );
    Ok(dir)
}

pub fn setting(key: &str) -> Option<String> {
    env::var(key)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

pub fn user_path(home: &Path, key: &str, default: &str) -> PathBuf {
    match setting(key) {
        None => home.join(default),
        Some(s) if s == "~" => home.to_owned(),
        Some(s) => s
            .strip_prefix("~/")
            .map(|p| home.join(p.trim_start_matches('/')))
            .unwrap_or_else(|| PathBuf::from(s)),
    }
}

/// All real clients use the same files, including the CLI embedded in the app.
pub struct WorkerPaths {
    pub catalog: PathBuf,
    pub state: PathBuf,
}

impl WorkerPaths {
    pub fn from_home(home: &Path) -> Self {
        Self {
            catalog: user_path(home, "FLEET_CONFIG", ".config/fleet/hosts.json"),
            state: user_path(home, "FLEET_STATE_DIR", ".local/state/fleet"),
        }
    }
}

pub fn executable(path: &OsStr, name: &str) -> Option<PathBuf> {
    env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|bin| {
            bin.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}
