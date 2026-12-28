mod retry;

use super::{ActiveModal, FleetController};
use fleet_core::{FleetJob, HostStatus, L10n, ParallelRequest, ParallelState, ParallelTarget};
use gpui_kit::Context;
use std::collections::HashMap;

/// Closing the sheet must not forget a submission or its worker/job pairs.
#[derive(Default)]
pub(crate) struct ParallelTests {
    pub(crate) request: Option<ParallelRequest>,
    pub(crate) rows: Vec<ParallelTarget>,
    pub(crate) preview: Option<(ParallelRequest, Vec<ParallelTarget>)>,
    pub(crate) busy: bool,
    pub(crate) error: Option<String>,
    workers: HashMap<String, String>,
}

impl ParallelTests {
    pub(crate) fn running_job<'a>(
        &self,
        hosts: &'a [HostStatus],
        row: &ParallelTarget,
    ) -> Option<(&'a HostStatus, &'a FleetJob)> {
        if row.state != ParallelState::Running {
            return None;
        }
        let ssh = self.workers.get(&row.target)?;
        let id = row.job_id.as_deref()?;
        let host = hosts.iter().find(|h| h.name == row.host && &h.ssh == ssh)?;
        let job = host.jobs.iter().find(|job| job.id == id)?;
        Some((host, job))
    }

    pub(super) fn observe(&mut self, hosts: &[HostStatus]) {
        for row in &mut self.rows {
            if row.job_id.is_none()
                || !matches!(
                    row.state,
                    ParallelState::Submitted | ParallelState::Running | ParallelState::Unknown
                )
            {
                continue;
            }
            if hosts
                .iter()
                .any(|h| h.name == row.host && self.workers.get(&row.target) == Some(&h.ssh))
            {
                row.observe(hosts);
            } else {
                row.state = ParallelState::Unknown;
            }
        }
    }

    fn finish(&mut self, request: ParallelRequest, rows: Vec<ParallelTarget>) {
        if self.rows.is_empty() {
            self.request = Some(request);
            self.rows = rows;
        } else {
            self.merge_retry(&request, rows);
        }
    }

    #[cfg(feature = "screenshots")]
    pub(crate) fn example(&mut self, hosts: &mut [HostStatus]) {
        use ParallelState::*;
        let rows: Vec<_> = [
            ("checkout", "forge", "104258-test-checkout-3e1701b2", Passed),
            (
                "payments",
                "studio",
                "104259-test-payments-f6926ce8",
                Running,
            ),
            ("catalog", "mini", "104300-test-catalog-a87c24de", Failed(1)),
        ]
        .into_iter()
        .map(|(target, host, id, state)| ParallelTarget {
            target: target.into(),
            host: host.into(),
            job_id: Some(id.to_owned()),
            error: None,
            state,
        })
        .collect();
        let request = ParallelRequest {
            project: "~/Projects/catalog".into(),
            command: "cargo test --locked --test".into(),
            targets: rows.iter().map(|r| r.target.clone()).collect(),
        };
        for row in &rows {
            if row.state == Running
                && let Some(host) = hosts.iter_mut().find(|h| h.name == row.host)
            {
                self.workers.insert(row.target.clone(), host.ssh.clone());
                host.jobs = vec![FleetJob {
                    id: row.job_id.clone().unwrap(),
                    label: row.target.clone(),
                    project: "catalog".into(),
                    cmd: format!("{} {}", request.command, row.target),
                    elapsed_s: 84,
                    ..Default::default()
                }];
            }
        }
        self.finish(request, rows);
    }
}

impl FleetController {
    pub(crate) fn open_parallel(&mut self, cx: &mut Context<Self>) {
        if self.needs_first_worker() || self.active_modal != ActiveModal::None {
            return;
        }
        self.active_modal = ActiveModal::ParallelTests;
        if !self.client.is_demo() && !self.parallel.rows.is_empty() {
            self.refresh_status(cx);
        }
        cx.notify();
    }

    pub(crate) fn preview_parallel(&mut self, request: ParallelRequest, cx: &mut Context<Self>) {
        if self.parallel.preview.is_none()
            && (self.parallel.rows.is_empty() || self.parallel.can_retry(&request))
        {
            self.request_parallel(request, true, cx);
        }
    }

    pub(crate) fn launch_parallel(&mut self, cx: &mut Context<Self>) {
        let Some((request, _)) = &self.parallel.preview else {
            return;
        };
        if self.parallel.rows.is_empty() || self.parallel.can_retry(request) {
            self.request_parallel(request.clone(), false, cx);
        }
    }

    fn request_parallel(
        &mut self,
        request: ParallelRequest,
        dry_run: bool,
        cx: &mut Context<Self>,
    ) {
        if self.active_modal != ActiveModal::ParallelTests
            || self.parallel.busy
            || self.updates.applying
            || self.client.is_demo()
        {
            return;
        }
        self.parallel.busy = true;
        self.parallel.error = None;
        let client = self.client.clone();
        let lang = self.language;
        let approved = request.clone();
        // Pin the SSH identity at submission, before asynchronous changes to the catalog.
        let workers: HashMap<_, _> = self
            .hosts
            .iter()
            .map(|h| (h.name.clone(), h.ssh.clone()))
            .collect();
        self.background(
            async move { client.parallel_tests(&approved, dry_run, lang).await },
            cx,
            move |ctrl, result, cx| {
                let batch = &mut ctrl.parallel;
                batch.busy = false;
                if dry_run {
                    match result {
                        Ok(plan) => batch.preview = Some((request, plan)),
                        Err(err) => batch.error = Some(err.to_string()),
                    }
                } else {
                    batch.preview = None;
                    if let Err(error) = &result
                        && error.is::<fleet_core::cli::ParallelNotStarted>()
                    {
                        let message = error.to_string();
                        batch.error = Some(message.clone());
                        if ctrl.active_modal != ActiveModal::ParallelTests {
                            ctrl.set_toast(message, true, cx);
                        } else {
                            cx.notify();
                        }
                        return;
                    }
                    let rows = result.unwrap_or_else(|error| {
                        batch.error = Some(error.to_string());
                        // A broken reply does not prove that the CLI never started the jobs.
                        request
                            .targets
                            .iter()
                            .map(|target| ParallelTarget {
                                target: target.clone(),
                                host: String::new(),
                                job_id: None,
                                error: None,
                                state: ParallelState::Unknown,
                            })
                            .collect()
                    });
                    for row in &rows {
                        if row.state == ParallelState::Rejected && row.job_id.is_none() {
                            continue;
                        }
                        batch.workers.remove(&row.target);
                        if let Some(ssh) = workers.get(&row.host) {
                            batch.workers.insert(row.target.clone(), ssh.clone());
                        }
                    }
                    batch.finish(request, rows);
                    if ctrl.active_modal != ActiveModal::ParallelTests {
                        let text = L10n::pick(
                            ctrl.language,
                            "Откройте «Тесты» и проверьте запуск.",
                            "Open Tests to check the launch.",
                        );
                        ctrl.set_toast(text, false, cx);
                    }
                    ctrl.refresh_status(cx);
                }
                cx.notify();
            },
        );
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elapsed_time_is_only_for_the_running_job_on_the_original_worker() {
        let mut batch = ParallelTests::default();
        let mut row = ParallelTarget {
            target: "tests".into(),
            host: "forge".into(),
            job_id: Some("abc".into()),
            state: ParallelState::Submitted,
            error: None,
        };
        batch.workers.insert(row.target.clone(), "original".into());
        let mut hosts = [HostStatus {
            name: row.host.clone(),
            ssh: "original".into(),
            jobs: vec![FleetJob {
                id: "abc".into(),
                elapsed_s: 12,
                ..Default::default()
            }],
            ..Default::default()
        }];
        assert!(batch.running_job(&hosts, &row).is_none());
        row.state = ParallelState::Running;
        assert_eq!(batch.running_job(&hosts, &row).unwrap().1.elapsed_s, 12);
        hosts[0].name = "other".into();
        assert!(batch.running_job(&hosts, &row).is_none());
        hosts[0].name = "forge".into();
        hosts[0].jobs[0].id = "previous".into();
        assert!(batch.running_job(&hosts, &row).is_none());
        hosts[0].jobs[0].id = "abc".into();
        hosts[0].ssh = "replacement".into();
        assert!(batch.running_job(&hosts, &row).is_none());
    }
}
