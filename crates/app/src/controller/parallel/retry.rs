//! Retry explicit targets from the last submission, never the editable form.
use super::ParallelTests;
use fleet_core::{ParallelRequest, ParallelState, ParallelTarget};
use std::collections::HashSet;

fn failed(row: &ParallelTarget) -> bool {
    matches!(row.state, ParallelState::Failed(code) if code > 0)
        && !row.host.is_empty()
        && row.job_id.as_deref().is_some_and(|id| !id.is_empty())
}

impl ParallelTests {
    pub(crate) fn retry_request(&self) -> Option<ParallelRequest> {
        let request = self.request.as_ref()?;
        if self.busy || request.targets.len() != self.rows.len() {
            return None;
        }
        let mut names = HashSet::new();
        let mut jobs = HashSet::new();
        let mut targets = Vec::new();
        for (target, row) in request.targets.iter().zip(&self.rows) {
            if target != &row.target || !names.insert(target) {
                return None;
            }
            if let Some(id) = &row.job_id
                && !jobs.insert((&row.host, id))
            {
                return None;
            }
            if failed(row) {
                targets.push(target.clone());
            }
        }
        (!targets.is_empty()).then(|| ParallelRequest {
            project: request.project.clone(),
            command: request.command.clone(),
            targets,
        })
    }

    // Another target may finish during preview. Never silently add it to the selection.
    pub(super) fn can_retry(&self, selected: &ParallelRequest) -> bool {
        self.retry_request().is_some_and(|eligible| {
            selected.project == eligible.project
                && selected.command == eligible.command
                && !selected.targets.is_empty()
                && selected.targets.iter().enumerate().all(|(i, name)| {
                    !selected.targets[..i].contains(name) && eligible.targets.contains(name)
                })
        })
    }

    // A worker can change between attempts. The original target is the stable key.
    pub(super) fn merge_retry(
        &mut self,
        selected: &ParallelRequest,
        mut updates: Vec<ParallelTarget>,
    ) {
        for row in &mut self.rows {
            if !selected.targets.contains(&row.target) {
                continue;
            }
            if let Some(index) = updates.iter().position(|next| next.target == row.target) {
                let next = updates.swap_remove(index);
                if next.state == ParallelState::Rejected && next.job_id.is_none() {
                    // Nothing started. Keep the last confirmed result and its log link.
                    row.error = next.error;
                } else {
                    *row = next;
                }
            } else {
                // A missing acknowledgement can still mean the next job started.
                row.job_id = None;
                row.host.clear();
                row.state = ParallelState::Unknown;
                row.error = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ParallelState::*;

    fn target(name: &str, state: ParallelState) -> ParallelTarget {
        ParallelTarget {
            target: name.into(),
            host: format!("worker-{name}"),
            job_id: Some(format!("id-{name}")),
            error: None,
            state,
        }
    }

    fn results() -> ParallelTests {
        let rows = vec![
            target("api", Passed),
            target("orders", Failed(101)),
            target("jobs", Running),
            target("upload", Submitted),
            target("logs", Unknown),
            target("login", Interrupted),
            target("unit", Rejected),
        ];
        ParallelTests {
            request: Some(ParallelRequest {
                project: "/tmp/example".into(),
                command: "cargo test --test".into(),
                targets: rows.iter().map(|r| r.target.clone()).collect(),
            }),
            rows,
            ..Default::default()
        }
    }

    #[test]
    fn only_a_confirmed_failure_is_eligible_for_preview() {
        let mut run = results();
        let request = run.retry_request().unwrap();
        assert_eq!(request.targets, ["orders"]);
        assert_eq!(request.project, "/tmp/example");
        assert_eq!(request.command, "cargo test --test");
        assert!(run.can_retry(&request));
        run.busy = true;
        assert!(run.retry_request().is_none());
        assert!(!run.can_retry(&request));
        run.busy = false;
        run.rows[1].job_id = None;
        assert!(run.retry_request().is_none());
        for state in [Planned, Failed(0), Failed(-1), Passed] {
            run.rows[1] = target("orders", state);
            assert!(run.retry_request().is_none());
        }
    }

    #[test]
    fn preview_never_expands_when_more_results_arrive() {
        let mut run = results();
        let selected = run.retry_request().unwrap();
        run.rows[2].state = Failed(3);
        assert!(run.can_retry(&selected));
        let mut next = target("orders", Submitted);
        next.host = "new-worker".into();
        next.job_id = Some("next-id".into());
        run.merge_retry(&selected, vec![next]);
        assert_eq!(run.rows[0].state, Passed);
        assert_eq!(run.rows[0].job_id.as_deref(), Some("id-api"));
        assert_eq!(run.rows[1].host, "new-worker");
        assert_eq!(run.rows[1].job_id.as_deref(), Some("next-id"));
        assert_eq!(run.rows[1].state, Submitted);
        assert_eq!(run.rows[2].state, Failed(3));
        assert_eq!(run.rows[4].state, Unknown);
        assert!(!run.can_retry(&selected));
        assert_eq!(run.retry_request().unwrap().targets, ["jobs"]);
    }

    #[test]
    fn only_selected_rows_change_when_retry_submissions_partially_fail() {
        let mut run = results();
        run.rows[2].state = Failed(1);
        let selected = run.retry_request().unwrap();
        assert_eq!(selected.targets, ["orders", "jobs"]);
        let previous = run.rows.clone();
        let mut accepted = target("jobs", Submitted);
        accepted.job_id = Some("new-id".into());
        let mut unknown = target("orders", Unknown);
        unknown.job_id = Some("pending-id".into());
        run.merge_retry(&selected, vec![accepted.clone(), unknown.clone()]);
        assert_eq!(run.rows[1], unknown);
        assert_eq!(run.rows[2], accepted);
        assert_eq!(run.rows[0], previous[0]);
        assert_eq!(run.rows[3..], previous[3..]);
        assert!(run.retry_request().is_none());
    }

    #[test]
    fn refresh_during_submission_must_not_lose_the_new_job() {
        let mut run = results();
        let selected = run.retry_request().unwrap();
        run.rows[1].state = Unknown;
        assert!(!run.can_retry(&selected));
        let mut submitted = target("orders", Submitted);
        submitted.job_id = Some("new-id".into());
        run.merge_retry(&selected, vec![submitted.clone()]);
        assert_eq!(run.rows[1], submitted);
    }

    #[test]
    fn rejected_before_submission_keeps_only_that_failure_available() {
        let mut run = results();
        run.rows[2].state = Failed(2);
        let selected = run.retry_request().unwrap();
        let mut rejected = target("orders", Rejected);
        rejected.host = "other-worker".into();
        rejected.job_id = None;
        rejected.error = Some("Sync failed".into());
        let mut accepted = target("jobs", Submitted);
        accepted.job_id = Some("new-id".into());
        run.merge_retry(&selected, vec![rejected, accepted.clone()]);
        let failed = &run.rows[1];
        assert_eq!(failed.host, "worker-orders");
        assert_eq!(failed.job_id.as_deref(), Some("id-orders"));
        assert_eq!(failed.state, Failed(101));
        assert_eq!(failed.error.as_deref(), Some("Sync failed"));
        assert_eq!(run.rows[2], accepted);
        let next = run.retry_request().unwrap();
        assert_eq!(next.targets, ["orders"]);
        run.merge_retry(&next, vec![target("orders", Submitted)]);
        assert!(run.rows[1].error.is_none());
        assert!(run.retry_request().is_none());
    }

    #[test]
    fn unknown_acknowledgement_or_a_new_id_never_reuses_old_failure() {
        for state in [Unknown, Rejected] {
            let mut run = results();
            let selected = run.retry_request().unwrap();
            let mut next = target("orders", state);
            next.job_id = (state == Rejected).then(|| "new-id".into());
            run.merge_retry(&selected, vec![next.clone()]);
            assert_eq!(run.rows[1], next);
            assert!(run.retry_request().is_none());
        }
    }

    #[test]
    fn an_unconfirmed_retry_does_not_leave_the_old_failure_available() {
        let mut run = results();
        let selected = run.retry_request().unwrap();
        run.merge_retry(&selected, vec![]);
        assert_eq!(run.rows[1].state, Unknown);
        assert!(run.rows[1].job_id.is_none());
        assert!(!run.can_retry(&selected));
    }

    #[test]
    fn reject_duplicates_and_stale_or_altered_plans() {
        let mut run = results();
        let mut plan = run.retry_request().unwrap();
        plan.targets.push("orders".into());
        assert!(!run.can_retry(&plan));
        plan.targets.pop();
        plan.command.push_str(" --extra");
        assert!(!run.can_retry(&plan));
        run.rows[1].host = run.rows[0].host.clone();
        run.rows[1].job_id = run.rows[0].job_id.clone();
        assert!(run.retry_request().is_none());
    }
}
