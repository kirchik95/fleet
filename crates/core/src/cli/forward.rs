use super::FleetClient;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::oneshot;

impl FleetClient {
    /// The `connected` event confirms the SSH tunnel. The service may still
    /// be starting when the browser makes its first request.
    /// Dropping this future closes the CLI's input pipe, including during setup.
    /// The CLI can then reap its own SSH child without signalling the remote job.
    pub async fn forward_port(
        &self,
        host: &str,
        job: &str,
        port: u16,
        tunnel_open: oneshot::Sender<u16>,
    ) -> Result<()> {
        ensure!(!self.is_demo(), "The simulator cannot open tunnels");
        let mut child = self
            .fleet_cmd()
            .args([
                "forward",
                host,
                job,
                &port.to_string(),
                "--json",
                "--close-on-stdin",
            ])
            .stdin(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("Cannot start fleet forward")?;
        // Taking stdin prevents Child::wait from closing it while the preview is open.
        let _keep_open = child.stdin.take().context("Missing tunnel control pipe")?;
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let first = lines
            .next_line()
            .await?
            .context("No response from fleet forward")?;
        let local = connected_port(&first, host, job, port)?;
        ensure!(tunnel_open.send(local).is_ok(), "Preview cancelled");
        let last = lines.next_line().await?.context("SSH disconnected")?;
        let data: Value = serde_json::from_str(&last)?;
        ensure!(
            data["ok"] == true && data["status"] == "closed" && child.wait().await?.success(),
            "SSH disconnected"
        );
        Ok(())
    }
}

fn connected_port(line: &str, host: &str, job: &str, remote: u16) -> Result<u16> {
    let data: Value = serde_json::from_str(line)?;
    ensure!(
        data["ok"] == true
            && data["status"] == "connected"
            && data["host"] == host
            && data["job_id"] == job
            && data["remote_port"] == remote,
        "Could not open the preview"
    );
    // Never open a URL taken from process output. Return a checked port only.
    data["local_port"]
        .as_u64()
        .and_then(|n| u16::try_from(n).ok())
        .filter(|&n| n != 0)
        .context("Invalid local port")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_matching_tunnel_event_can_open_the_browser() {
        let mut data = json!({"ok":true,"host":"linux","job_id":"one","remote_port":8080,
            "status":"connected","local_port":49999,"url":"https://external.invalid/"});
        let read = |value: &Value| connected_port(&value.to_string(), "linux", "one", 8080);
        assert_eq!(read(&data).unwrap(), 49999);
        for (field, wrong) in [
            ("host", json!("other")),
            ("job_id", json!("two")),
            ("remote_port", json!(9090)),
            ("local_port", json!(65536)),
            ("local_port", json!(0)),
            ("status", json!("closed")),
            ("ok", json!(false)),
        ] {
            let previous = data[field].take();
            data[field] = wrong;
            assert!(read(&data).is_err());
            data[field] = previous;
        }
    }
}
