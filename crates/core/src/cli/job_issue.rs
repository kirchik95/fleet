//! A failed observation is not a worker result. Keep the two paths separate.
use super::launch::display_arg;
use crate::{HistoryJob, L10n, Language};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JobIssue {
    Setup,
    Command,
    Stopped,
    JobTimeout,
    WaitTimeout,
    ConnectionLost,
    LaunchUnconfirmed,
    ResultUnknown,
    Artifacts,
    Unknown,
}

impl HistoryJob {
    pub fn issue(&self) -> Option<JobIssue> {
        // A process can handle TERM and exit successfully after fleet kill.
        if self.stopped == Some(true) {
            return Some(JobIssue::Stopped);
        }
        if self.exit_code == 0 {
            return None;
        }
        if self.timed_out == Some(true) {
            return Some(JobIssue::JobTimeout);
        }
        match self.failed_stage.as_deref() {
            Some("setup") => Some(JobIssue::Setup),
            Some("run") => Some(JobIssue::Command),
            // Legacy workers have no supervisor flag. Require both a positive
            // limit and evidence that the worker reached it.
            _ if self.timed_out.is_none()
                && self.exit_code == 124
                && self
                    .timeout_s
                    .is_some_and(|s| s > 0 && self.duration_s >= s) =>
            {
                Some(JobIssue::JobTimeout)
            }
            // Hashing runs after the command. A hash failure cannot produce exit 124.
            _ if self.artifact_error == Some(true) => Some(JobIssue::Artifacts),
            _ => Some(JobIssue::Unknown),
        }
    }
}

impl JobIssue {
    pub fn message(self, lang: Language) -> &'static str {
        let (ru, en) = match self {
            Self::Setup => (
                "Сбой подготовки. Проверьте начало журнала.",
                "Setup failed. Check the start of the log.",
            ),
            Self::Command => (
                "Ошибка команды. Найдите первую ошибку в журнале.",
                "Command failed. Find the first error in the log.",
            ),
            Self::Stopped => (
                "Fleet остановил задачу. Проверьте последний шаг в журнале.",
                "Fleet stopped the job. Check the last step in the log.",
            ),
            Self::JobTimeout => (
                "Истёк лимит задачи. Проверьте последний шаг в журнале.",
                "The job reached its time limit. Check the last step in the log.",
            ),
            Self::WaitTimeout => (
                "Истекло время ожидания. Повторите ожидание той же задачи.",
                "Only the wait timed out. Wait for the same job again.",
            ),
            Self::ConnectionLost => (
                "Нет связи с машиной. После подключения проверьте ту же задачу.",
                "Lost contact with the worker. Check the same job after reconnecting.",
            ),
            Self::LaunchUnconfirmed => (
                "Запуск не подтверждён. Проверьте исходную задачу.",
                "Launch unconfirmed. Check the original job.",
            ),
            Self::ResultUnknown => (
                "Результат неизвестен. Проверьте исходную задачу.",
                "Result unavailable. Check the original job.",
            ),
            Self::Artifacts => (
                "Fleet не смог проверить файлы. Откройте журнал.",
                "Fleet could not verify the output files. Check the log.",
            ),
            Self::Unknown => (
                "Причина сбоя неизвестна. Откройте журнал.",
                "Unknown failure. Check the log.",
            ),
        };
        L10n::pick(lang, ru, en)
    }

    /// Only read-only instructions. A failed launch acknowledgement can
    /// still be followed by a successful job on the original worker.
    pub fn next_step(self, host: &str, id: &str) -> String {
        let target = format!("{} {}", display_arg(host), display_arg(id));
        match self {
            Self::WaitTimeout
            | Self::ConnectionLost
            | Self::LaunchUnconfirmed
            | Self::ResultUnknown => {
                format!("fleet wait {target} --json")
            }
            _ => format!("fleet logs {target} -n 1000"),
        }
    }
}

/// Carries the pair through the desktop client's error path, even with an older CLI.
#[derive(Debug)]
pub struct UnconfirmedLaunch {
    host: String,
    id: String,
}

impl UnconfirmedLaunch {
    pub fn job_key(&self) -> (&str, &str) {
        (&self.host, &self.id)
    }

    pub(super) fn from_json(bytes: &[u8]) -> Option<Self> {
        let data: serde_json::Value = serde_json::from_slice(bytes).ok()?;
        if data["unconfirmed"] != true {
            return None;
        }
        let host = data["host"].as_str().filter(|h| !h.is_empty())?;
        let id = data["job_id"].as_str()?;
        crate::monitor::daemon::protocol::validate_id(id).ok()?;
        Some(Self {
            host: host.into(),
            id: id.into(),
        })
    }

    pub fn message(&self, lang: Language) -> String {
        let issue = JobIssue::LaunchUnconfirmed;
        format!(
            "{} {}",
            issue.message(lang),
            issue.next_step(&self.host, &self.id)
        )
    }
}

impl std::fmt::Display for UnconfirmedLaunch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message(Language::En))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_alone_identifies_neither_stop_timeout_nor_command_failure() {
        for exit_code in [1, 124, 130, 137, 143, 255] {
            let job = HistoryJob {
                exit_code,
                ..Default::default()
            };
            assert_eq!(job.issue(), Some(JobIssue::Unknown));
        }
        assert_eq!(HistoryJob::default().issue(), None);
        let stopped = HistoryJob {
            stopped: Some(true),
            ..Default::default()
        };
        assert_eq!(stopped.issue(), Some(JobIssue::Stopped));
    }

    #[test]
    fn explicit_supervisor_evidence_wins_over_the_clock() {
        let mut job = HistoryJob {
            exit_code: 124,
            duration_s: 30,
            timeout_s: Some(30),
            ..Default::default()
        };
        assert_eq!(job.issue(), Some(JobIssue::JobTimeout));
        job.timed_out = Some(false);
        assert_eq!(job.issue(), Some(JobIssue::Unknown));
        job.failed_stage = Some("run".into());
        assert_eq!(job.issue(), Some(JobIssue::Command));
        job.failed_stage = Some("setup".into());
        assert_eq!(job.issue(), Some(JobIssue::Setup));
        job.timed_out = Some(true);
        job.duration_s = 29;
        assert_eq!(job.issue(), Some(JobIssue::JobTimeout));
        job.stopped = Some(true);
        assert_eq!(job.issue(), Some(JobIssue::Stopped));
    }

    #[test]
    fn the_desktop_preserves_the_original_pair_in_both_languages() {
        let launch = UnconfirmedLaunch::from_json(
            br#"{"host":"Mac on desk","job_id":"run-2","unconfirmed":true}"#,
        )
        .unwrap();
        let message = launch.message(Language::Ru);
        assert!(message.starts_with("Запуск не подтверждён"));
        assert!(message.ends_with("fleet wait 'Mac on desk' run-2 --json"));
        assert!(
            launch
                .message(Language::En)
                .starts_with("Launch unconfirmed")
        );
        assert!(UnconfirmedLaunch::from_json(br#"{"host":"w1","job_id":"run-2"}"#).is_none());
    }
}
