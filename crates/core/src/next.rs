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
    // Cargo development builds only. A packaged app with missing resources must fail closed.
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../cli/fleet-next")
}

pub(crate) fn next_cli() -> PathBuf {
    std::env::current_exe()
        .map(|path| cli_location(&path))
        .unwrap_or_else(|_| PathBuf::from("/nonexistent/fleet-next"))
}

pub fn initialize_next() -> Result<()> {
    let dir = next_config_dir();
    ensure!(dir.is_absolute(), "Fleet Next requires an absolute HOME");
    ensure!(next_cli().is_file(), "Fleet Next simulator is missing");
    ensure!(!dir.is_symlink(), "Refusing a linked simulator directory");
    let mut builder = fs::DirBuilder::new();
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        builder.mode(0o700);
        options.mode(0o600);
    }
    builder.recursive(true).create(&dir)?;
    let path = dir.join("hosts.json");
    ensure!(!path.is_symlink(), "Refusing a linked simulator catalog");
    match options.create_new(true).write(true).open(&path) {
        Ok(mut file) => file.write_all(include_bytes!("../../../cli/next-hosts.json"))?,
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e).context("Create Fleet Next catalog"),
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
