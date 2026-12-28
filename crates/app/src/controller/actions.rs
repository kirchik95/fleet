use super::{ActiveModal, FleetController};
use fleet_core::{
    L10n, Language, RunTaskRequest, RunTaskResponse, cli::MeasuredPick,
    settings::drafts::QueueDraft,
};
use gpui_kit::Context;

/// Return a localized explanation and whether the measurements overrode the usual ranking.
fn measured_choice(response: &RunTaskResponse, lang: Language) -> (String, bool) {
    if let Some(choice) = &response.measured {
        return (
            choice.message(lang),
            matches!(choice, MeasuredPick::Faster { .. }),
        );
    }
    // CLI 0.29 returned only a human-readable reason. Never display arbitrary CLI text.
    let detail = response
        .pick_reason
        .as_deref()
        .and_then(|s| s.rsplit_once(", measured="));
    match detail {
        Some((_, reason)) if reason.starts_with("median ") => (
            L10n::pick(
                lang,
                "По времени прошлых запусков Fleet выбрал другую машину.",
                "Past run times changed the worker choice.",
            )
            .into(),
            true,
        ),
        Some((_, reason)) if reason.starts_with("standard pick ") => {
            (MeasuredPick::Standard.message(lang), false)
        }
        _ => (
            L10n::pick(
                lang,
                "CLI не сообщил, повлияло ли время прошлых запусков на выбор.",
                "The CLI did not report whether past run times affected the choice.",
            )
            .into(),
            false,
        ),
    }
}

impl FleetController {
    pub(crate) fn check_worker_choice(
        &self,
        request: RunTaskRequest,
    ) -> tokio::task::JoinHandle<anyhow::Result<fleet_core::cli::PickPreview>> {
        let client = self.client.clone();
        self.runtime
            .spawn(async move { client.explain_task(&request).await })
    }

    pub(crate) fn confirm_stop_job(&mut self, host: &str, job_id: &str, cx: &mut Context<Self>) {
        // A poll or another action may have replaced the dialog since it was drawn.
        if !matches!(&self.active_modal, ActiveModal::StopJob {host: h, job_id: j} if h == host && j == job_id)
        {
            return;
        }
        if self.busy_action
            || self.last_error.is_some()
            || !self
                .hosts
                .iter()
                .any(|h| h.reachable && h.name == host && h.jobs.iter().any(|j| j.id == job_id))
        {
            return;
        }
        let (host, job_id) = (host.to_owned(), job_id.to_owned());
        self.close_modal(cx);
        self.busy_action = true;
        cx.notify();

        let client = self.client.clone();
        let (host_label, job_label) = (host.clone(), job_id.clone());
        let work = async move { client.kill_job(&host, &job_id).await };
        self.background(work, cx, move |ctrl, result, cx| {
            ctrl.busy_action = false;
            match result {
                Ok(()) => {
                    let msg = L10n::job_stopped(ctrl.language, &job_label, ctrl.title(&host_label));
                    ctrl.set_toast(msg, false, cx);
                    ctrl.refresh_status(cx);
                }
                Err(err) => ctrl.set_toast(err.to_string(), true, cx),
            }
        });
    }

    /// Open the machine in Rex or Terminal. The call blocks, so it runs off the UI thread.
    pub fn open_terminal(&self, ssh: String, rex: bool, cx: &mut Context<Self>) {
        let open = if rex {
            fleet_macos::open_rex_for_host
        } else {
            fleet_macos::open_ssh_in_terminal
        };
        let task = self.runtime.spawn_blocking(move || open(&ssh));
        cx.spawn(async move |this, cx| {
            if let Ok(Err(error)) = task.await {
                let _ = this.update(cx, |c, cx| {
                    let text =
                        L10n::pick(c.language, "Терминал не открылся", "Terminal did not open");
                    c.set_toast(format!("{text}: {error}"), true, cx);
                });
            }
        })
        .detach();
    }

    pub(crate) fn review_changes(&mut self, host: String, id: String, cx: &mut Context<Self>) {
        if self.busy_action || self.client.is_demo() {
            return;
        }
        self.busy_action = true;
        self.map.download = Some(host.clone());
        self.set_toast(
            L10n::pick(
                self.language,
                "Fleet скачивает результаты…",
                "Downloading results…",
            ),
            false,
            cx,
        );
        let client = self.client.clone();
        let work = async move {
            let path = client.pull_changes(&host, &id).await?;
            // Ask the default text editor to display the verified diff. Never execute a file.
            let status = tokio::process::Command::new("/usr/bin/open")
                .arg("-t")
                .arg(&path)
                .status()
                .await?;
            anyhow::ensure!(status.success(), "{}", path.display());
            Ok(path)
        };
        self.background(work, cx, move |ctrl, result, cx| {
            ctrl.map.download = None;
            ctrl.busy_action = false;
            match result {
                Ok(path) => ctrl.set_toast(path.display().to_string(), false, cx),
                Err(err) => {
                    let msg = L10n::pick(
                        ctrl.language,
                        "Не удалось открыть изменения",
                        "Could not open changes",
                    );
                    ctrl.set_toast(format!("{msg} · {err}"), true, cx);
                }
            }
        });
    }

    pub fn submit_run_task(
        &mut self,
        req: RunTaskRequest,
        preview: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.submit_run_task_inner(req, preview, None, None, cx);
    }

    pub(crate) fn submit_run_task_inner(
        &mut self,
        req: RunTaskRequest,
        preview: Option<String>,
        origin: Option<(String, String)>,
        restore: Option<&QueueDraft>,
        cx: &mut Context<Self>,
    ) {
        if self.busy_action || self.queue_state.confirming_quit {
            return;
        }
        let queued = req.queue_priority.is_some();
        let prefer_measured = req.prefer_measured && req.host.trim() == "auto";
        if restore.is_some_and(|draft| {
            !queued || draft.remaining() == 0 || !self.queue_state.drafts.contains(draft)
        }) {
            return;
        }
        let queue_target = queued.then(|| (req.host.clone(), req.label.clone()));
        let mut client = self.client.clone();
        let mut ticket = None;
        if queued {
            let prepared = QueueDraft::pending(&req).and_then(|draft| {
                let runner = client.queued_launch(&draft.id, restore)?;
                Ok((runner, draft))
            });
            let Ok((runner, draft)) = prepared else {
                self.set_toast(
                    L10n::pick(
                        self.language,
                        "Не удалось создать заявку.",
                        "Could not create the queue request.",
                    ),
                    true,
                    cx,
                );
                return;
            };
            client = runner;
            ticket = Some(draft.id.clone());
            self.queue_state.owned.push(draft);
            // The CLI stays alive until admission. Do not block unrelated actions or
            // steal focus when a worker becomes available several minutes later.
            self.queue_state.pending += 1;
            if self.active_modal == ActiveModal::RunTask {
                self.close_modal(cx);
            }
            self.open_queue(cx);
            if let Some(draft) = restore {
                self.queue_state.drafts.retain(|d| d != draft);
            }
        } else {
            self.busy_action = true;
            cx.notify();
        }
        let original_request = req.clone();
        let restoring = restore.is_some();
        let estimate = preview.clone();
        let progress = (!queued).then(|| self.watch_launch(cx));
        let work = async move {
            client
                .run_task_observed(&req, estimate.as_deref(), |step| {
                    if let Some(tx) = &progress {
                        tx.send_replace(step);
                    }
                })
                .await
        };
        self.background(work, cx, move |ctrl, result, cx| {
            ctrl.finish_launch(origin.as_ref(), &result, original_request);
            if let Some(id) = ticket {
                ctrl.queue_state.owned.retain(|draft| draft.id != id);
                ctrl.queue_state.pending -= 1;
                if restoring {
                    ctrl.load_drafts();
                }
                ctrl.refresh_queue(cx);
            } else {
                ctrl.map.launch = None;
                ctrl.busy_action = false;
                cx.emit(super::AppEvent::LaunchFinished {
                    failed: result.is_err(),
                });
            }
            match result {
                Ok(resp) => {
                    if let Some(worker) = ctrl.hosts.iter().find(|h| h.name == resp.host) {
                        ctrl.map
                            .accepted(worker, &resp.job_id, std::time::Instant::now());
                    }
                    if !queued {
                        if ctrl.active_modal == ActiveModal::RunTask {
                            ctrl.active_modal = ActiveModal::None;
                        }
                        ctrl.reset_log();
                        if !resp.host.is_empty() {
                            ctrl.selected_host = resp.host.clone();
                        }
                    }
                    let host = ctrl.title(&resp.host);
                    let mut msg = match ctrl.language {
                        Language::Ru => format!("Запущено {} на {host}", resp.job_id),
                        Language::En => format!("Started {} on {host}", resp.job_id),
                    };
                    let mut overridden = false;
                    if prefer_measured {
                        let (note, changed) = measured_choice(&resp, ctrl.language);
                        msg.push('\n');
                        msg.push_str(&note);
                        overridden = changed;
                    }
                    // A score tie or lower score cannot explain a choice based on run times.
                    if let Some(name) = preview.filter(|name| name != &resp.host)
                        && !(overridden
                            && matches!(
                                resp.pick_change,
                                Some(fleet_core::monitor::PickChange::Ranked { .. }) | None
                            ))
                    {
                        msg.push('\n');
                        msg.push_str(&crate::selection::changed(
                            ctrl.language,
                            ctrl.title(&name),
                            resp.pick_change.as_ref(),
                        ));
                    }
                    ctrl.set_toast(msg, false, cx);
                    ctrl.refresh_status(cx);
                }
                Err(err) => ctrl.report_launch_error(queue_target, err, cx),
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn past_run_feedback_handles_structured_legacy_and_missing_evidence() {
        let mut job = RunTaskResponse {
            pick_reason: Some(
                "private, measured=median 24s vs 50s (3 runs each, excludes wait and sync)".into(),
            ),
            ..Default::default()
        };
        for lang in [Language::En, Language::Ru] {
            let (faster, changed) = measured_choice(&job, lang);
            assert!(changed && !faster.contains("private"));
            job.measured = Some(MeasuredPick::Standard);
            let (standard, changed) = measured_choice(&job, lang);
            assert!(!changed && standard != faster);
            job.measured = None;
            let old = job.pick_reason.take();
            let (unknown, changed) = measured_choice(&job, lang);
            assert!(!changed && unknown != standard);
            job.pick_reason = Some(
                "private, measured=standard pick (no clear advantage from comparable runs)".into(),
            );
            assert_eq!(measured_choice(&job, lang), (standard, false));
            job.pick_reason = old;
        }
    }
}
