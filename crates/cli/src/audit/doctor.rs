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
/// Compare catalog labels with the worker's evidence. Advice only: the catalog stays unchanged.
/// Labels such as `vpn`, `heavy-ram` or a project name express the operator's intent, so they
/// are listed as unchecked.
fn labels(catalog: &[String], seen: &BTreeMap<&str, &str>) -> Value {
    let evidence = |key: &str| seen.get(key).copied().unwrap_or("unknown");
    let (os, arch) = (evidence("label_os"), evidence("label_arch"));
    let equals = |actual: &str, wanted: &str| match actual {
        "unknown" => "unknown",
        v if v == wanted => "yes",
        _ => "no",
    };
    let docker = match evidence("docker_daemon") {
        "up" => "yes",
        "down" | "none" => "no",
        _ => "unknown",
    };
    let checks = [
        (
            "linux",
            equals(os, "linux"),
            format!("the worker runs {os}"),
        ),
        (
            "macos",
            equals(os, "macos"),
            format!("the worker runs {os}"),
        ),
        ("arm64", equals(arch, "arm64"), format!("the CPU is {arch}")),
        (
            "x86_64",
            equals(arch, "x86_64"),
            format!("the CPU is {arch}"),
        ),
        ("docker", docker, "the Docker daemon does not answer".into()),
        (
            "pg",
            evidence("label_pg"),
            "PostgreSQL does not answer on 127.0.0.1:5432".into(),
        ),
        (
            "redis",
            evidence("label_redis"),
            "Redis does not answer on 127.0.0.1:6379".into(),
        ),
        (
            "k8s",
            evidence("label_k8s"),
            "kubectl or its current context is missing".into(),
        ),
        (
            "playwright",
            evidence("label_playwright"),
            "no Playwright browser is installed".into(),
        ),
    ];
    let has = |label: &str| catalog.iter().any(|c| c.trim().eq_ignore_ascii_case(label));
    let mut wrong = vec![];
    let mut missing = vec![];
    for (label, state, reason) in &checks {
        match (has(label), *state) {
            (true, "no") => wrong.push(json!({"label":label,"reason":reason})),
            (false, "yes") => missing.push(*label),
            _ => (),
        }
    }
    let unchecked: Vec<_> = catalog
        .iter()
        .map(|c| c.trim().to_ascii_lowercase())
        .filter(|c| {
            !checks
                .iter()
                .any(|(label, state, _)| c == label && *state != "unknown")
        })
        .collect();
    json!({"wrong":wrong,"missing":missing,"unchecked":unchecked})
}
pub async fn run(c: &Client<'_>, out: Writer<'_>) -> Result<u8> {
    let names = args::strings(c.a, "hosts");
    let hosts = c.hosts(&names)?;
    // Custom keys are allowed in the catalog. Only a likely misspelling gets a hint.
    for host in &hosts {
        for (key, known) in host.misspelled_keys() {
            eprintln!(
                "fleet: hosts.json: worker {} has an unknown key \"{key}\". Did you mean \"{known}\"?",
                host.name
            );
        }
    }
    let catalog: BTreeMap<_, _> = hosts
        .into_iter()
        .map(|h| (h.name, h.capabilities))
        .collect();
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
            json!({"name":name,"reachable":true,"error":null,"docker_daemon":daemon,"tools":tools,
                "labels":labels(catalog.get(&name).map_or(&[], Vec::as_slice), &values)}),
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
                let labels = &row["labels"];
                for item in labels["wrong"].as_array().into_iter().flatten() {
                    writeln!(
                        out,
                        "  Wrong label {}: {}",
                        item["label"].as_str().unwrap_or("?"),
                        item["reason"].as_str().unwrap_or("")
                    )?;
                }
                for (title, key) in [
                    ("Labels to consider", "missing"),
                    ("Labels not checked", "unchecked"),
                ] {
                    let list: Vec<_> = labels[key]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .collect();
                    if !list.is_empty() {
                        writeln!(out, "  {title}: {}", list.join(", "))?;
                    }
                }
            }
        }
        for (tool, v) in versions {
            writeln!(out, "Drift {tool} {v:?}")?;
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(catalog: &[&str], seen: &[(&'static str, &'static str)]) -> Value {
        let catalog: Vec<_> = catalog.iter().map(|s| s.to_string()).collect();
        labels(&catalog, &seen.iter().copied().collect())
    }

    #[test]
    fn labels_need_evidence_before_they_are_reported() {
        let mac = [
            ("label_os", "macos"),
            ("label_arch", "arm64"),
            ("docker_daemon", "down"),
            ("label_pg", "no"),
            ("label_redis", "yes"),
            ("label_k8s", "no"),
            ("label_playwright", "yes"),
        ];
        let r = check(&["macOS", "x86_64", "docker", "pg", "redis", "lms"], &mac);
        let wrong: Vec<_> = r["wrong"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| &w["label"])
            .collect();
        assert_eq!(wrong, ["x86_64", "docker", "pg"]);
        assert_eq!(r["wrong"][0]["reason"], "the CPU is arm64");
        assert_eq!(r["missing"], json!(["arm64", "playwright"]));
        assert_eq!(r["unchecked"], json!(["lms"]));
    }

    #[test]
    fn unclear_or_absent_evidence_never_accuses_or_suggests() {
        // A container may serve the port. An older worker script prints no evidence at all.
        let r = check(
            &["pg"],
            &[("label_pg", "unknown"), ("label_redis", "unknown")],
        );
        assert_eq!(r, json!({"wrong":[],"missing":[],"unchecked":["pg"]}));
        let r = check(&["linux", "docker"], &[]);
        assert_eq!(
            r,
            json!({"wrong":[],"missing":[],"unchecked":["linux","docker"]})
        );
    }
}
