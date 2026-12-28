use super::FleetController;
use fleet_core::{FleetJob, HostStatus, L10n};
use gpui_kit::Context;
use tokio::task::AbortHandle;

pub(crate) struct Preview {
    pub host: String,
    pub job: String,
    pub port: u16,
    local: Option<u16>,
    task: AbortHandle,
}

impl Preview {
    pub fn id(&self) -> tokio::task::Id {
        self.task.id()
    }

    pub fn url(&self) -> Option<String> {
        self.local
            .filter(|_| !self.task.is_finished())
            .map(|local| format!("http://127.0.0.1:{local}/"))
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FleetController {
    pub(crate) fn active_job<'a>(&self, host: &'a HostStatus) -> Option<&'a FleetJob> {
        self.log
            .key
            .as_ref()
            .filter(|(name, _)| name == &host.name)
            .and_then(|(_, id)| host.jobs.iter().find(|job| &job.id == id))
            .or_else(|| host.jobs.first())
    }

    pub(crate) fn preview_target(&self) -> Option<(&str, &str)> {
        let host = self.selected_host_data()?;
        let job = self.active_job(host)?;
        (!self.client.is_demo()
            && host.reachable
            && self.last_error.is_none()
            && !job.id.is_empty()
            && self.forward.is_none())
        .then_some((&host.name, &job.id))
    }

    pub(crate) fn start_preview(
        &mut self,
        host: &str,
        job: &str,
        port: u16,
        cx: &mut Context<Self>,
    ) {
        if self.preview_target() != Some((host, job)) {
            return;
        }
        let (tunnel_open, opened) = tokio::sync::oneshot::channel();
        let client = self.client.clone();
        let (name, id) = (host.to_owned(), job.to_owned());
        let task = self
            .runtime
            .spawn(async move { client.forward_port(&name, &id, port, tunnel_open).await });
        let generation = task.id();
        self.forward = Some(Preview {
            host: host.into(),
            job: job.into(),
            port,
            local: None,
            task: task.abort_handle(),
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            if let Ok(local) = opened.await {
                let _ = this.update(cx, |ctrl, cx| {
                    if let Some(preview) = ctrl.forward.as_mut()
                        && preview.id() == generation
                    {
                        preview.local = Some(local);
                        if let Some(url) = preview.url() {
                            cx.open_url(&url);
                        }
                        cx.notify();
                    }
                });
            }
            let closed = matches!(task.await, Ok(Ok(())));
            let _ = this.update(cx, |ctrl, cx| {
                let Some(preview) = ctrl.forward.as_ref().filter(|p| p.id() == generation) else {
                    return;
                };
                let message = if closed {
                    L10n::pick(
                        ctrl.language,
                        "Задача завершилась. Туннель закрыт.",
                        "Job ended. Tunnel closed.",
                    )
                } else if preview.local.is_some() {
                    L10n::pick(
                        ctrl.language,
                        "Связь по SSH потеряна. Откройте туннель ещё раз.",
                        "SSH disconnected. Open the tunnel again.",
                    )
                } else {
                    L10n::pick(
                        ctrl.language,
                        "Проверьте SSH и убедитесь, что вы запустили задачу на этом Mac.",
                        "Check SSH and make sure you started the job from this Mac.",
                    )
                };
                ctrl.forward = None;
                ctrl.set_toast(message, !closed, cx);
            });
        })
        .detach();
    }
}
