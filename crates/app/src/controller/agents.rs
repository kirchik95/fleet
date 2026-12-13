use super::{ActiveModal, FleetController, HostsTab};
use fleet_core::cli::{AgentAction, AgentStatus};
use gpui_kit::Context;

#[derive(Clone, Copy)]
pub(crate) enum AgentIntent {
    Inspect,
    Request(AgentAction),
    Confirm,
    Cancel,
    Close,
}

#[derive(Default)]
pub(crate) struct AgentPanel {
    pub host: Option<String>,
    pub status: Option<AgentStatus>,
    pub error: Option<String>,
    pub pending: Option<AgentAction>,
    pub busy: bool,
}

impl AgentPanel {
    pub(super) fn dismiss(&mut self) {
        self.host = None;
        self.pending = None;
        self.status = None;
        self.error = None;
        // Closing the sheet cannot cancel an SSH command already in flight.
    }

    fn select(&mut self, host: &str, intent: AgentIntent) -> Option<AgentAction> {
        if self.busy {
            return None;
        }
        let action = match intent {
            AgentIntent::Inspect => AgentAction::Status,
            _ if self.host.as_deref() != Some(host) => return None,
            AgentIntent::Close => {
                self.dismiss();
                return None;
            }
            AgentIntent::Cancel => {
                self.pending = None;
                return None;
            }
            AgentIntent::Request(action) => {
                let info = self.status.as_ref()?;
                let allowed = info.installed
                    && match action {
                        AgentAction::Start => !info.running,
                        AgentAction::Stop => info.running || info.enabled,
                        AgentAction::Restart => info.running,
                        AgentAction::Status => false,
                    };
                self.pending = allowed.then_some(action);
                return None;
            }
            AgentIntent::Confirm => self.pending.take()?,
        };
        self.dismiss();
        self.host = Some(host.into());
        self.busy = true;
        Some(action)
    }
}

impl FleetController {
    pub(crate) fn agent_intent(&mut self, host: &str, intent: AgentIntent, cx: &mut Context<Self>) {
        if self.client.is_demo()
            || self.active_modal != ActiveModal::ManageHosts
            || self.editor.tab != HostsTab::Monitoring
            || !self.editor.configs.iter().any(|c| c.name == host)
        {
            return;
        }
        let action = self.agent.select(host, intent);
        cx.notify();
        let Some(action) = action else { return };
        let client = self.client.clone();
        let name = host.to_owned();
        let task = self
            .runtime
            .spawn(async move { client.agent(&name, action).await });
        cx.spawn(async move |this, cx| {
            let result = task.await.unwrap_or_else(|e| Err(e.into()));
            let _ = this.update(cx, |c, cx| {
                c.agent.busy = false;
                if c.agent.host.is_some() {
                    match result {
                        Ok(status) => c.agent.status = Some(status),
                        Err(error) => c.agent.error = Some(error.to_string()),
                    }
                }
                if action != AgentAction::Status {
                    c.check_daemon(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn confirm_once_for_the_inspected_host_only() {
        let mut panel = AgentPanel::default();
        assert_eq!(
            panel.select("one", AgentIntent::Inspect),
            Some(AgentAction::Status)
        );
        assert_eq!(panel.select("two", AgentIntent::Inspect), None);
        panel.busy = false;
        panel.status = Some(AgentStatus {
            host: "one".into(),
            installed: true,
            enabled: true,
            running: true,
            version: None,
            installed_version: None,
            pid: None,
            subscribers: None,
        });
        let stop = AgentIntent::Request(AgentAction::Stop);
        assert_eq!(panel.select("one", stop), None);
        assert_eq!(panel.select("two", AgentIntent::Confirm), None);
        panel.select("one", AgentIntent::Cancel);
        assert_eq!(panel.select("one", AgentIntent::Confirm), None);
        panel.select("one", stop);
        assert_eq!(
            panel.select("one", AgentIntent::Confirm),
            Some(AgentAction::Stop)
        );
        assert_eq!(panel.select("one", AgentIntent::Confirm), None);
        panel.dismiss();
        assert!(panel.busy && panel.host.is_none());
    }
}
