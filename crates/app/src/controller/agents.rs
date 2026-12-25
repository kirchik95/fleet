use super::{ActiveModal, FleetController, HostsTab};
use fleet_core::cli::{AgentAction, AgentStatus};
use gpui_kit::Context;

#[derive(Clone)]
pub(crate) enum AgentIntent {
    Inspect,
    Setup,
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
    fn finish(&mut self, result: anyhow::Result<AgentStatus>, setup: bool) {
        self.busy = false;
        if self.host.is_none() {
            return;
        }
        match result {
            Ok(status) => {
                if setup {
                    self.pending = status.installer.clone().map(AgentAction::Install);
                }
                self.status = Some(status);
            }
            Err(error) => self.error = Some(error.to_string()),
        }
    }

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
            AgentIntent::Inspect | AgentIntent::Setup => AgentAction::Status,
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
                let allowed = info.host == host
                    && match &action {
                        AgentAction::Install(plan) => {
                            !info.installed && info.installer.as_ref() == Some(plan)
                        }
                        AgentAction::Start => info.installed && !info.running,
                        AgentAction::Stop => info.installed && (info.running || info.enabled),
                        AgentAction::Restart => info.installed && info.running,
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
            || self.updates.applying
            || self.active_modal != ActiveModal::ManageHosts
            || self.editor.tab != HostsTab::Monitoring
            || !self.editor.configs.iter().any(|c| c.name == host)
        {
            return;
        }
        let setup = matches!(intent, AgentIntent::Setup);
        let action = self.agent.select(host, intent);
        cx.notify();
        let Some(action) = action else { return };
        let changed = action != AgentAction::Status;
        let installing = matches!(action, AgentAction::Install(_));
        let client = self.client.clone();
        let name = host.to_owned();
        let task = self
            .runtime
            .spawn(async move { client.agent(&name, action).await });
        cx.spawn(async move |this, cx| {
            let result = task.await.unwrap_or_else(|e| Err(e.into()));
            let _ = this.update(cx, |c, cx| {
                if installing && c.agent.host.is_none() {
                    match &result {
                        Ok(status) => {
                            let text = fleet_core::L10n::pick(
                                c.language,
                                "Агент установлен",
                                "Agent installed",
                            );
                            let host = c.title(&status.host).to_owned();
                            c.set_toast(format!("{host} · {text}"), false, cx);
                        }
                        Err(error) => c.set_toast(error.to_string(), true, cx),
                    }
                }
                c.agent.finish(result, setup);
                if changed {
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
    fn setup_checks_first_and_never_installs_without_a_host_bound_confirmation() {
        let mut panel = AgentPanel::default();
        let status = || {
            let mut s = AgentStatus {
                host: "one".into(),
                ssh: Some("user@one".into()),
                platform: Some("linux-x86_64".into()),
                ..Default::default()
            };
            let manifest = format!("{}  linux-x86_64/fleet-agent", "a".repeat(64));
            s.installer = fleet_core::cli::AgentInstall::from_manifest(&s, &manifest);
            s
        };
        assert_eq!(
            panel.select("one", AgentIntent::Setup),
            Some(AgentAction::Status)
        );
        assert!(panel.select("one", AgentIntent::Confirm).is_none());
        panel.finish(Ok(status()), true);
        assert!(matches!(panel.pending, Some(AgentAction::Install(_))));
        assert!(panel.select("two", AgentIntent::Confirm).is_none());
        panel.select("one", AgentIntent::Cancel);
        assert!(panel.select("one", AgentIntent::Confirm).is_none());
        let install = AgentAction::Install(status().installer.unwrap());
        panel.select("one", AgentIntent::Request(install.clone()));
        assert_eq!(panel.select("one", AgentIntent::Confirm), Some(install));
        assert!(panel.select("one", AgentIntent::Confirm).is_none());
        panel.finish(
            Ok(AgentStatus {
                installed: true,
                host: "one".into(),
                ..Default::default()
            }),
            false,
        );
        assert!(panel.pending.is_none());
        assert!(panel.select("one", AgentIntent::Confirm).is_none());

        panel.select("one", AgentIntent::Setup);
        panel.dismiss();
        panel.finish(Ok(status()), true);
        assert!(!panel.busy && panel.status.is_none() && panel.pending.is_none());
    }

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
            ..Default::default()
        });
        let stop = AgentIntent::Request(AgentAction::Stop);
        assert_eq!(panel.select("one", stop.clone()), None);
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
