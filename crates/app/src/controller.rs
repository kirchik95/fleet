mod actions;
mod cleanup;
mod hosts;
mod logs;
mod monitor;

use fleet_core::{
    CleanAuditResponse, FleetClient, FleetJob, HistoryJob, HostConfig, HostProbeInfo, HostStatus,
    Language, ThemePreference,
};
use fleet_macos::{
    StatusBarController, load_language, load_theme_preference, save_language, save_theme_preference,
};
use gpui_kit::{Context, EventEmitter};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;
use tokio::runtime::Runtime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockTab {
    LiveLog,
    History,
    RexTabs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostsTab {
    List,
    Add,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveModal {
    None,
    Clean,
    RunTask,
    ManageHosts,
}

#[derive(Debug, Clone)]
pub enum AppEvent {
    OpenMainWindow,
    LogUpdated,
    ThemeChanged,
    LanguageChanged,
    ModalOpened(ActiveModal),
    HostProbeFinished(HostProbeInfo),
}

#[derive(Debug, Clone)]
pub struct ToastMessage {
    pub text: String,
    pub is_error: bool,
    pub created_at: Instant,
}

pub struct FleetController {
    runtime: Arc<Runtime>,
    client: FleetClient,
    status_bar: Option<StatusBarController>,

    monitor: monitor::FleetMonitor,
    pub hosts: Vec<HostStatus>,
    pub selected_host: String,
    pub probe_ms: u64,
    pub last_error: Option<String>,
    pub is_polling: bool,
    pub auto_refresh: bool,
    pub theme_preference: ThemePreference,
    pub language: Language,

    pub dock_tab: DockTab,
    pub show_protected_containers: bool,

    // Live log cache for the currently inspected job
    pub active_log_key: Option<(String, String)>,
    pub active_log_pinned: bool,
    pub active_log_text: String,
    pub active_log_loading: bool,
    log: logs::LogSession,

    // History cache (arrives with every status poll)
    pub history: Vec<HistoryJob>,
    // Hygiene / Clean cache
    pub clean_audit: CleanAuditResponse,
    pub clean_selected: HashSet<String>,
    pub clean_confirm_delete: bool,
    pub clean_loading: bool,
    pub clean_deleting: bool,
    mutagen_generation: u64,
    pub mutagen_inspect_text: Option<(String, String)>,

    // Manage Hosts modal cache
    pub host_configs: Vec<HostConfig>,
    pub hosts_saving: bool,
    config_generation: u64,
    pub ssh_aliases: Vec<String>,
    pub hosts_modal_tab: HostsTab,
    pub hosts_confirm_delete: Option<String>,
    pub host_probing: bool,
    host_probe_gen: u64,
    pub host_probe_result: Option<Result<HostProbeInfo, String>>,
    pub hosts_form_error: Option<String>,

    // Modal state
    pub active_modal: ActiveModal,
    pub run_task_default_host: String,
    pub busy_action: bool,
    pub toast: Option<ToastMessage>,
}

impl EventEmitter<AppEvent> for FleetController {}

impl FleetController {
    pub fn new(runtime: Arc<Runtime>, status_bar: Option<StatusBarController>) -> Self {
        Self {
            runtime,
            client: FleetClient::discover(),
            status_bar,
            hosts: Vec::new(),
            selected_host: String::new(),
            probe_ms: 0,
            last_error: None,
            is_polling: false,
            auto_refresh: true,
            theme_preference: load_theme_preference(),
            language: load_language(),
            dock_tab: DockTab::LiveLog,
            show_protected_containers: false,
            active_log_key: None,
            active_log_pinned: false,
            active_log_text: String::new(),
            active_log_loading: false,
            log: logs::LogSession::default(),
            history: Vec::new(),
            clean_audit: CleanAuditResponse::default(),
            clean_selected: HashSet::new(),
            clean_confirm_delete: false,
            clean_loading: false,
            clean_deleting: false,
            mutagen_inspect_text: None,
            host_configs: Vec::new(),
            ssh_aliases: Vec::new(),
            hosts_modal_tab: HostsTab::List,
            hosts_confirm_delete: None,
            host_probing: false,
            host_probe_gen: 0,
            host_probe_result: None,
            hosts_form_error: None,
            active_modal: ActiveModal::None,
            run_task_default_host: "auto".to_string(),
            busy_action: false,
            toast: None,
            monitor: monitor::FleetMonitor::default(),
            hosts_saving: false,
            config_generation: 0,
            mutagen_generation: 0,
        }
    }

    pub fn selected_host_data(&self) -> Option<&HostStatus> {
        self.hosts
            .iter()
            .find(|h| h.name == self.selected_host)
            .or_else(|| self.hosts.first())
    }

    pub fn online_count(&self) -> (usize, usize) {
        let online = self.hosts.iter().filter(|h| h.reachable).count();
        (online, self.hosts.len())
    }

    pub fn total_stale_containers(&self) -> usize {
        self.clean_audit.stale_containers.len()
    }

    pub fn total_mutagen_issues(&self) -> usize {
        self.clean_audit.mutagen_issues.len()
    }

    pub fn total_hygiene_issues(&self) -> usize {
        self.total_stale_containers() + self.total_mutagen_issues()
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
        self.dock_tab = tab;
        self.refresh_selected_log(cx);
        if tab != DockTab::LiveLog {
            self.refresh_status(cx);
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
        self.theme_preference = self.theme_preference.cycle();
        save_theme_preference(self.theme_preference);
        cx.emit(AppEvent::ThemeChanged);
        cx.notify();
    }

    pub fn toggle_language(&mut self, cx: &mut Context<Self>) {
        self.language = self.language.toggle();
        save_language(self.language);
        cx.emit(AppEvent::LanguageChanged);
        cx.notify();
    }

    pub fn open_clean_modal(&mut self, cx: &mut Context<Self>) {
        self.active_modal = ActiveModal::Clean;
        self.clean_selected.clear();
        self.clean_confirm_delete = false;
        self.mutagen_inspect_text = None;
        self.refresh_status(cx);
        self.refresh_clean_audit(cx);
        cx.emit(AppEvent::ModalOpened(ActiveModal::Clean));
        cx.notify();
    }

    pub fn open_run_task_modal(&mut self, default_host: Option<String>, cx: &mut Context<Self>) {
        self.run_task_default_host = default_host.unwrap_or_else(|| "auto".to_string());
        self.active_modal = ActiveModal::RunTask;
        cx.emit(AppEvent::ModalOpened(ActiveModal::RunTask));
        cx.notify();
    }

    pub fn close_modal(&mut self, cx: &mut Context<Self>) {
        if self.active_modal != ActiveModal::None {
            self.config_generation = self.config_generation.wrapping_add(1);
            self.active_modal = ActiveModal::None;
            self.clean_confirm_delete = false;
            self.mutagen_inspect_text = None;
            self.mutagen_generation = self.mutagen_generation.wrapping_add(1);
            self.hosts_confirm_delete = None;
            self.host_probe_gen = self.host_probe_gen.wrapping_add(1);
            self.host_probing = false;
            self.hosts_form_error = None;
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
