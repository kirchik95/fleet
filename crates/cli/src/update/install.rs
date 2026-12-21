use super::release::{MAC, checked, verify_signature};
use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const APP: &str = "Fleet Next Live.app";
const INSTALLER: &str = include_str!("../../../../install.sh");
const LIVE_CHECK: &str = include_str!("../../../../Packaging/check-live.sh");

fn installer(dir: &Path, version: &str) -> Result<()> {
    // Use this client's installer, including its checks for managed links and running processes.
    fs::create_dir(dir.join("Packaging"))?;
    fs::write(
        dir.join("Cargo.toml"),
        format!("[workspace.package]\nversion = \"{version}\"\n"),
    )?;
    for (name, script) in [
        ("install.sh", INSTALLER),
        ("Packaging/check-live.sh", LIVE_CHECK),
    ] {
        let path = dir.join(name);
        fs::write(&path, script)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

pub(super) fn program(home: &Path) -> PathBuf {
    home.join(".local/bin/fleet")
}
pub(super) fn app(home: &Path) -> PathBuf {
    home.join("Applications").join(APP)
}

pub(super) struct Install {
    pub home: PathBuf,
    old: PathBuf,
    backup: PathBuf,
    managed_app: bool,
    next: String,
    cli: PathBuf,
}
impl Install {
    pub fn prepare(
        home: PathBuf,
        root: &Path,
        package: &Path,
        next: &str,
        handoff: bool,
    ) -> Result<Self> {
        let cli = program(&home);
        let old = cli
            .canonicalize()
            .context("Automatic updates require an installed Fleet CLI")?;
        ensure!(
            cli.is_symlink()
                && old.starts_with(home.join(".local/share/fleet/releases").canonicalize()?),
            "Not a managed Fleet installation"
        );
        ensure!(
            checked(Command::new(&old).arg("--version"))?
                == concat!("fleet ", env!("CARGO_PKG_VERSION")),
            "Installed CLI changed. Reopen Fleet."
        );
        let current = app(&home);
        let managed_app = MAC && current.is_dir();
        ensure!(
            !handoff
                || (managed_app
                    && fs::canonicalize(current.join("Contents/Resources/cli/fleet"))?
                        == std::env::current_exe()?.canonicalize()?),
            "Automatic updates require the installed app"
        );
        let backup = root.join("previous");
        let compat = backup.join("dist/compat");
        fs::create_dir_all(&compat)?;
        fs::copy(&old, compat.join("fleet"))?;
        let mut files = vec!["fleet"];
        if managed_app {
            ensure!(!current.is_symlink(), "Unexpected application link");
            verify_signature(&current)?;
            ensure!(
                fs::read(&old)? == fs::read(current.join("Contents/Resources/cli/fleet"))?,
                "App and CLI do not match"
            );
            checked(
                Command::new("/usr/bin/ditto")
                    .arg(&current)
                    .arg(compat.join(APP)),
            )?;
            files.extend([
                "Fleet Next Live.app/Contents/MacOS/FleetLive",
                "Fleet Next Live.app/Contents/Resources/cli/fleet",
            ]);
        }
        let mut sums = String::new();
        for f in files {
            let digest = crate::transfer::hex(Sha256::digest(fs::read(compat.join(f))?));
            sums.push_str(&format!("{digest}  {f}\n"));
        }
        fs::write(compat.join("SHA256SUMS"), sums)?;
        installer(&backup, env!("CARGO_PKG_VERSION"))?;
        installer(package, next)?;
        if managed_app {
            checked(
                Command::new(package.join("Packaging/check-live.sh"))
                    .arg(package.join("dist/compat")),
            )?;
        }
        Ok(Self {
            home,
            old,
            backup,
            managed_app,
            next: next.into(),
            cli,
        })
    }

    fn install(&self, dir: &Path, target: &str) -> Result<()> {
        let mut cmd = Command::new(dir.join("install.sh"));
        cmd.arg("--from-dist");
        if self.managed_app {
            cmd.arg("--app");
        }
        checked(&mut cmd)?;
        ensure!(
            checked(Command::new(&self.cli).arg("--version"))? == format!("fleet {target}"),
            "Installed CLI has the wrong version"
        );
        if self.managed_app {
            verify_signature(&app(&self.home))?;
            ensure!(
                fs::read(&self.cli)?
                    == fs::read(app(&self.home).join("Contents/Resources/cli/fleet"))?,
                "App and CLI differ"
            );
        }
        Ok(())
    }

    pub fn switch(&self, package: &Path, daemon: bool) -> Result<()> {
        ensure!(
            self.cli.canonicalize()? == self.old,
            "Installed version changed during update"
        );
        let control =
            |verb: &str| checked(Command::new(&self.cli).args(["daemon", verb, "--json"]));
        if daemon {
            control("stop")?;
        }
        let attempt = self.install(package, &self.next).and_then(|_| {
            if daemon {
                control("start")?;
            }
            Ok(())
        });
        if let Err(failure) = attempt {
            if daemon {
                let _ = control("stop");
            }
            let restore = if self.cli.canonicalize().ok().as_ref() == Some(&self.old)
                && (!self.managed_app || app(&self.home).is_dir())
            {
                Ok(())
            } else {
                self.install(&self.backup, env!("CARGO_PKG_VERSION"))
            };
            let restart = if daemon {
                control("start").map(|_| ())
            } else {
                Ok(())
            };
            restore
                .and(restart)
                .with_context(|| format!("Update failed ({failure}); check rollback and daemon"))?;
            bail!("Previous client retained: {failure}");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn executable(file: &Path, script: &str) {
        // Let a child write the file. A test in another thread can fork while this process
        // has the file open, and Linux refuses to run a file that is open for writing.
        let status = Command::new("/bin/sh")
            .args(["-c", "printf %s \"$2\" > \"$1\" && chmod 700 \"$1\"", "sh"])
            .arg(file)
            .arg(script)
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn failed_daemon_restart_restores_previous_link_and_restarts_old_service() {
        let folder = tempfile::tempdir().unwrap();
        let home = folder.path().canonicalize().unwrap();
        let old = home.join("old");
        let cli = home.join("fleet");
        let backup = home.join("backup");
        let package = home.join("package");
        fs::create_dir(&backup).unwrap();
        fs::create_dir(&package).unwrap();
        executable(
            &old,
            concat!(
                "#!/bin/sh\ncase \"$1\" in\n",
                "--version) echo 'fleet ",
                env!("CARGO_PKG_VERSION"),
                "';;\n",
                "daemon) echo \"$2\" >> \"$(dirname \"$0\")/service.log\";;\nesac\n"
            ),
        );
        executable(
            &home.join("new"),
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'fleet 1.0.0'; else exit 4; fi\n",
        );
        symlink(&old, &cli).unwrap();
        for (dir, bin) in [(&backup, "old"), (&package, "new")] {
            executable(
                &dir.join("install.sh"),
                &format!("#!/bin/sh\ncd \"$(dirname \"$0\")/..\" || exit 1\nln -sf {bin} fleet\n"),
            );
        }
        let install = Install {
            home: home.clone(),
            old: old.clone(),
            backup,
            managed_app: false,
            next: "1.0.0".into(),
            cli: cli.clone(),
        };
        let result = install.switch(&package, true);
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("Previous client retained")
        );
        assert_eq!(cli.canonicalize().unwrap(), old);
        assert_eq!(
            fs::read_to_string(home.join("service.log")).unwrap(),
            "stop\nstart\n"
        );
    }
}
