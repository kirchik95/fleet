//! Apply only to named workers with an existing mise installation.
use crate::{args, audit, client::*, launch};
use anyhow::{Result, bail, ensure};
use fleet_core::HostConfig;
use serde_json::{Value, json};

const MARKER: &str = "# Managed by `fleet toolchain`";
const STATUS: &str = include_str!("worker/toolchain.sh");
const INSTALL: &str = r#"export PATH="$HOME/.local/bin:$PATH"; cd "$HOME" && MISE_RUBY_COMPILE=false mise install --yes && mise reshim && mise ls"#;

fn report(name: &str, response: Result<String>, want: &str) -> Value {
    let mut row = json!({"name":name,"reachable":response.is_ok(),"error":null,"mise":null,"config":"missing","missing":[],"in_sync":false});
    let raw = match response {
        Ok(s) => s,
        Err(e) => {
            row["error"] = e.to_string().into();
            return row;
        }
    };
    if let Some(version) = raw.lines().find_map(|s| s.strip_prefix("MISE="))
        && version != "__MISSING__"
    {
        row["mise"] = version.split_whitespace().next().into();
    }
    if let Some((_, tail)) = raw.split_once("CFG_BEGIN\n")
        && let Some((config, _)) = tail.split_once("\nCFG_END")
    {
        row["config"] = if config.trim() == want.trim() {
            "current"
        } else if config.starts_with(MARKER) {
            "outdated"
        } else {
            "foreign"
        }
        .into();
    }
    if let Some((_, tail)) = raw.split_once("MISSING_BEGIN\n")
        && let Some(lines) = tail.strip_suffix("MISSING_END")
    {
        let missing: Vec<_> = lines
            .lines()
            .filter_map(|s| {
                let mut p = s.split_whitespace();
                Some(format!("{}@{}", p.next()?, p.next()?))
            })
            .collect();
        row["in_sync"] =
            json!(row["mise"].is_string() && row["config"] == "current" && missing.is_empty());
        row["missing"] = missing.into();
    }
    row
}

async fn install(c: &mut Client<'_>, host: &HostConfig, config: &str) -> Result<Value> {
    let script = format!(
        "force={}\nmarker={}\n{}",
        u8::from(c.a.get_flag("force")),
        quote(MARKER),
        include_str!("worker/configure.sh")
    );
    checked(capture(c.ssh(host, &script)?, Some(config.as_bytes()), 25).await?)?;
    let mut invocation = vec![
        "fleet-next-rs".into(),
        "--json".into(),
        "--allow-write".into(),
    ];
    for key in ["config", "ssh", "state-dir"] {
        if let Some(path) = c.path(key) {
            invocation.push(format!("--{key}"));
            invocation.push(path.to_string_lossy().to_string());
        }
    }
    if !c.session().is_empty() {
        invocation.extend(["--session".into(), c.session().into()]);
    }
    invocation.extend(
        [
            "run",
            "--host",
            &host.name,
            "--label",
            "toolchain",
            "--timeout",
            &number(c.a, "timeout", 3600).to_string(),
            "--tail",
            "40",
            "--no-profile",
            "--",
            INSTALL,
        ]
        .map(str::to_owned),
    );
    let args = args::command().try_get_matches_from(invocation)?;
    let mut nested = Client {
        mode: c.mode,
        monitor: c.monitor,
        a: args.subcommand().unwrap().1,
        json: true,
        stage: "validate",
        code: 1,
        extra: json!({}),
    };
    let mut body = Vec::new();
    let code = launch::run(&mut nested, "run", &mut body).await?;
    let job: Value = serde_json::from_slice(&body)?;
    let mut row = json!({"host":host.name,"exit_code":code,"job":job});
    if code == 0 {
        row["status"] = report(
            &host.name,
            c.remote(host, STATUS, 15).await.and_then(checked),
            config,
        );
    }
    Ok(row)
}

pub async fn run(c: &mut Client<'_>, out: Writer<'_>) -> Result<u8> {
    ensure!(
        !c.monitor.is_demo(),
        "Toolchains are disabled in simulation"
    );
    let names = args::strings(c.a, "hosts");
    let apply = value(c.a, "action") == "apply";
    if apply && names.is_empty() {
        c.code = 2;
        bail!("Specify the workers to configure")
    }
    let path = value(c.a, "file");
    let mut config = std::fs::read_to_string(path)?;
    ensure!(
        config.lines().next() == Some(MARKER),
        "Missing managed configuration marker"
    );
    if !config.ends_with('\n') {
        config.push('\n');
    }
    let mut rows = vec![];
    if apply {
        c.stage = "toolchain";
        for h in c.hosts(&names)? {
            let row = install(c, &h, &config).await?;
            let failed = row["exit_code"] != 0;
            rows.push(row);
            if failed {
                break;
            }
        }
    } else {
        for (h, r) in audit::batch(c, &names, STATUS, 15).await? {
            rows.push(report(&h, r, &config));
        }
    }
    let status = |row: &Value| {
        if apply {
            row["status"].clone()
        } else {
            row.clone()
        }
    };
    let ok = rows.iter().all(|r| status(r)["in_sync"] == true);
    if c.json {
        writeln!(out, "{}", json!({"ok":ok,"file":path,"hosts":rows}))?;
    } else {
        for row in &rows {
            let info = status(row);
            let name = row["host"].as_str().or(row["name"].as_str()).unwrap_or("");
            if info.is_null() {
                let (code, job) = (&row["exit_code"], &row["job"]);
                let id = job["job_id"].as_str().unwrap_or("unknown");
                writeln!(out, "{name}  install failed with code {code}, job {id}")?;
                for line in job["tail"].as_str().unwrap_or_default().lines() {
                    writeln!(out, "  {line}")?;
                }
                continue;
            }
            if let Some(error) = info["error"].as_str() {
                writeln!(out, "{name}  unavailable: {error}")?;
                continue;
            }
            writeln!(
                out,
                "{name}  config {}  in sync {}  missing {}",
                info["config"].as_str().unwrap_or("unknown"),
                info["in_sync"],
                info["missing"]
            )?;
        }
    }
    Ok(u8::from(!ok))
}
