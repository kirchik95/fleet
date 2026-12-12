//! Fleet Next never resolves the installed fleet command or its configuration.
use anyhow::{Context, Result, ensure};
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

pub(crate) fn next_config_dir() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    home.join(".config/fleet-next")
}

fn cli_location(executable: &Path) -> PathBuf {
    if let Some(dir) = executable.parent()
        && dir.ends_with("Contents/MacOS")
    {
        return dir.with_file_name("Resources").join("cli/fleet-next");
    }
    // Use the sibling Cargo binary when built. Unit tests can run without the CLI package.
    let mut dir = executable.parent().unwrap_or(Path::new("."));
    if dir.ends_with("deps") {
        dir = dir.parent().unwrap_or(dir);
    }
    let native = dir.join("fleet-next-rs");
    if native.is_file() {
        return native;
    }
    // Development fallback only. A packaged app with missing resources must fail closed.
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../cli/fleet-next")
}

pub(crate) fn next_cli() -> PathBuf {
    std::env::current_exe()
        .map(|path| cli_location(&path))
        .unwrap_or_else(|_| PathBuf::from("/nonexistent/fleet-next"))
}

pub fn initialize_next() -> Result<()> {
    ensure!(next_cli().is_file(), "Fleet Next simulator is missing");
    ensure_catalog(&next_config_dir())
}

pub(crate) fn ensure_catalog(dir: &Path) -> Result<()> {
    ensure!(dir.is_absolute(), "Fleet Next requires an absolute HOME");
    ensure!(!dir.is_symlink(), "Refusing a linked simulator directory");
    let path = dir.join("hosts.json");
    ensure!(!path.is_symlink(), "Refusing a linked simulator catalog");
    if path.is_file() {
        return Ok(());
    }
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(dir)?;
    // The app and independent CLI processes can open a fresh demo at the same time.
    let mut seed = tempfile::NamedTempFile::new_in(dir)?;
    seed.write_all(include_bytes!("../../../cli/next-hosts.json"))?;
    if let Err(e) = seed.persist_noclobber(&path)
        && (e.error.kind() != ErrorKind::AlreadyExists || path.is_symlink() || !path.is_file())
    {
        return Err(e.error).context("Create Fleet Next catalog");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bundle_uses_its_private_command_even_if_missing() {
        let path = Path::new("/test/Fleet Next.app/Contents/MacOS/FleetNext");
        assert_eq!(
            cli_location(path),
            Path::new("/test/Fleet Next.app/Contents/Resources/cli/fleet-next")
        );
    }
}
