use super::batch;
use crate::{args, client::*};
use anyhow::{Result, bail, ensure};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use tokio::process::Command;

const TOOLS: &[&str] = &[
    "node",
    "yarn",
    "pnpm",
    "bun",
    "uv",
    "ruby",
    "bundle",
    "cargo",
    "rg",
    "jq",
    "git",
    "rsync",
    "docker",
    "psql",
    "redis-cli",
    "gh",
    "glab",
];

async fn local_check(c: &Client<'_>) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let src = dir.path().join("input");
    let dst = dir.path().join("output");
    fs::create_dir_all(src.join("sub"))?;
    fs::create_dir(&dst)?;
    fs::write(src.join("sub/f"), "abc")?;
    fs::write(src.join(".env"), "test")?;
    for (flags, input) in [
        (&["--files-from=-", "--from0"][..], Some(&b"sub/f\0"[..])),
        (&["--delete", "--exclude", ".env*"][..], None),
        (&["--dry-run", "--out-format=%n"][..], None),
    ] {
        let mut cmd = Command::new(c.rsync());
        cmd.args(["-az", "--stats"])
            .args(flags)
            .arg(format!("{}/", src.display()))
            .arg(&dst);
        let r = capture(cmd, input, 10).await?;
        if !r.status.success() {
            bail!("{} {}", text(&r.stderr), text(&r.stdout))
        }
        ensure!(
            dst.join("sub/f").is_file() && !dst.join(".env").exists(),
            "rsync filter failure"
        );
        if input.is_some() {
            fs::write(dst.join("stale"), "stale")?;
        }
    }
    ensure!(!dst.join("stale").exists(), "rsync --delete failed");
    Ok(())
}
async fn local(c: &Client<'_>) -> Value {
    let mut cmd = Command::new(c.rsync());
    cmd.arg("--version");
    let raw = capture(cmd, None, 5)
        .await
        .and_then(checked)
        .unwrap_or_default();
    let version = raw
        .lines()
        .next()
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let result = local_check(c).await;
    let advisory = (result.is_ok() && raw.to_ascii_lowercase().contains("openrsync"))
        .then_some("Apple openrsync is slow on large --files-from syncs; install GNU rsync (brew install rsync)");
    let mut info = json!({"binary":c.rsync(),"version":version,"ok":result.is_ok(),"error":result.err().map(|e|e.to_string())});
    if let Some(tip) = advisory {
        info["advisory"] = tip.into();
    }
    info
}
pub async fn run(c: &Client<'_>, out: Writer<'_>) -> Result<u8> {
    let names = args::strings(c.a, "hosts");
    let (responses, rsync) = tokio::join!(
        batch(
            c,
            &names,
            include_str!("../worker/doctor.sh"),
            number(c.a, "timeout", 8)
        ),
        local(c)
    );
    let version = Regex::new(r"(\d+\.\d+(\.\d+)?)")?;
    let mut rows = vec![];
    let mut missing = json!({});
    let mut versions: BTreeMap<&str, BTreeMap<String, String>> = BTreeMap::new();
    for (name, result) in responses? {
        let raw = match result {
            Ok(s) => s,
            Err(e) => {
                rows.push(json!({"name":name,"reachable":false,"tools":{},"error":e.to_string()}));
                continue;
            }
        };
        let values: BTreeMap<_, _> = raw
            .lines()
            .filter_map(|s| s.split_once('='))
            .map(|(k, v)| (k, v.trim()))
            .collect();
        let daemon = values.get("docker_daemon").copied().unwrap_or("none");
        let mut absent = vec![];
        let mut tools = json!({});
        for &tool in TOOLS {
            let v = values.get(tool).copied().unwrap_or("");
            if v == "__MISSING__" || v.is_empty() {
                tools[tool] = json!({"installed":false,"version":null,"raw":""});
                absent.push(tool);
            } else {
                let ver = version
                    .find(v)
                    .map(|m| m.as_str())
                    .unwrap_or_else(|| v.split_whitespace().next().unwrap_or("ok"));
                tools[tool] = json!({"installed":true,"version":ver,"raw":v});
                if tool == "docker" {
                    tools[tool]["daemon"] = daemon.into();
                }
                versions
                    .entry(tool)
                    .or_default()
                    .insert(name.clone(), ver.into());
            }
        }
        if !absent.is_empty() {
            missing[&name] = json!(absent);
        }
        rows.push(
            json!({"name":name,"reachable":true,"error":null,"docker_daemon":daemon,"tools":tools}),
        );
    }
    versions.retain(|k, v| {
        *k != "rsync"
            && v.values()
                .map(|s| s.split('.').take(2).collect::<Vec<_>>())
                .collect::<BTreeSet<_>>()
                .len()
                > 1
    });
    let data = json!({"ok":true,"hosts":rows,"tools":TOOLS,"client":{"rsync":rsync},"drift":versions,"missing":missing});
    if c.json {
        writeln!(out, "{data}")?;
    } else {
        writeln!(
            out,
            "Local rsync: {} {}",
            rsync["version"].as_str().unwrap_or(""),
            if rsync["ok"] == true { "OK" } else { "FAILED" }
        )?;
        if let Some(error) = rsync["error"].as_str() {
            writeln!(out, "{error}")?;
        }
        if let Some(advisory) = rsync["advisory"].as_str() {
            writeln!(out, "  tip: {advisory}")?;
        }
        for row in rows {
            writeln!(
                out,
                "{}  {}",
                row["name"].as_str().unwrap_or("?"),
                row["error"].as_str().unwrap_or("")
            )?;
            if row["reachable"] == true {
                for tool in TOOLS {
                    writeln!(
                        out,
                        "  {tool:<14} {}",
                        row["tools"][tool]["version"].as_str().unwrap_or("missing")
                    )?;
                }
            }
        }
        for (tool, v) in versions {
            writeln!(out, "Drift {tool} {v:?}")?;
        }
    }
    Ok(0)
}
