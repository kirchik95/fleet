use super::{ActiveModal, AppEvent, FleetController, HostsTab};
use fleet_core::{
    HostConfig, L10n, Language, add_host_config, list_available_ssh_aliases, load_host_configs,
    remove_host_config,
};
use gpui_kit::Context;

enum ConfigEdit {
    Add(Box<HostConfig>),
    Remove(String),
}

impl FleetController {
    pub fn open_hosts_modal(&mut self, tab: HostsTab, cx: &mut Context<Self>) {
        self.hosts_modal_tab = tab;
        self.hosts_confirm_delete = None;
        self.host_probing = false;
        self.host_probe_gen = self.host_probe_gen.wrapping_add(1);
        self.host_probe_result = None;
        self.hosts_form_error = None;
        self.reload_host_configs(cx);
        self.active_modal = ActiveModal::ManageHosts;
        cx.emit(AppEvent::ModalOpened(ActiveModal::ManageHosts));
        cx.notify();
    }

    pub fn set_hosts_modal_tab(&mut self, tab: HostsTab, cx: &mut Context<Self>) {
        if self.hosts_modal_tab != tab {
            self.clear_host_probe(cx);
            self.hosts_modal_tab = tab;
            self.hosts_confirm_delete = None;
            self.hosts_form_error = None;
            if tab == HostsTab::List {
                self.reload_host_configs(cx);
            }
            cx.notify();
        }
    }

    fn reload_host_configs(&mut self, cx: &mut Context<Self>) {
        if self.hosts_saving {
            return;
        }
        self.config_generation = self.config_generation.wrapping_add(1);
        let generation = self.config_generation;
        let load = self.runtime.spawn_blocking(|| {
            let configs = load_host_configs()?;
            let aliases = list_available_ssh_aliases(&configs);
            Ok::<_, anyhow::Error>((configs, aliases))
        });
        cx.spawn(async move |this, cx| {
            let result = load.await.unwrap_or_else(|e| Err(e.into()));
            let _ = this.update(cx, |ctrl, cx| {
                if ctrl.config_generation != generation
                    || ctrl.active_modal != ActiveModal::ManageHosts
                {
                    return;
                }
                match result {
                    Ok((configs, aliases)) => {
                        ctrl.host_configs = configs;
                        ctrl.ssh_aliases = aliases;
                    }
                    Err(err) => {
                        ctrl.host_configs.clear();
                        ctrl.ssh_aliases.clear();
                        ctrl.hosts_form_error = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn clear_host_probe(&mut self, cx: &mut Context<Self>) {
        self.host_probe_gen = self.host_probe_gen.wrapping_add(1);
        self.host_probing = false;
        self.host_probe_result = None;
        self.hosts_form_error = None;
        cx.notify();
    }

    pub fn probe_candidate_host(&mut self, ssh_target: String, cx: &mut Context<Self>) {
        let trimmed = ssh_target.trim().to_string();
        if trimmed.is_empty() {
            self.hosts_form_error = Some(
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

        self.host_probe_gen = self.host_probe_gen.wrapping_add(1);
        let generation = self.host_probe_gen;
        self.host_probing = true;
        self.host_probe_result = None;
        self.hosts_form_error = None;
        cx.notify();

        let client = self.client.clone();
        let rt = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let result = rt
                .spawn(async move { client.probe_new_host(&trimmed).await })
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("join error: {e}")));

            let _ = this.update(cx, |ctrl, cx| {
                if ctrl.host_probe_gen != generation {
                    return;
                }
                ctrl.host_probing = false;
                match result {
                    Ok(info) => {
                        ctrl.host_probe_result = Some(Ok(info.clone()));
                        cx.emit(AppEvent::HostProbeFinished(info));
                    }
                    Err(err) => {
                        ctrl.host_probe_result = Some(Err(err.to_string()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn add_host(&mut self, config: HostConfig, cx: &mut Context<Self>) {
        if self.hosts_modal_tab == HostsTab::Add && !self.host_probing {
            self.edit_host_config(ConfigEdit::Add(Box::new(config)), cx);
        }
    }

    pub fn request_remove_host(&mut self, name: String, cx: &mut Context<Self>) {
        if self.host_configs.len() <= 1
            || self.hosts_saving
            || self.hosts_modal_tab != HostsTab::List
        {
            return;
        }
        if self.hosts_confirm_delete.as_deref() != Some(name.as_str()) {
            self.hosts_confirm_delete = Some(name);
            self.hosts_form_error = None;
            cx.notify();
            return;
        }
        self.hosts_confirm_delete = None;
        self.edit_host_config(ConfigEdit::Remove(name), cx);
    }

    fn edit_host_config(&mut self, edit: ConfigEdit, cx: &mut Context<Self>) {
        if self.hosts_saving || self.active_modal != ActiveModal::ManageHosts {
            return;
        }
        self.hosts_saving = true;
        self.config_generation = self.config_generation.wrapping_add(1);
        let generation = self.config_generation;
        cx.notify();
        let write = self.runtime.spawn_blocking(move || {
            let (configs, name, added) = match edit {
                ConfigEdit::Add(config) => {
                    let name = config.name.trim().to_owned();
                    (add_host_config(*config)?, name, true)
                }
                ConfigEdit::Remove(name) => (remove_host_config(&name)?, name, false),
            };
            let aliases = list_available_ssh_aliases(&configs);
            Ok::<_, anyhow::Error>((configs, aliases, name, added))
        });
        cx.spawn(async move |this, cx| {
            let result = write.await.unwrap_or_else(|e| Err(e.into()));
            let _ = this.update(cx, |ctrl, cx| {
                ctrl.hosts_saving = false;
                let editing = ctrl.config_generation == generation
                    && ctrl.active_modal == ActiveModal::ManageHosts;
                match result {
                    Ok((configs, aliases, name, added)) => {
                        ctrl.host_configs = configs;
                        ctrl.ssh_aliases = aliases;
                        if added && editing {
                            ctrl.close_modal(cx);
                            ctrl.reset_log();
                            ctrl.selected_host = name.clone();
                        } else if !added {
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
                                .active_log_key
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
                    Err(err) if editing => ctrl.hosts_form_error = Some(err.to_string()),
                    Err(err) => ctrl.set_toast(err.to_string(), true, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn cancel_remove_host(&mut self, cx: &mut Context<Self>) {
        if self.hosts_confirm_delete.is_some() {
            self.hosts_confirm_delete = None;
            cx.notify();
        }
    }
}
