mod actions;
pub(crate) mod activity;
mod agents;
pub(crate) use agents::{AgentIntent, AgentPanel};
mod cleanup;
pub(crate) mod comparison;
mod daemon;
mod forward;
mod hosts;
mod infrastructure;
pub(crate) use infrastructure::Section as WorkerSection;
mod logs;
mod monitor;
mod notifications;
pub(crate) use notifications::NotificationKind;
mod operations;
mod parallel;
mod queue;
mod rerun;

use fleet_core::{
    FleetClient, FleetJob, HistoryJob, HostProbeInfo, HostStatus, Language, ThemePreference,
};
use fleet_macos::{
    StatusBarController, load_language, load_theme_preference, save_language, save_theme_preference,
};
use gpui_kit::{Context, EventEmitter};
use std::sync::Arc;
use std::time::Instant;
use tokio::runtime::Runtime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockTab {
    LiveLog,
    History,
    Queue,
    RexTabs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HostsTab {
    #[default]
    List,
    Add,
    Monitoring,
    Appearance,
    Notifications,
    Integrations,
    Diagnostics,
    Infrastructure,
    Statistics,
    Updates,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActiveModal {
    None,
    CommandPalette,
    StopJob { host: String, job_id: String },
    Clean,
    RunTask,
    ParallelTests,
    ManageHosts,
}

#[derive(Debug, Clone)]
pub enum AppEvent {
    StatusUpdated,
    LaunchFinished { failed: bool },
    OpenMainWindow,
    JobInspected,
    LogUpdated,
    ThemeChanged,
    LanguageChanged,
    ModalOpened(ActiveModal),
    HostProbeFinished(HostProbeInfo),
    RenameStarted { label: String, code: String },
}

#[derive(Debug, Clone)]
pub struct ToastMessage {
    pub text: String,
    pub is_error: bool,
    pub created_at: Instant,
}

pub struct FleetController {
    runtime: Arc<Runtime>,
    pub(crate) client: FleetClient,
    status_bar: Option<StatusBarController>,

    monitor: monitor::FleetMonitor,
    pub hosts: Vec<HostStatus>,
    pub selected_host: String,
    pub probe_ms: u64,
    pub last_error: Option<String>,
    pub is_polling: bool,
    pub auto_refresh: bool,
    pub(crate) group_by_project: bool,
    pub theme_preference: ThemePreference,
    pub language: Language,
    pub(crate) notifications: notifications::Notifications,
    pub(crate) daemon: daemon::DaemonSettings,
    pub(crate) agent: AgentPanel,
    pub(crate) health: operations::Health,
    pub(crate) infra: infrastructure::Panel,
    pub(crate) login: infrastructure::Login,
    pub(crate) stats: operations::Statistics,
    pub(crate) updates: operations::Updates,

    pub dock_tab: DockTab,
    pub queue: Vec<fleet_core::QueueEntry>,
    pub(crate) map: activity::MapActivity,
    pub(crate) queue_state: queue::QueueState,
    pub show_protected_containers: bool,
    /// Shared with the commands. Turned off, neither opens nor reads Rex tabs.
    pub(crate) rex: bool,
    pub(crate) mcp: bool,

    pub(crate) log: logs::LogSession,
    pub(crate) forward: Option<forward::Preview>,
    pub(crate) parallel: parallel::ParallelTests,
    reruns: rerun::LaunchHistory,

    // History cache (arrives with every status poll)
    pub history: Vec<HistoryJob>,
    pub(crate) editor: hosts::HostEditor,
    pub(crate) machine_icons: std::collections::HashMap<String, String>,
    pub(crate) icon_picker: Option<String>,
    pub(crate) cleanup: cleanup::CleanupState,

    pub active_modal: ActiveModal,
    pub run_task_default_host: String,
    pub busy_action: bool,
    pub toast: Option<ToastMessage>,
}

impl EventEmitter<AppEvent> for FleetController {}

impl FleetController {
    #[cfg(feature = "screenshots")]
    pub(crate) fn mark_demo_snapshot_fresh(&mut self) {
        self.monitor.last_success = Some(Instant::now());
    }

    pub fn new(
        runtime: Arc<Runtime>,
        status_bar: Option<StatusBarController>,
        client: FleetClient,
    ) -> Self {
        Self {
            runtime,
            health: Default::default(),
            infra: Default::default(),
            login: Default::default(),
            stats: Default::default(),
            updates: operations::Updates::new(&client),
            machine_icons: if client.is_demo() {
                Default::default()
            } else {
                serde_json::from_str(&fleet_macos::defaults::machine_icons()).unwrap_or_default()
            },
            icon_picker: None,
            rex: fleet_core::settings::rex(client.catalog()),
            mcp: !client.is_demo() && fleet_core::settings::mcp(client.catalog()),
            client,
            status_bar,
            hosts: Vec::new(),
            selected_host: String::new(),
            probe_ms: 0,
            last_error: None,
            is_polling: false,
            auto_refresh: true,
            group_by_project: false,
            theme_preference: load_theme_preference(),
            language: load_language(),
            notifications: notifications::Notifications::new(),
            daemon: Default::default(),
            agent: Default::default(),
            dock_tab: DockTab::LiveLog,
            queue: Vec::new(),
            map: Default::default(),
            queue_state: Default::default(),
            show_protected_containers: false,
            editor: Default::default(),
            cleanup: Default::default(),
            log: logs::LogSession::default(),
            forward: None,
            parallel: Default::default(),
            reruns: Default::default(),
            history: Vec::new(),
            active_modal: ActiveModal::None,
            run_task_default_host: "auto".to_string(),
            busy_action: false,
            toast: None,
            monitor: monitor::FleetMonitor::default(),
        }
    }

    /// Give the result of a background task to `done` if the controller still exists.
    fn on_done<T: 'static>(
        task: impl Future<Output = anyhow::Result<T>> + 'static,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, anyhow::Result<T>, &mut Context<Self>) + 'static,
    ) {
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |ctrl, cx| done(ctrl, result, cx));
        })
        .detach();
    }

    fn background<T: Send + 'static>(
        &self,
        work: impl Future<Output = anyhow::Result<T>> + Send + 'static,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, anyhow::Result<T>, &mut Context<Self>) + 'static,
    ) {
        let task = self.runtime.spawn(work);
        let joined = async { task.await.map_err(|e| anyhow::anyhow!("join error: {e}"))? };
        Self::on_done(joined, cx, done);
    }

    pub fn selected_host_data(&self) -> Option<&HostStatus> {
        self.hosts
            .iter()
            .find(|h| h.name == self.selected_host)
            .or_else(|| self.hosts.first())
    }

    pub fn online_count(&self) -> (usize, usize) {
        let monitored = self.hosts.iter().filter(|h| h.transport != "disabled");
        (
            monitored.clone().filter(|h| h.reachable).count(),
            monitored.count(),
        )
    }

    pub fn total_hygiene_issues(&self) -> usize {
        self.cleanup.audit.stale_containers.len() + self.cleanup.audit.mutagen_issues.len()
    }

    pub fn total_disk_free_gb(&self) -> f64 {
        self.hosts
            .iter()
            .filter(|h| h.reachable)
            .map(|h| h.disk_free_gb)
            .sum()
    }

    pub fn all_active_jobs(&self) -> Vec<(&HostStatus, &FleetJob)> {
        let mut out = Vec::new();
        for h in &self.hosts {
            for j in &h.jobs {
                out.push((h, j));
            }
        }
        out
    }

    pub fn select_host(&mut self, name: String, cx: &mut Context<Self>) {
        if self.selected_host != name {
            self.selected_host = name;
            self.reset_log();
            self.show_protected_containers = false;
            self.refresh_selected_log(cx);
            cx.notify();
        }
    }

    pub fn set_dock_tab(&mut self, tab: DockTab, cx: &mut Context<Self>) {
        if tab == DockTab::Queue {
            self.open_queue(cx);
            return;
        }
        self.dock_tab = tab;
        self.refresh_selected_log(cx);
        if tab != DockTab::LiveLog {
            self.refresh_status(cx);
        }
        cx.notify();
    }

    pub(crate) fn toggle_rex(&mut self, cx: &mut Context<Self>) {
        let on = !self.rex;
        if !self.client.is_demo()
            && let Err(e) = fleet_core::settings::save_rex(self.client.catalog(), on)
        {
            self.editor.error = Some(format!("{e:#}"));
            cx.notify();
            return;
        }
        self.editor.error = None;
        self.set_rex(on, cx);
    }

    pub(crate) fn toggle_mcp(&mut self, cx: &mut Context<Self>) {
        let on = !self.mcp;
        if !self.client.is_demo()
            && let Err(e) = fleet_core::settings::save_mcp(self.client.catalog(), on)
        {
            self.editor.error = Some(format!("{e:#}"));
        } else {
            self.editor.error = None;
            self.mcp = on;
        }
        cx.notify();
    }

    fn set_rex(&mut self, on: bool, cx: &mut Context<Self>) {
        self.rex = on;
        if !on && self.dock_tab == DockTab::RexTabs {
            self.set_dock_tab(DockTab::LiveLog, cx);
        }
        cx.notify();
    }

    pub fn toggle_protected_containers(&mut self, cx: &mut Context<Self>) {
        self.show_protected_containers = !self.show_protected_containers;
        cx.notify();
    }

    pub fn toggle_auto_refresh(&mut self, cx: &mut Context<Self>) {
        self.auto_refresh = !self.auto_refresh;
        cx.notify();
    }

    pub fn cycle_theme(&mut self, cx: &mut Context<Self>) {
        self.set_theme(self.theme_preference.cycle(), cx);
    }

    pub(crate) fn set_theme(&mut self, preference: ThemePreference, cx: &mut Context<Self>) {
        if self.theme_preference == preference {
            return;
        }
        self.theme_preference = preference;
        save_theme_preference(self.theme_preference);
        cx.emit(AppEvent::ThemeChanged);
        cx.notify();
    }

    pub fn toggle_language(&mut self, cx: &mut Context<Self>) {
        self.set_language(self.language.toggle(), cx);
    }

    pub(crate) fn set_language(&mut self, language: Language, cx: &mut Context<Self>) {
        if self.language == language {
            return;
        }
        self.language = language;
        save_language(self.language);
        cx.emit(AppEvent::LanguageChanged);
        cx.notify();
    }

    pub(crate) fn open_command_palette(&mut self, cx: &mut Context<Self>) {
        if self.active_modal == ActiveModal::None {
            self.active_modal = ActiveModal::CommandPalette;
            cx.notify();
        }
    }

    pub fn open_clean_modal(&mut self, cx: &mut Context<Self>) {
        self.icon_picker = None;
        self.active_modal = ActiveModal::Clean;
        self.cleanup.selected.clear();
        self.cleanup.confirm_delete = false;
        self.cleanup.mutagen_inspect_text = None;
        self.refresh_status(cx);
        self.refresh_clean_audit(cx);
        cx.notify();
    }

    pub fn open_run_task_modal(&mut self, default_host: Option<String>, cx: &mut Context<Self>) {
        if self.map.launching() {
            self.set_toast(
                fleet_core::L10n::pick(
                    self.language,
                    "Дождитесь завершения запуска.",
                    "Wait for the current launch to finish.",
                ),
                false,
                cx,
            );
            return;
        }
        if self.needs_first_worker() {
            if self.active_modal == ActiveModal::None {
                self.open_first_worker(cx);
            }
            return;
        }
        self.run_task_default_host = default_host.unwrap_or_else(|| "auto".to_string());
        self.icon_picker = None;
        self.active_modal = ActiveModal::RunTask;
        cx.emit(AppEvent::ModalOpened(ActiveModal::RunTask));
        cx.notify();
    }

    pub fn close_modal(&mut self, cx: &mut Context<Self>) {
        if self.active_modal == ActiveModal::CommandPalette {
            self.active_modal = ActiveModal::None;
            cx.notify();
            return;
        }
        if self.active_modal != ActiveModal::None {
            self.editor.generation = self.editor.generation.wrapping_add(1);
            if self.active_modal == ActiveModal::ManageHosts && self.editor.tab == HostsTab::Updates
            {
                self.updates.notice = None;
            }
            self.active_modal = ActiveModal::None;
            self.icon_picker = None;
            self.health.confirm = false;
            self.updates.confirm = false;
            self.updates.confirm_scope = false;
            self.cleanup.confirm_delete = false;
            self.cleanup.mutagen_inspect_text = None;
            self.cleanup.mutagen_generation = self.cleanup.mutagen_generation.wrapping_add(1);
            self.editor.confirm_delete = None;
            self.editor.renaming = None;
            self.agent.dismiss();
            self.editor.probe_generation = self.editor.probe_generation.wrapping_add(1);
            self.editor.probing = false;
            self.editor.error = None;
            cx.notify();
        }
    }

    pub fn set_toast(&mut self, text: impl Into<String>, is_error: bool, cx: &mut Context<Self>) {
        self.toast = Some(ToastMessage {
            text: text.into(),
            is_error,
            created_at: Instant::now(),
        });
        cx.notify();
    }

    pub fn request_open_main_window(&mut self, cx: &mut Context<Self>) {
        cx.emit(AppEvent::OpenMainWindow);
    }
}
