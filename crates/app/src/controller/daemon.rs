use super::FleetController;
use fleet_core::monitor::daemon::Status;
use gpui_kit::Context;

#[derive(Default)]
pub(crate) struct DaemonSettings {
    pub(crate) status: Option<Status>,
    pub(crate) known: bool,
    pub(crate) changing: bool,
    pub(crate) error: Option<String>,
    generation: u64,
    checking: bool,
}

impl FleetController {
    pub(crate) fn check_daemon(&mut self, cx: &mut Context<Self>) {
        if !self.daemon.checking && !self.daemon.changing {
            self.update_daemon(None, cx);
        }
    }

    pub(crate) fn toggle_daemon(&mut self, enable: bool, cx: &mut Context<Self>) {
        if !self.updates.applying
            && self.daemon.known
            && !self.daemon.changing
            && enable != self.daemon.status.is_some()
        {
            self.daemon.error = None;
            self.update_daemon(Some(enable), cx);
        }
    }

    fn update_daemon(&mut self, change: Option<bool>, cx: &mut Context<Self>) {
        let Some(endpoint) = self.client.daemon().cloned() else {
            return;
        };
        let client = self.client.clone();
        let state = &mut self.daemon;
        state.generation += 1;
        state.changing = change.is_some();
        state.checking = true;
        let generation = state.generation;
        let task = self.runtime.spawn(async move {
            if let Some(enable) = change {
                client.set_daemon_running(enable).await?;
            }
            endpoint.status().await
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = task.await.unwrap_or_else(|e| Err(e.into()));
            let _ = this.update(cx, |ctrl, cx| {
                let state = &mut ctrl.daemon;
                if generation != state.generation {
                    return;
                }
                state.checking = false;
                state.changing = false;
                match result {
                    Ok(status) => {
                        state.known = true;
                        state.status = status;
                        state.error = None;
                        if change.is_some() && ctrl.auto_refresh {
                            ctrl.refresh_status(cx);
                        }
                    }
                    Err(error) => {
                        state.known = false;
                        state.error = Some(error.to_string());
                        // The next check of the status clears the error in the panel.
                        if change.is_some() {
                            ctrl.set_toast(error.to_string(), true, cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}
