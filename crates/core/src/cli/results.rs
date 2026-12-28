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
