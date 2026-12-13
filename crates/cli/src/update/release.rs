//! Fetch only stable releases from the Fleet repository. Never execute an installer
//! from the download. The extraction and install steps use fixed local programs.
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const API: &str = "https://api.github.com/repos/kirchik95/fleet/releases/latest";
const DOWNLOAD: &str = "https://github.com/kirchik95/fleet/releases/download";
#[cfg(target_os = "macos")]
pub const MAC: bool = true;
#[cfg(not(target_os = "macos"))]
pub const MAC: bool = false;

pub(super) fn version(s: &str) -> Result<[u32; 3]> {
    let mut parts = s.split('.');
    let mut result = [0; 3];
    for n in &mut result {
        let v = parts.next().context("Incomplete Fleet version")?;
        *n = v
            .parse::<u32>()
            .context("Expected a stable Fleet version")?;
        ensure!(v == n.to_string(), "Unexpected Fleet version");
    }
    ensure!(parts.next().is_none(), "Expected a stable Fleet version");
    Ok(result)
}

#[derive(Deserialize)]
struct Metadata {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}
#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    digest: Option<String>,
}

pub(super) struct Release {
    pub tag: String,
    pub digest: String,
    size: u64,
    name: String,
    dir: String,
}

pub(super) fn checked(cmd: &mut Command) -> Result<String> {
    let out = cmd.output().context("Start release tool")?;
    ensure!(
        out.status.success(),
        "{}: {}",
        cmd.get_program().to_string_lossy(),
        String::from_utf8_lossy(&out.stderr)
            .trim()
            .chars()
            .take(400)
            .collect::<String>()
    );
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn curl(url: &str, max: u64, seconds: u32) -> Command {
    let mut cmd = Command::new("/usr/bin/curl");
    cmd.args([
        "-q",
        "--fail",
        "--silent",
        "--show-error",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--location",
        "--max-redirs",
        "4",
        "--connect-timeout",
        "8",
        "--max-time",
        &seconds.to_string(),
        "--max-filesize",
        &max.to_string(),
        "-A",
        "fleet-updater",
        "--url",
        url,
    ]);
    cmd
}

fn verify_digest(bytes: &[u8], expected: &str) -> Result<()> {
    ensure!(
        crate::transfer::hex(Sha256::digest(bytes)) == expected,
        "Release checksum mismatch"
    );
    Ok(())
}

pub(super) fn manifest_digest(dir: &Path, key: &str) -> Result<String> {
    let sum = fs::read_to_string(dir.join("SHA256SUMS"))?;
    let suffix = format!("  {key}");
    let mut rows = sum.lines().filter_map(|line| line.strip_suffix(&suffix));
    let hash = rows.next().context("Missing SHA-256 entry")?;
    ensure!(
        rows.next().is_none() && hash.len() == 64 && hash.bytes().all(|c| c.is_ascii_hexdigit()),
        "Invalid SHA-256 entry"
    );
    Ok(hash.to_owned())
}

pub(super) fn payload(dir: &Path, key: &str) -> Result<Vec<u8>> {
    let path = dir.join(key);
    ensure!(
        path.canonicalize()? == path && path.is_file(),
        "Unexpected update path"
    );
    let bytes = fs::read(&path)?;
    verify_digest(&bytes, &manifest_digest(dir, key)?)?;
    Ok(bytes)
}

impl Release {
    pub fn latest() -> Result<Self> {
        let kind = match (std::env::consts::OS, std::env::consts::ARCH) {
            ("macos", "aarch64") => "macos-arm64",
            ("linux", "x86_64") => "linux-x86_64",
            _ => bail!("No Fleet release archive for this platform"),
        };
        let raw = checked(&mut curl(API, 1024 * 1024, 18))?;
        Self::parse(&raw, kind)
    }
    fn parse(raw: &str, kind: &str) -> Result<Self> {
        let meta: Metadata = serde_json::from_str(raw)?;
        ensure!(!meta.draft && !meta.prerelease, "Not a stable release");
        let tag = meta
            .tag_name
            .strip_prefix('v')
            .context("Expected a v-prefixed release tag")?
            .to_owned();
        version(&tag)?;
        let dir = format!("fleet-{tag}-{kind}");
        let ext = if kind == "macos-arm64" {
            "zip"
        } else {
            "tar.gz"
        };
        let name = format!("{dir}.{ext}");
        let mut matches = meta.assets.iter().filter(|a| a.name == name);
        let asset = matches
            .next()
            .context("Release has no archive for this computer")?;
        ensure!(
            matches.next().is_none() && (1..=128 * 1024 * 1024).contains(&asset.size),
            "Unexpected release archive"
        );
        let digest = asset
            .digest
            .as_deref()
            .and_then(|d| d.strip_prefix("sha256:"))
            .context("Missing GitHub archive digest")?
            .to_owned();
        ensure!(
            digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
            "Invalid release digest"
        );
        Ok(Self {
            tag,
            name,
            dir,
            digest,
            size: asset.size,
        })
    }
    pub fn download(&self, temp: &Path) -> Result<PathBuf> {
        let file = temp.join(&self.name);
        let url = format!("{DOWNLOAD}/v{}/{}", self.tag, self.name);
        checked(curl(&url, self.size, 600).arg("-o").arg(&file))?;
        ensure!(
            file.metadata()?.len() == self.size,
            "Incomplete Fleet archive"
        );
        verify_digest(&fs::read(&file)?, &self.digest)?;
        let dir = temp.join(&self.dir);
        if MAC {
            checked(
                Command::new("/usr/bin/unzip")
                    .current_dir(temp)
                    .args(["-qq"])
                    .arg(&file)
                    .arg(format!("{}/dist/*", self.dir)),
            )?;
        } else {
            checked(
                Command::new("/usr/bin/tar")
                    .current_dir(temp)
                    .arg("-xzf")
                    .arg(&file)
                    .arg(format!("{}/dist", self.dir)),
            )?;
        }
        let dist = dir.join("dist");
        payload(&dist.join("compat"), "fleet")?;
        for p in ["linux-x86_64", "macos-arm64"] {
            payload(&dist.join("agents"), &format!("{p}/fleet-agent"))?;
        }
        if MAC {
            let app = dist.join("compat/Fleet Next Live.app");
            payload(
                &dist.join("compat"),
                "Fleet Next Live.app/Contents/MacOS/FleetLive",
            )?;
            payload(
                &dist.join("compat"),
                "Fleet Next Live.app/Contents/Resources/cli/fleet",
            )?;
            verify_signature(&app)?;
        }
        Ok(dir)
    }
}

pub(super) fn verify_signature(app: &Path) -> Result<()> {
    checked(
        Command::new("/usr/bin/codesign")
            .args([
                "--verify",
                "--strict",
                "--deep",
                "-R=identifier \"io.github.kirchik95.fleet.next.live\"",
            ])
            .arg(app),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stable_tags_exact_artifact_and_digest_are_required() {
        assert!(version("0.10.0").unwrap() > version("0.9.9").unwrap());
        for v in [
            "1.2",
            "1.2.3-beta",
            "../0.7.0",
            "1.2.03",
            "-1.0.2",
            "0.1.0+a",
        ] {
            assert!(version(v).is_err());
        }
        let hash = crate::transfer::hex(Sha256::digest(b"ok"));
        let m=serde_json::json!({
            "tag_name":"v1.0.0", "prerelease":false, "draft":false,
            "assets":[{"name":"fleet-1.0.0-macos-arm64.zip","digest":format!("sha256:{hash}"),"size":2}]
        }).to_string();
        let parse = |s: &str| Release::parse(s, "macos-arm64");
        let release = parse(&m).unwrap();
        verify_digest(b"ok", &release.digest).unwrap();
        assert!(verify_digest(b"changed", &release.digest).is_err());
        assert!(parse(&m.replace("false", "true")).is_err());
        assert!(parse(&m.replace("macos-arm64", "x86")).is_err());
        assert!(parse(&m.replace("sha256:", "md5:")).is_err());
    }
}
