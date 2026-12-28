use super::{ActiveModal, FleetController};
use fleet_core::{L10n, Language, RunTaskRequest};
use gpui_kit::Context;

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
        self.submit_run_task_inner(req, preview, None, cx);
    }

    pub(super) fn submit_run_task_inner(
        &mut self,
        req: RunTaskRequest,
        preview: Option<String>,
        origin: Option<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        if self.busy_action {
            return;
        }
        let queued = req.queue_priority.is_some();
        let queue_target = queued.then(|| (req.host.clone(), req.label.clone()));
        if queued {
            // The CLI stays alive until admission. Do not block unrelated actions or
            // steal focus when a worker becomes available several minutes later.
            self.queue_state.pending += 1;
            if self.active_modal == ActiveModal::RunTask {
                self.close_modal(cx);
            }
            self.open_queue(cx);
        } else {
            self.busy_action = true;
            cx.notify();
        }
        let original_request = req.clone();
        let client = self.client.clone();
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
            if queued {
                ctrl.queue_state.pending -= 1;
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
                    if let Some(name) = preview.filter(|name| name != &resp.host) {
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
