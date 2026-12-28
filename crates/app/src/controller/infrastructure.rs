use super::{ActiveModal, FleetController, HostsTab};
use fleet_core::{
    L10n,
    cli::infrastructure::{DiskAction, Storage},
    policy::Settings,
};
use gpui_kit::Context;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Section {
    #[default]
    Hours,
    Limits,
    Disk,
}

#[derive(Default)]
pub(crate) struct Panel {
    pub section: Section,
    pub name: String,
    pub original: Option<Settings>,
    pub draft: Option<Settings>,
    pub minutes: Option<u32>,
    pub busy: bool,
    pub error: Option<String>,
    pub storage: Option<Storage>,
    pub confirm: Option<DiskAction>,
    pub saved: bool,
}

impl Panel {
    pub fn dirty(&self) -> bool {
        self.minutes.is_some() || self.original != self.draft
    }
}

#[derive(Default)]
pub(crate) struct Login {
    pub enabled: Option<bool>,
    pub busy: bool,
    pub error: Option<String>,
}

impl FleetController {
    pub(crate) fn login_item(&mut self, enable: Option<bool>, cx: &mut Context<Self>) {
        if self.login.busy || self.client.is_demo() || self.editor.tab != HostsTab::Monitoring {
            return;
        }
        self.login.busy = true;
        self.login.error = None;
        let client = self.client.clone();
        let task = self
            .runtime
            .spawn(async move { client.login_item(enable).await });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = task.await.unwrap_or_else(|e| Err(e.into()));
            let _ = this.update(cx, |c, cx| {
                c.login.busy = false;
                match result {
                    Ok(enabled) => c.login.enabled = Some(enabled),
                    Err(e) => c.login.error = Some(e.to_string()),
                }
                cx.notify()
            });
        })
        .detach();
    }

    pub(crate) fn load_rules(&mut self, name: String, cx: &mut Context<Self>) {
        if self.updates.applying
            || self.client.is_demo()
            || self.active_modal != ActiveModal::ManageHosts
        {
            return;
        }
        if self.infra.busy && self.infra.name != name {
            return self.busy_toast(cx);
        }
        self.set_hosts_modal_tab(HostsTab::Infrastructure, cx);
        if self.infra.busy {
            // Show the operation that still runs on this worker.
            return;
        }
        self.infra = Panel {
            name,
            ..Default::default()
        };
        self.request_rules(false, cx)
    }

    fn rules_open(&self) -> bool {
        !self.infra.busy
            && !self.updates.applying
            && !self.client.is_demo()
            && self.active_modal == ActiveModal::ManageHosts
            && self.editor.tab == HostsTab::Infrastructure
    }

    pub(crate) fn request_rules(&mut self, save: bool, cx: &mut Context<Self>) {
        if !self.rules_open() {
            return;
        }
        let name = self.infra.name.clone();
        let Some(host) = self.editor.configs.iter().find(|h| h.name == name) else {
            return;
        };
        let ssh = host.ssh.clone();
        let change = if save {
            let (Some(a), Some(b)) = (&self.infra.original, &self.infra.draft) else {
                return;
            };
            if a.ssh != ssh || !self.infra.dirty() {
                return;
            }
            Some((a.clone(), b.clone(), self.infra.minutes))
        } else {
            None
        };
        let client = self.client.clone();
        self.infra.busy = true;
        self.infra.confirm = None;
        self.infra.error = None;
        self.infra.saved = false;
        let task = self.runtime.spawn(async move {
            client
                .worker_settings(&name, change.as_ref().map(|(a, b, m)| (a, b, *m)))
                .await
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = task.await.unwrap_or_else(|e| Err(e.into()));
            let _ = this.update(cx, |c, cx| {
                c.infra.busy = false;
                match result {
                    Ok(data) if data.ssh == ssh => {
                        c.infra.storage = None;
                        c.infra.minutes = None;
                        c.infra.original = Some(data.clone());
                        c.infra.draft = Some(data);
                        c.infra.saved = save;
                        if save {
                            c.refresh_status(cx);
                        }
                    }
                    Ok(_) => {
                        c.infra.error = Some(
                            L10n::pick(
                                c.language,
                                "Адрес изменился. Откройте настройки заново.",
                                "Worker target changed. Reopen settings.",
                            )
                            .into(),
                        )
                    }
                    Err(e) => c.infra.error = Some(e.to_string()),
                }
                cx.notify()
            });
        })
        .detach();
    }

    pub(crate) fn check_disk(&mut self, confirm: bool, cx: &mut Context<Self>) {
        if !self.rules_open() || self.infra.dirty() {
            return;
        }
        let Some(target) = &self.infra.original else {
            return;
        };
        let name = target.name.clone();
        let ssh = target.ssh.clone();
        let action = if confirm {
            let Some(op) = self.infra.confirm.take() else {
                return;
            };
            if !self
                .infra
                .storage
                .as_ref()
                .is_some_and(|s| s.host == name && s.ssh == ssh && s.idle)
            {
                return;
            }
            op
        } else {
            self.infra.confirm = None;
            DiskAction::Inspect
        };
        self.infra.busy = true;
        self.infra.error = None;
        self.infra.storage = None;
        let client = self.client.clone();
        let task = self
            .runtime
            .spawn(async move { client.storage(&name, &ssh, action).await });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = task.await.unwrap_or_else(|e| Err(e.into()));
            let _ = this.update(cx, |c, cx| {
                c.infra.busy = false;
                match result {
                    Ok(disk) => c.infra.storage = Some(disk),
                    Err(e) => c.infra.error = Some(e.to_string()),
                }
                cx.notify()
            });
        })
        .detach();
    }
}
