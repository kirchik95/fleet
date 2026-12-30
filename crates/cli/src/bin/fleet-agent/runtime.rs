use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;
use tokio::process::Command;
use tokio::signal::unix::{SignalKind, signal};
use tokio::time::{sleep, timeout};

pub fn signal_group(pid: u32, signal: i32) {
    if let Ok(group) = i32::try_from(pid)
        && group > 1
    {
        // SAFETY: this is the process group of the child we just spawned.
        unsafe {
            libc::killpg(group, signal);
        }
    }
}

// Only a new runner creates this file. Older runners and untracked commands
// have no such channel and must not leave new files on the worker.
fn report_failure(pgid: &str, outcome: &str) {
    if !pgid.is_empty()
        && let Ok(mut file) = OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(format!("{pgid}.outcome"))
    {
        let _ = file.write_all(outcome.as_bytes());
    }
}

pub async fn supervise(seconds: u64, pgid: &str, command: &str) -> Result<ExitCode> {
    let mut term = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut hangup = signal(SignalKind::hangup())?;
    let mut cmd = Command::new("/bin/sh");
    cmd.arg("-c").arg(command).kill_on_drop(true);
    // SAFETY: only async-signal-safe system calls run between fork and exec.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            for sig in [libc::SIGHUP, libc::SIGINT, libc::SIGQUIT, libc::SIGTERM] {
                libc::signal(sig, libc::SIG_DFL);
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn()?;
    let pid = child.id().context("Missing child process ID")?;
    if !pgid.is_empty() {
        let written = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(pgid)
            .and_then(|mut file| write!(file, "{pid}"));
        if let Err(e) = written {
            signal_group(pid, libc::SIGKILL);
            child.wait().await?;
            return Err(e.into());
        }
    }
    let code = tokio::select! {
        result = child.wait() => {
            let status = result?;
            if !status.success() {
                report_failure(pgid, "command");
            }
            return Ok(ExitCode::from(status.code().unwrap_or_else(||128 + status.signal().unwrap_or(1)) as u8))
        },
        _ = sleep(Duration::from_secs(seconds)), if seconds != 0 => {
            report_failure(pgid, "timeout");
            eprintln!("[fleet] timeout after {seconds} s");
            124
        },
        _ = term.recv() => 143,
        _ = interrupt.recv() => 130,
        _ = hangup.recv() => 129,
    };
    signal_group(pid, libc::SIGTERM);
    let grace = if pgid.is_empty() { 2 } else { 10 };
    let expired = timeout(Duration::from_secs(grace), child.wait())
        .await
        .is_err();
    // Descendants can outlive a shell which exits immediately on SIGTERM.
    signal_group(pid, libc::SIGKILL);
    if expired {
        child.wait().await?;
    }
    Ok(ExitCode::from(code))
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Artifact {
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

pub fn artifacts(root: &Path) -> Result<Vec<Artifact>> {
    ensure!(
        root.symlink_metadata()?.is_dir(),
        "Expected an artifact directory"
    );
    let mut files = Vec::new();
    let mut dirs = vec![root.to_owned()];
    let mut buf = vec![0_u8; 65536];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let ty = entry.file_type()?;
            if ty.is_dir() {
                dirs.push(entry.path());
            } else if ty.is_file() {
                let mut file = File::options()
                    .read(true)
                    .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                    .open(entry.path())?;
                ensure!(file.metadata()?.is_file(), "Artifact changed type");
                let mut digest = Sha256::new();
                let mut size = 0;
                loop {
                    let n = file.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    digest.update(&buf[..n]);
                    size += n as u64;
                }
                files.push(Artifact {
                    path: entry
                        .path()
                        .strip_prefix(root)?
                        .to_str()
                        .context("Non-UTF-8 artifact path")?
                        .to_owned(),
                    size,
                    sha256: crate::stage::hex(digest.finalize()),
                });
            }
        }
    }
    files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hashes_nested_files_and_ignores_links() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir(root.join("sub")).unwrap();
        fs::write(root.join("sub/данные \"1\""), b"abc").unwrap();
        std::os::unix::fs::symlink(".", root.join("loop")).unwrap();
        std::os::unix::fs::symlink("sub/данные \"1\"", root.join("alias")).unwrap();
        let items = artifacts(root).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].path, "sub/данные \"1\"");
        assert_eq!(items[0].size, 3);
        assert_eq!(
            items[0].sha256,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(artifacts(&root.join("loop")).is_err());
    }
}
