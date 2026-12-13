use super::{ActiveModal, AppEvent, FleetController, HostsTab};
use fleet_core::HostProbeInfo;
use fleet_core::{
    HostConfig, L10n, Language, add_host_config_to, load_host_configs_from, remove_host_config_from,
};
use gpui_kit::Context;

#[derive(Default)]
pub(crate) struct HostEditor {
    pub(crate) configs: Vec<HostConfig>,
    pub(crate) saving: bool,
    pub(crate) setup_agent: bool,
    pub(super) generation: u64,
    pub(crate) aliases: Vec<String>,
    pub(crate) tab: HostsTab,
    pub(crate) confirm_delete: Option<String>,
    pub(crate) probing: bool,
    pub(super) probe_generation: u64,
    pub(crate) probe_result: Option<Result<HostProbeInfo, String>>,
    pub(crate) error: Option<String>,
}

impl HostEditor {
    pub(crate) fn needs_setup_probe(&self) -> bool {
        self.setup_agent && !matches!(self.probe_result, Some(Ok(_)))
    }
}

enum ConfigEdit {
    Add(Box<HostConfig>),
    Remove(String),
}

impl FleetController {
    fn can_edit_icon(&self, name: &str) -> bool {
        self.active_modal == ActiveModal::ManageHosts
            && self.editor.tab == HostsTab::List
            && !self.editor.saving
            && self.editor.confirm_delete.is_none()
            && self.editor.configs.iter().any(|h| h.name == name)
    }

    pub(crate) fn toggle_icon_picker(&mut self, name: &str, cx: &mut Context<Self>) {
        if self.can_edit_icon(name) {
            self.icon_picker = (self.icon_picker.as_deref() != Some(name)).then(|| name.to_owned());
            cx.notify();
        }
    }

    pub(crate) fn choose_machine_icon(&mut self, name: &str, id: &str, cx: &mut Context<Self>) {
        if self.icon_picker.as_deref() != Some(name) || !self.can_edit_icon(name) {
            return;
        }
        self.icon_picker = None;
        self.set_machine_icon(name, id);
        cx.notify();
    }

    fn set_machine_icon(&mut self, name: &str, id: &str) {
        if id == "auto" {
            if self.machine_icons.remove(name).is_none() {
                return;
            }
        } else {
            self.machine_icons.insert(name.to_owned(), id.to_owned());
        }
        if !self.client.is_demo()
            && let Ok(json) = serde_json::to_string(&self.machine_icons)
        {
            fleet_macos::defaults::save_machine_icons(&json);
        }
    }

    pub fn open_hosts_modal(&mut self, tab: HostsTab, cx: &mut Context<Self>) {
        self.icon_picker = None;
        self.agent.dismiss();
        self.editor.tab = tab;
        self.editor.setup_agent = false;
        self.editor.confirm_delete = None;
        self.editor.probing = false;
        self.editor.probe_generation = self.editor.probe_generation.wrapping_add(1);
        self.editor.probe_result = None;
        self.editor.error = None;
        self.reload_host_configs(cx);
        if tab == HostsTab::Notifications {
            self.refresh_notification_permission(cx);
        } else if tab == HostsTab::Monitoring {
            self.check_daemon(cx);
        }
        self.active_modal = ActiveModal::ManageHosts;
        self.operations_tab(tab, cx);
        cx.emit(AppEvent::ModalOpened(ActiveModal::ManageHosts));
        cx.notify();
    }

    pub fn set_hosts_modal_tab(&mut self, tab: HostsTab, cx: &mut Context<Self>) {
        if self.editor.tab != tab {
            self.icon_picker = None;
            self.agent.dismiss();
            self.clear_host_probe(cx);
            self.editor.tab = tab;
            self.operations_tab(tab, cx);
            self.editor.setup_agent = false;
            self.editor.confirm_delete = None;
            self.editor.error = None;
            if matches!(tab, HostsTab::List | HostsTab::Monitoring) {
                self.reload_host_configs(cx);
            }
            if tab == HostsTab::Notifications {
                self.refresh_notification_permission(cx);
            } else if tab == HostsTab::Monitoring {
                self.check_daemon(cx);
            }
            cx.notify();
        }
    }

    fn reload_host_configs(&mut self, cx: &mut Context<Self>) {
        if self.editor.saving {
            return;
        }
        self.editor.generation = self.editor.generation.wrapping_add(1);
        let generation = self.editor.generation;
        let client = self.client.clone();
        let load = self.runtime.spawn_blocking(move || {
            let configs = load_host_configs_from(client.catalog())?;
            let aliases = client.available_aliases(&configs);
            Ok::<_, anyhow::Error>((configs, aliases))
        });
        cx.spawn(async move |this, cx| {
            let result = load.await.unwrap_or_else(|e| Err(e.into()));
            let _ = this.update(cx, |ctrl, cx| {
                if ctrl.editor.generation != generation
                    || ctrl.active_modal != ActiveModal::ManageHosts
                {
                    return;
                }
                match result {
                    Ok((configs, aliases)) => {
                        ctrl.editor.configs = configs;
                        ctrl.editor.aliases = aliases;
                    }
                    Err(err) => {
                        ctrl.editor.configs.clear();
                        ctrl.editor.aliases.clear();
                        ctrl.editor.error = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn clear_host_probe(&mut self, cx: &mut Context<Self>) {
        self.editor.probe_generation = self.editor.probe_generation.wrapping_add(1);
        self.editor.probing = false;
        self.editor.probe_result = None;
        self.editor.error = None;
        cx.notify();
    }

    pub fn probe_candidate_host(&mut self, ssh_target: String, cx: &mut Context<Self>) {
        let trimmed = ssh_target.trim().to_string();
        if trimmed.is_empty() {
            self.editor.error = Some(
                L10n::pick(
                    self.language,
                    "Укажите SSH-алиас или user@host для проверки",
                    "Enter an SSH alias or user@host to probe",
                )
                .to_string(),
            );
            cx.notify();
            return;
        }

        self.editor.probe_generation = self.editor.probe_generation.wrapping_add(1);
        let generation = self.editor.probe_generation;
        self.editor.probing = true;
        self.editor.probe_result = None;
        self.editor.error = None;
        cx.notify();

        let client = self.client.clone();
        let rt = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let result = rt
                .spawn(async move { client.probe_new_host(&trimmed).await })
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("join error: {e}")));

            let _ = this.update(cx, |ctrl, cx| {
                if ctrl.editor.probe_generation != generation {
                    return;
                }
                ctrl.editor.probing = false;
                match result {
                    Ok(info) => {
                        ctrl.editor.probe_result = Some(Ok(info.clone()));
                        cx.emit(AppEvent::HostProbeFinished(info));
                    }
                    Err(err) => {
                        ctrl.editor.probe_result = Some(Err(err.to_string()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn add_host(&mut self, config: HostConfig, cx: &mut Context<Self>) {
        if self.editor.tab != HostsTab::Add || self.editor.probing || self.editor.saving {
            return;
        }
        if self.editor.needs_setup_probe() {
            self.probe_candidate_host(config.ssh, cx);
        } else if !self.editor.setup_agent || !self.agent.busy {
            self.edit_host_config(ConfigEdit::Add(Box::new(config)), cx);
        }
    }

    pub fn request_remove_host(&mut self, name: String, cx: &mut Context<Self>) {
        if self.editor.configs.len() <= 1 || self.editor.saving || self.editor.tab != HostsTab::List
        {
            return;
        }
        self.icon_picker = None;
        if self.editor.confirm_delete.as_deref() != Some(name.as_str()) {
            self.editor.confirm_delete = Some(name);
            self.editor.error = None;
            cx.notify();
            return;
        }
        self.editor.confirm_delete = None;
        self.edit_host_config(ConfigEdit::Remove(name), cx);
    }

    fn edit_host_config(&mut self, edit: ConfigEdit, cx: &mut Context<Self>) {
        if self.updates.applying
            || self.editor.saving
            || self.active_modal != ActiveModal::ManageHosts
        {
            return;
        }
        self.editor.saving = true;
        let setup_agent = self.editor.setup_agent && !self.client.is_demo();
        self.editor.generation = self.editor.generation.wrapping_add(1);
        let generation = self.editor.generation;
        cx.notify();
        let client = self.client.clone();
        let write = self.runtime.spawn_blocking(move || {
            let (configs, name, added) = match edit {
                ConfigEdit::Add(config) => {
                    let name = config.name.trim().to_owned();
                    (add_host_config_to(client.catalog(), *config)?, name, true)
                }
                ConfigEdit::Remove(name) => (
                    remove_host_config_from(client.catalog(), &name)?,
                    name,
                    false,
                ),
            };
            let aliases = client.available_aliases(&configs);
            Ok::<_, anyhow::Error>((configs, aliases, name, added))
        });
        cx.spawn(async move |this, cx| {
            let result = write.await.unwrap_or_else(|e| Err(e.into()));
            let _ = this.update(cx, |ctrl, cx| {
                ctrl.editor.saving = false;
                let editing = ctrl.editor.generation == generation
                    && ctrl.active_modal == ActiveModal::ManageHosts;
                match result {
                    Ok((configs, aliases, name, added)) => {
                        ctrl.editor.configs = configs;
                        ctrl.editor.aliases = aliases;
                        if added && editing && ctrl.editor.tab == HostsTab::Add {
                            ctrl.reset_log();
                            ctrl.selected_host = name.clone();
                            if setup_agent && !ctrl.agent.busy {
                                // Keep the new machine visible even in a long catalog.
                                ctrl.editor.configs.sort_by_key(|h| h.name != name);
                                ctrl.editor.setup_agent = false;
                                ctrl.editor.tab = HostsTab::Monitoring;
                                ctrl.clear_host_probe(cx);
                                ctrl.check_daemon(cx);
                                ctrl.agent_intent(&name, super::AgentIntent::Setup, cx);
                            } else {
                                ctrl.close_modal(cx);
                            }
                        } else if !added {
                            ctrl.set_machine_icon(&name, "auto");
                            ctrl.hosts.retain(|h| !h.name.eq_ignore_ascii_case(&name));
                            ctrl.history
                                .retain(|job| !job.host.eq_ignore_ascii_case(&name));
                            if ctrl.selected_host.eq_ignore_ascii_case(&name) {
                                ctrl.selected_host = ctrl
                                    .hosts
                                    .first()
                                    .map(|host| host.name.clone())
                                    .unwrap_or_default();
                            }
                            if ctrl
                                .log
                                .key
                                .as_ref()
                                .is_some_and(|(host, _)| host.eq_ignore_ascii_case(&name))
                            {
                                ctrl.reset_log();
                            }
                        }
                        let msg = match (ctrl.language, added) {
                            (Language::Ru, true) => format!("Добавлена машина {name}"),
                            (Language::En, true) => format!("Added machine {name}"),
                            (Language::Ru, false) => format!("Удалена машина {name}"),
                            (Language::En, false) => format!("Removed machine {name}"),
                        };
                        ctrl.set_toast(msg, false, cx);
                        ctrl.hosts_changed(cx);
                    }
                    Err(err) if editing => ctrl.editor.error = Some(err.to_string()),
                    Err(err) => ctrl.set_toast(err.to_string(), true, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn cancel_remove_host(&mut self, cx: &mut Context<Self>) {
        if self.editor.confirm_delete.is_some() {
            self.editor.confirm_delete = None;
            cx.notify();
        }
    }
}
