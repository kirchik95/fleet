use super::{ActiveModal, FleetController};
use fleet_core::{L10n, Language, RunTaskRequest};
use gpui_kit::Context;

impl FleetController {
    pub fn kill_job(&mut self, host: String, job_id: String, cx: &mut Context<Self>) {
        if self.busy_action
            || self.last_error.is_some()
            || !self
                .hosts
                .iter()
                .any(|h| h.reachable && h.name == host && h.jobs.iter().any(|j| j.id == job_id))
        {
            return;
        }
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
                        let msg = L10n::job_stopped(ctrl.language, &job_label, &host_label);
                        ctrl.set_toast(msg, false, cx);
                        ctrl.refresh_status(cx);
                    }
                    Err(err) => ctrl.set_toast(err.to_string(), true, cx),
                }
            });
        })
        .detach();
    }

    pub fn submit_run_task(&mut self, req: RunTaskRequest, cx: &mut Context<Self>) {
        if self.busy_action {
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
                        ctrl.active_modal = ActiveModal::None;
                        ctrl.reset_log();
                        if !resp.host.is_empty() {
                            ctrl.selected_host = resp.host.clone();
                        }
                        let msg = match ctrl.language {
                            Language::Ru => format!("Запущено {} на {}", resp.job_id, resp.host),
                            Language::En => format!("Started {} on {}", resp.job_id, resp.host),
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
