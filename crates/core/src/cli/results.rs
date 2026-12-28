//! Optional details for a completed job. Never try to count tests in a log tail.
use super::FleetClient;
use crate::test_summary::TestSummary;
use serde::Deserialize;
use std::time::Duration;

#[derive(Deserialize)]
pub struct FinishedLog {
    host: String,
    job_id: String,
    status: String,
    pub tail: String,
    pub tests: Option<TestSummary>,
}

impl FinishedLog {
    fn decode(bytes: &[u8], host: &str, id: &str) -> Option<Self> {
        let reply: Self = serde_json::from_slice(bytes).ok()?;
        (reply.status == "finished" && reply.host == host && reply.job_id == id).then_some(reply)
    }
}

impl FleetClient {
    /// Passive lookups must not follow a changed SSH destination or contact a
    /// worker whose monitoring was disabled since the last status snapshot.
    pub async fn confirm_finished(&self, host: &str, id: &str, ssh: &str) -> bool {
        let matches_worker = || {
            self.monitor.hosts().is_ok_and(|hosts| {
                let mut matches = hosts.iter().filter(|h| h.matches(host));
                matches.next().is_some_and(|h| {
                    h.config.name == host
                        && h.config.ssh == ssh
                        && h.config.fleet_policy.blocked() != Some("off")
                }) && matches.next().is_none()
            })
        };
        !self.is_demo()
            && matches_worker()
            && self.finished_log(host, id, 0).await.is_some()
            && matches_worker()
    }

    /// Query the existing result, even if the command itself failed. A stale
    /// status poll must not leave the UI waiting for a running job to finish.
    pub async fn finished_log(&self, host: &str, id: &str, lines: usize) -> Option<FinishedLog> {
        let mut cmd = self.fleet_cmd();
        cmd.args([
            "wait",
            host,
            id,
            "--json",
            "--timeout",
            "1",
            "--tail",
            &lines.to_string(),
        ])
        .kill_on_drop(true);
        let output = tokio::time::timeout(Duration::from_secs(6), cmd.output())
            .await
            .ok()?
            .ok()?;
        // The CLI returns the job exit code, including for a valid test failure.
        FinishedLog::decode(&output.stdout, host, id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn a_passive_check_only_queries_the_original_monitored_worker() {
        use std::{fs, os::unix::fs::PermissionsExt};
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        let config = home.join("hosts.json");
        let ssh = home.join("fake-ssh");
        let program = home.join("fleet");
        fs::write(
            &program,
            r#"#!/bin/sh
echo "$*" >> "$HOME/requests"
echo '{"status":"finished","host":"a","job_id":"7","tail":"","exit_code":1}'
exit 1
"#,
        )
        .unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
        let client = FleetClient::configured(
            crate::monitor::Monitor::read_only(config.clone(), ssh.clone(), None),
            program,
            "/usr/bin:/bin".into(),
            vec![
                ("HOME".into(), home.display().to_string()),
                ("FLEET_STATE_DIR".into(), home.display().to_string()),
                ("FLEET_CONFIG".into(), config.display().to_string()),
                ("FLEET_SSH".into(), ssh.display().to_string()),
            ],
        );
        fs::write(
            &config,
            r#"[{"name":"a","ssh":"original","fleet_policy":{"mode":"off"}}]"#,
        )
        .unwrap();
        assert!(!client.confirm_finished("a", "7", "original").await);
        fs::write(&config, r#"[{"name":"a","ssh":"original"}]"#).unwrap();
        assert!(!client.confirm_finished("a", "7", "replaced").await);
        assert!(client.confirm_finished("a", "7", "original").await);
        assert_eq!(
            fs::read_to_string(home.join("requests")).unwrap(),
            "wait a 7 --json --timeout 1 --tail 0\n"
        );
    }

    #[test]
    fn only_a_matching_completed_job_has_results() {
        let mut data = json!({
            "status":"finished", "host":"a", "job_id":"7", "ok":false,
            "exit_code":101, "tail":"last line", "tests": TestSummary {
                framework: "cargo".into(), failed: 1, failures: vec!["checkout".into()],
                ..Default::default()
            }
        });
        let decode =
            |data: &serde_json::Value| FinishedLog::decode(data.to_string().as_bytes(), "a", "7");
        let result = decode(&data).unwrap();
        assert_eq!(result.tests.unwrap().failures, ["checkout"]);
        assert_eq!(result.tail, "last line");
        for (field, value) in [("host", "b"), ("job_id", "8"), ("status", "timeout")] {
            let mut other = data.clone();
            other[field] = value.into();
            assert!(decode(&other).is_none());
        }
        data.as_object_mut().unwrap().remove("tests");
        data["tail"] = "running 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out".into();
        assert!(decode(&data).unwrap().tests.is_none());
        assert!(FinishedLog::decode(b"unavailable", "a", "7").is_none());
    }
}
