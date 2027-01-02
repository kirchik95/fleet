use super::{ActiveModal, AppEvent, FleetController, HostsTab};
use fleet_core::HostProbeInfo;
use fleet_core::{
    HostConfig, L10n, Language, add_host_config_to, load_host_configs_from,
    remove_host_config_from, rename_host_config_to, reorder_host_configs_to,
    ssh_failure::NotConnected,
};
use gpui_kit::Context;

#[derive(Default)]
pub(crate) struct HostEditor {
    pub(crate) configs: Vec<HostConfig>,
    pub(crate) saving: bool,
    /// A new order is being written. The list already shows it.
    pub(crate) ordering: bool,
    pub(crate) renaming: Option<String>,
    pub(crate) setup_agent: bool,
    pub(crate) first_worker: bool,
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
        // The guided flow checks SSH first. A failed check still permits
        // manual entry unless installing the agent was explicitly requested.
        (self.first_worker && self.probe_result.is_none())
            || (self.setup_agent && !matches!(self.probe_result, Some(Ok(_))))
    }
}

enum ConfigEdit {
    Add(Box<HostConfig>),
    Remove(String),
    Group {
        name: String,
        group: String,
        member: bool,
    },
    Rename {
        name: String,
        label: String,
        code: String,
    },
    Order(Vec<String>),
}

enum Edited {
    Added(String),
    Removed(String),
    Group(String),
    Renamed(String),
    Ordered,
}

/// `name` takes the place of `target`. The machines between them shift by one.
fn moved(mut names: Vec<String>, name: &str, target: &str) -> Option<Vec<String>> {
    let from = names.iter().position(|n| n == name)?;
    let to = names.iter().position(|n| n == target)?;
    if from == to {
        return None;
    }
    let item = names.remove(from);
    names.insert(to, item);
    Some(names)
}

impl FleetController {
    /// The label of a machine. Keep the worker name for commands, job lookups and stored keys.
    pub(crate) fn title<'a>(&'a self, name: &'a str) -> &'a str {
        if let Some(host) = self.hosts.iter().find(|h| h.name == name) {
            host.title()
        } else if let Some(config) = self.editor.configs.iter().find(|h| h.name == name) {
            config.title()
        } else {
            name
        }
    }

    fn can_edit_row(&self, name: &str) -> bool {
        self.active_modal == ActiveModal::ManageHosts
            && self.editor.tab == HostsTab::List
            && !self.editor.saving
            && self.editor.confirm_delete.is_none()
            && self.editor.configs.iter().any(|h| h.name == name)
    }

    pub(crate) fn toggle_icon_picker(&mut self, name: &str, cx: &mut Context<Self>) {
        if self.can_edit_row(name) {
            self.editor.renaming = None;
            self.icon_picker = (self.icon_picker.as_deref() != Some(name)).then(|| name.to_owned());
            cx.notify();
        }
    }

    pub(crate) fn choose_machine_icon(&mut self, name: &str, id: &str, cx: &mut Context<Self>) {
        if self.icon_picker.as_deref() != Some(name) || !self.can_edit_row(name) {
            return;
        }
        self.icon_picker = None;
        self.set_machine_icon(name, id);
        cx.notify();
    }

    pub(crate) fn set_worker_group(
        &mut self,
        name: &str,
        group: &str,
        member: bool,
        cx: &mut Context<Self>,
    ) {
        if self.can_edit_row(name) && self.editor.renaming.is_none() {
            self.editor.error = None;
            self.edit_host_config(
                ConfigEdit::Group {
                    name: name.into(),
                    group: group.into(),
                    member,
                },
                cx,
            );
        }
    }

    pub(crate) fn toggle_rename(&mut self, name: &str, cx: &mut Context<Self>) {
        if !self.can_edit_row(name) {
            return;
        }
        self.icon_picker = None;
        self.editor.error = None;
        if self.editor.renaming.as_deref() == Some(name) {
            self.editor.renaming = None;
        } else if let Some(config) = self.editor.configs.iter().find(|h| h.name == name) {
            cx.emit(AppEvent::RenameStarted {
                label: config.title().to_owned(),
                code: config.short_name.clone(),
            });
            self.editor.renaming = Some(name.to_owned());
        }
        cx.notify();
    }

    pub(crate) fn rename_host(&mut self, label: String, code: String, cx: &mut Context<Self>) {
        if let Some(name) = self.editor.renaming.clone()
            && self.can_edit_row(&name)
        {
            self.editor.error = None;
            self.edit_host_config(ConfigEdit::Rename { name, label, code }, cx);
        }
    }

    /// Put one machine in the place of another. The menu bar and the CLI use the same order.
    pub(crate) fn move_host(&mut self, name: &str, target: &str, cx: &mut Context<Self>) {
        if self.updates.applying || self.editor.saving || self.editor.ordering {
            return;
        }
        let names = if self.active_modal == ActiveModal::ManageHosts {
            self.editor.configs.iter().map(|h| h.name.clone()).collect()
        } else {
            self.hosts.iter().map(|h| h.name.clone()).collect()
        };
        let Some(order) = moved(names, name, target) else {
            return;
        };
        // Show the result at once. A failed write restores the saved order.
        let rank = |name: &str| order.iter().position(|n| n == name);
        self.hosts.sort_by_key(|h| rank(&h.name));
        self.editor.configs.sort_by_key(|h| rank(&h.name));
        self.edit_host_config(ConfigEdit::Order(order), cx);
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

    fn start_tab(&mut self, tab: HostsTab, cx: &mut Context<Self>) {
        self.icon_picker = None;
        self.agent.dismiss();
        self.clear_host_probe(cx);
        self.editor.tab = tab;
        self.editor.setup_agent = false;
        self.editor.first_worker = false;
        self.editor.confirm_delete = None;
        self.editor.renaming = None;
    }

    pub(crate) fn open_first_worker(&mut self, cx: &mut Context<Self>) {
        self.open_hosts_modal(HostsTab::Add, cx);
        self.editor.first_worker = true;
    }

    pub fn open_hosts_modal(&mut self, tab: HostsTab, cx: &mut Context<Self>) {
        self.start_tab(tab, cx);
        if !self.client.is_demo() {
            // The file can change outside the app.
            self.mcp = fleet_core::settings::mcp(self.client.catalog());
            let on = fleet_core::settings::rex(self.client.catalog());
            self.set_rex(on, cx);
        }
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
            self.start_tab(tab, cx);
            self.operations_tab(tab, cx);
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
        Self::on_done(async move { load.await? }, cx, move |ctrl, result, cx| {
            if ctrl.editor.generation != generation || ctrl.active_modal != ActiveModal::ManageHosts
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
        let work = async move { client.probe_new_host(&trimmed).await };
        self.background(work, cx, move |ctrl, result, cx| {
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
                    let text = match err.downcast_ref::<NotConnected>() {
                        Some(failure) => failure.message(ctrl.language),
                        None => err.to_string(),
                    };
                    ctrl.editor.probe_result = Some(Err(text));
                }
            }
            cx.notify();
        });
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

    fn can_remove_host(&self) -> bool {
        self.editor.configs.len() > 1 && !self.editor.saving && self.editor.tab == HostsTab::List
    }

    /// Only asks. A fast double click on the trash must not remove the worker.
    pub fn request_remove_host(&mut self, name: String, cx: &mut Context<Self>) {
        if !self.can_remove_host() {
            return;
        }
        self.icon_picker = None;
        self.editor.renaming = None;
        self.editor.confirm_delete = Some(name);
        self.editor.error = None;
        cx.notify();
    }

    pub fn confirm_remove_host(&mut self, name: String, cx: &mut Context<Self>) {
        if !self.can_remove_host() || self.editor.confirm_delete.as_ref() != Some(&name) {
            return;
        }
        self.editor.confirm_delete = None;
        self.edit_host_config(ConfigEdit::Remove(name), cx);
    }

    fn edit_host_config(&mut self, edit: ConfigEdit, cx: &mut Context<Self>) {
        let ordering = matches!(edit, ConfigEdit::Order(_));
        if self.updates.applying
            || self.editor.saving
            || self.editor.ordering
            || (!ordering && self.active_modal != ActiveModal::ManageHosts)
        {
            return;
        }
        if ordering {
            self.editor.ordering = true;
        } else {
            self.editor.saving = true;
        }
        let setup_agent = self.editor.setup_agent && !self.client.is_demo();
        self.editor.generation = self.editor.generation.wrapping_add(1);
        let generation = self.editor.generation;
        cx.notify();
        let client = self.client.clone();
        let write = self.runtime.spawn_blocking(move || {
            let path = client.catalog();
            let (configs, edited) = match edit {
                ConfigEdit::Add(config) => {
                    let name = config.name.trim().to_owned();
                    (add_host_config_to(path, *config)?, Edited::Added(name))
                }
                ConfigEdit::Remove(name) => {
                    (remove_host_config_from(path, &name)?, Edited::Removed(name))
                }
                ConfigEdit::Group {
                    name,
                    group,
                    member,
                } => (
                    fleet_core::hosts_config::set_worker_group(path, &name, &group, member)?,
                    Edited::Group(name),
                ),
                ConfigEdit::Rename { name, label, code } => (
                    rename_host_config_to(path, &name, &label, &code)?,
                    Edited::Renamed(name),
                ),
                ConfigEdit::Order(names) => {
                    (reorder_host_configs_to(path, &names)?, Edited::Ordered)
                }
            };
            let aliases = client.available_aliases(&configs);
            Ok::<_, anyhow::Error>((configs, aliases, edited))
        });
        Self::on_done(async move { write.await? }, cx, move |ctrl, result, cx| {
            if ordering {
                ctrl.editor.ordering = false;
            } else {
                ctrl.editor.saving = false;
            }
            let editing = ctrl.editor.generation == generation
                && ctrl.active_modal == ActiveModal::ManageHosts;
            match result {
                Ok((configs, aliases, edited)) => {
                    ctrl.editor.configs = configs;
                    ctrl.editor.aliases = aliases;
                    ctrl.finish_edit(edited, editing, setup_agent, cx);
                    ctrl.hosts_changed(cx);
                }
                Err(err) if ordering => {
                    ctrl.set_toast(err.to_string(), true, cx);
                    ctrl.reload_host_configs(cx);
                    ctrl.hosts_changed(cx);
                }
                Err(err) if editing => ctrl.editor.error = Some(err.to_string()),
                Err(err) => ctrl.set_toast(err.to_string(), true, cx),
            }
            cx.notify();
        });
    }

    fn finish_edit(
        &mut self,
        edited: Edited,
        editing: bool,
        setup_agent: bool,
        cx: &mut Context<Self>,
    ) {
        let lang = self.language;
        let message = match edited {
            Edited::Added(name) => {
                if editing && self.editor.tab == HostsTab::Add {
                    self.reset_log();
                    self.selected_host = name.clone();
                    if setup_agent && !self.agent.busy {
                        // Keep the new machine visible even in a long catalog.
                        self.editor.configs.sort_by_key(|h| h.name != name);
                        self.editor.setup_agent = false;
                        self.editor.tab = HostsTab::Monitoring;
                        self.operations_tab(HostsTab::Monitoring, cx);
                        self.clear_host_probe(cx);
                        self.check_daemon(cx);
                        self.agent_intent(&name, super::AgentIntent::Setup, cx);
                    } else {
                        self.close_modal(cx);
                    }
                }
                match lang {
                    Language::Ru => format!("Добавлена машина {name}"),
                    Language::En => format!("Added machine {name}"),
                }
            }
            Edited::Removed(name) => {
                let other = |host: &str| !host.eq_ignore_ascii_case(&name);
                self.set_machine_icon(&name, "auto");
                self.hosts.retain(|h| other(&h.name));
                self.history.retain(|job| other(&job.host));
                if !other(&self.selected_host) {
                    self.selected_host = self
                        .hosts
                        .first()
                        .map(|host| host.name.clone())
                        .unwrap_or_default();
                }
                if self.log.key.as_ref().is_some_and(|(host, _)| !other(host)) {
                    self.reset_log();
                }
                match lang {
                    Language::Ru => format!("Удалена машина {name}"),
                    Language::En => format!("Removed machine {name}"),
                }
            }
            Edited::Group(name) => {
                if let Some(config) = self.editor.configs.iter().find(|h| h.name == name)
                    && let Some(host) = self.hosts.iter_mut().find(|h| h.name == name)
                {
                    host.capabilities.clone_from(&config.capabilities);
                }
                return;
            }
            Edited::Renamed(name) => {
                self.editor.renaming = None;
                if let Some(config) = self.editor.configs.iter().find(|h| h.name == name)
                    && let Some(host) = self.hosts.iter_mut().find(|h| h.name == name)
                {
                    host.display_name = config.display_name.clone();
                    host.short_name = config.short_name.clone();
                }
                let label = self.title(&name);
                match lang {
                    Language::Ru => format!("Имя машины {name} в Fleet: {label}"),
                    Language::En => format!("{name} is shown as {label}"),
                }
            }
            Edited::Ordered => return,
        };
        self.set_toast(message, false, cx);
    }

    pub fn cancel_remove_host(&mut self, cx: &mut Context<Self>) {
        if self.editor.confirm_delete.is_some() {
            self.editor.confirm_delete = None;
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{HostEditor, moved};

    #[test]
    fn first_worker_checks_ssh_without_requiring_an_agent() {
        assert!(!HostEditor::default().needs_setup_probe());
        let mut editor = HostEditor {
            first_worker: true,
            ..Default::default()
        };
        assert!(editor.needs_setup_probe());
        editor.probe_result = Some(Err("offline".into()));
        assert!(!editor.needs_setup_probe());
        editor.setup_agent = true;
        assert!(editor.needs_setup_probe());
    }

    #[test]
    fn a_moved_machine_takes_the_place_of_the_target() {
        let names = || ["a", "b", "c", "d"].map(String::from).to_vec();
        assert_eq!(moved(names(), "a", "c").unwrap(), ["b", "c", "a", "d"]);
        assert_eq!(moved(names(), "d", "b").unwrap(), ["a", "d", "b", "c"]);
        assert_eq!(moved(names(), "b", "a").unwrap(), ["b", "a", "c", "d"]);
        for (name, target) in [("a", "a"), ("x", "a"), ("a", "x")] {
            assert!(moved(names(), name, target).is_none());
        }
    }
}
