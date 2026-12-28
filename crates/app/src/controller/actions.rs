use super::{ActiveModal, FleetController};
use fleet_core::{L10n, Language, RunTaskRequest};
use gpui_kit::Context;

impl FleetController {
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
        let rt = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let (host_label, job_label) = (host.clone(), job_id.clone());
            let result = rt
                .spawn(async move { client.kill_job(&host, &job_id).await })
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("join error: {e}")));

            let _ = this.update(cx, |ctrl, cx| {
                ctrl.busy_action = false;
                match result {
                    Ok(()) => {
                        let msg =
                            L10n::job_stopped(ctrl.language, &job_label, ctrl.title(&host_label));
                        ctrl.set_toast(msg, false, cx);
                        ctrl.refresh_status(cx);
                    }
                    Err(err) => ctrl.set_toast(err.to_string(), true, cx),
                }
            });
        })
        .detach();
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

    pub fn submit_run_task(&mut self, req: RunTaskRequest, cx: &mut Context<Self>) {
        if self.busy_action || self.launch_blocked(&req.host).is_some() {
            return;
        }
        self.busy_action = true;
        cx.notify();

        let client = self.client.clone();
        let rt = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let result = rt
                .spawn(async move { client.run_task(&req).await })
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("join error: {e}")));

            let _ = this.update(cx, |ctrl, cx| {
                ctrl.busy_action = false;
                match result {
                    Ok(resp) => {
                        // A copy can take long. Leave a sheet that was opened in the meantime.
                        if ctrl.active_modal == ActiveModal::RunTask {
                            ctrl.active_modal = ActiveModal::None;
                        }
                        ctrl.reset_log();
                        if !resp.host.is_empty() {
                            ctrl.selected_host = resp.host.clone();
                        }
                        let host = ctrl.title(&resp.host);
                        let msg = match ctrl.language {
                            Language::Ru => format!("Запущено {} на {host}", resp.job_id),
                            Language::En => format!("Started {} on {host}", resp.job_id),
                        };
                        ctrl.set_toast(msg, false, cx);
                        ctrl.refresh_status(cx);
                    }
                    Err(err) => {
                        ctrl.set_toast(err.to_string(), true, cx);
                    }
                }
            });
        })
        .detach();
    }
}
