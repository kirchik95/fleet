//! Optional background launcher. Never send text to a user's existing pane.
use crate::client::{Client, capture, checked};
use anyhow::{Context, Result};
use fleet_core::{HostConfig, hosts_config::validate_ssh_target};
use serde_json::Value;
use tokio::process::Command;

pub fn requested(c: &Client<'_>, host: &HostConfig) -> bool {
    c.a.get_flag("bg")
        && !c.a.get_flag("no-rex")
        && c.path("rex-bin").is_some()
        && !host.rex.is_empty()
        && validate_ssh_target(&host.rex).is_ok()
}
async fn invoke(c: &Client<'_>, host: &HostConfig, args: &[&str]) -> Result<String> {
    let mut cmd = Command::new(c.path("rex-bin").context("Missing Rex executable")?);
    cmd.args(["-S", &host.rex, "--timeout", "5s"]).args(args);
    checked(capture(cmd, None, 7).await?)
}

async fn start(c: &Client<'_>, h: &HostConfig, id: &str, label: &str) -> Result<Value> {
    let sessions: Value = serde_json::from_str(&invoke(c, h, &["session", "ls", "--json"]).await?)?;
    if !sessions["sessions"]
        .as_array()
        .is_some_and(|v| v.iter().any(|s| s["label"] == "fleet"))
    {
        invoke(c, h, &["session", "new", "fleet", "--json"]).await?;
    }
    let raw = invoke(
        c,
        h,
        &[
            "run",
            "-s",
            "fleet",
            "--focus=false",
            "--label",
            &format!("{label} ({})", &id[..6]),
            "--json",
            "--",
            "sh",
            "-c",
            &format!(r#"exec sh "$HOME/.local/state/fleet/logs/{id}.run.sh""#),
        ],
    )
    .await?;
    let data: Value = serde_json::from_str(&raw).unwrap_or_default();
    Ok(data["block_ids"]
        .get(0)
        .or_else(|| data.get("block_id"))
        .or_else(|| data.get("id"))
        .cloned()
        .unwrap_or_default())
}

pub async fn launch(c: &Client<'_>, h: &HostConfig, id: &str, answer: &mut Value) -> Result<()> {
    if let Ok(block) = start(c, h, id, answer["label"].as_str().unwrap_or("job")).await {
        answer["launched_via"] = "rex".into();
        answer["rex_session"] = "fleet".into();
        answer["rex_block"] = block;
    } else {
        // A lost Rex acknowledgement must never run the payload twice. Both launchers
        // claim the same starting marker using an atomic link in the worker script.
        let script = format!(
            r#"( trap '' HUP; exec sh "$HOME/.local/state/fleet/logs/{id}.run.sh" ) >/dev/null 2>&1 </dev/null &"#
        );
        checked(c.remote(h, &script, 10).await?)
            .with_context(|| format!("Check job {id} before retrying"))?;
    }
    Ok(())
}
