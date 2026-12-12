use fleet_core::{
    CleanAuditResponse, FleetClient, FleetJob, HistoryJob, HostConfig, HostProbeInfo, HostStatus,
    L10n, Language, RunTaskRequest, ThemePreference, add_host_config, format_menu_bar_summary,
    list_available_ssh_aliases, load_host_configs, remove_host_config,
};
use fleet_macos::{
    StatusBarController, load_language, load_theme_preference, notify_user, save_language,
    save_theme_preference,
};
use gpui_kit::{Context, EventEmitter};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;

/// A finished job is announced (toast + system notification) only when it ran at least this long.
const NOTIFY_MIN_DURATION_S: u64 = 20;
/// The live log view keeps at most this much text.
const LOG_VIEW_MAX_BYTES: usize = 96 * 1024;
const LOG_TAIL_LINES: usize = 80;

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
    /// Job whose log is being streamed with `fleet logs -f`.
    log_stream_key: Option<(String, String)>,
    /// Bumped to cancel the current stream; a stream stops when its generation is stale.
    log_stream_gen: u64,
    /// Finished job whose final log is already in `active_log_text` (no refetch on each poll).
    log_loaded_key: Option<(String, String)>,

    // History cache (arrives with every status poll)
    pub history: Vec<HistoryJob>,
    /// `host:job_id` of finished jobs already seen, so each one is announced once.
    seen_finished: HashSet<String>,
    /// Hosts whose history was seen at least once; their older jobs are never announced.
    history_primed_hosts: HashSet<String>,

    // Hygiene / Clean cache
    pub clean_audit: CleanAuditResponse,
    pub clean_selected: HashSet<String>,
    pub clean_confirm_delete: bool,
    pub clean_loading: bool,
    pub clean_deleting: bool,
    pub mutagen_inspect_text: Option<(String, String)>,

    // Manage Hosts modal cache
    pub host_configs: Vec<HostConfig>,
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

    poll_started: bool,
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
            log_stream_key: None,
            log_stream_gen: 0,
            log_loaded_key: None,
            history: Vec::new(),
            seen_finished: HashSet::new(),
            history_primed_hosts: HashSet::new(),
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
            poll_started: false,
        }
    }

    pub fn start_polling(&mut self, cx: &mut Context<Self>) {
        if self.poll_started {
            return;
        }
        self.poll_started = true;

        self.refresh_status(cx);
        self.refresh_clean_audit(cx);

        let rt = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let mut tick: u64 = 0;
            loop {
                let _ = rt
                    .spawn(async {
                        tokio::time::sleep(Duration::from_secs(3)).await;
                    })
                    .await;
                tick = tick.wrapping_add(1);

                let poll_plan = this
                    .update(cx, |ctrl, cx| {
                        // Expire toast after 5 seconds
                        if ctrl
                            .toast
                            .as_ref()
                            .is_some_and(|t| t.created_at.elapsed() > Duration::from_secs(5))
                        {
                            ctrl.toast = None;
                            cx.notify();
                        }
                        if !ctrl.auto_refresh || ctrl.is_polling {
                            return None;
                        }
                        let is_active = !ctrl.all_active_jobs().is_empty()
                            || ctrl.active_modal != ActiveModal::None;
                        Some(is_active)
                    })
                    .unwrap_or(None);

                if let Some(is_active) = poll_plan {
                    let _ = this.update(cx, |ctrl, cx| {
                        if is_active {
                            // Responsive 3s polling while jobs run or modal is open;
                            // include Rex blocks every 3rd tick (9s) to reduce overhead.
                            ctrl.refresh_status_opts(!tick.is_multiple_of(3), cx);
                            if tick.is_multiple_of(10) {
                                ctrl.refresh_clean_audit(cx);
                            }
                        } else {
                            // Idle backoff: poll every 15s (every 5th tick), full Rex check every 45s.
                            if tick.is_multiple_of(5) {
                                ctrl.refresh_status_opts(!tick.is_multiple_of(15), cx);
                            }
                            if tick.is_multiple_of(20) {
                                ctrl.refresh_clean_audit(cx);
                            }
                        }
                    });
                }
            }
        })
        .detach();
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
        if !self.clean_audit.stale_containers.is_empty() {
            self.clean_audit.stale_containers.len()
        } else {
            self.hosts.iter().map(|h| h.stale_containers.len()).sum()
        }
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
            self.stop_log_stream();
            self.active_log_key = None;
            self.log_loaded_key = None;
            self.active_log_pinned = false;
            self.active_log_text.clear();
            self.show_protected_containers = false;
            self.refresh_selected_log(cx);
            cx.notify();
        }
    }

    pub fn set_dock_tab(&mut self, tab: DockTab, cx: &mut Context<Self>) {
        self.dock_tab = tab;
        match tab {
            DockTab::LiveLog => self.refresh_selected_log(cx),
            DockTab::History => self.refresh_status(cx),
            DockTab::RexTabs => {}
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

    pub fn open_hosts_modal(&mut self, tab: HostsTab, cx: &mut Context<Self>) {
        self.hosts_modal_tab = tab;
        self.hosts_confirm_delete = None;
        self.host_probing = false;
        self.host_probe_gen = self.host_probe_gen.wrapping_add(1);
        self.host_probe_result = None;
        self.hosts_form_error = None;
        self.reload_host_configs();
        self.active_modal = ActiveModal::ManageHosts;
        cx.emit(AppEvent::ModalOpened(ActiveModal::ManageHosts));
        cx.notify();
    }

    pub fn set_hosts_modal_tab(&mut self, tab: HostsTab, cx: &mut Context<Self>) {
        if self.hosts_modal_tab != tab {
            self.hosts_modal_tab = tab;
            self.hosts_confirm_delete = None;
            self.hosts_form_error = None;
            if tab == HostsTab::List {
                self.reload_host_configs();
            }
            cx.notify();
        }
    }

    pub fn reload_host_configs(&mut self) {
        match load_host_configs() {
            Ok(configs) => {
                self.ssh_aliases = list_available_ssh_aliases(&configs);
                self.host_configs = configs;
            }
            Err(err) => {
                self.hosts_form_error = Some(err.to_string());
                self.ssh_aliases = list_available_ssh_aliases(&[]);
            }
        }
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
        let added_name = config.name.trim().to_string();
        match add_host_config(config) {
            Ok(configs) => {
                self.ssh_aliases = list_available_ssh_aliases(&configs);
                self.host_configs = configs;
                self.hosts_form_error = None;
                self.host_probe_result = None;
                self.active_modal = ActiveModal::None;
                if !added_name.is_empty() {
                    self.selected_host = added_name.clone();
                }
                let msg = match self.language {
                    Language::Ru => format!("Добавлена машина {added_name}"),
                    Language::En => format!("Added machine {added_name}"),
                };
                self.set_toast(msg, false, cx);
                self.refresh_status(cx);
            }
            Err(err) => {
                self.hosts_form_error = Some(err.to_string());
                cx.notify();
            }
        }
    }

    pub fn request_remove_host(&mut self, name: String, cx: &mut Context<Self>) {
        if self.host_configs.len() <= 1 {
            return;
        }
        if self.hosts_confirm_delete.as_deref() != Some(name.as_str()) {
            self.hosts_confirm_delete = Some(name);
            self.hosts_form_error = None;
            cx.notify();
            return;
        }
        self.hosts_confirm_delete = None;
        match remove_host_config(&name) {
            Ok(configs) => {
                self.ssh_aliases = list_available_ssh_aliases(&configs);
                self.host_configs = configs;
                self.hosts_form_error = None;
                self.hosts.retain(|h| !h.name.eq_ignore_ascii_case(&name));
                if self.selected_host.eq_ignore_ascii_case(&name) {
                    self.selected_host = self
                        .hosts
                        .first()
                        .map(|h| h.name.clone())
                        .or_else(|| self.host_configs.first().map(|h| h.name.clone()))
                        .unwrap_or_default();
                }
                let msg = match self.language {
                    Language::Ru => format!("Удалена машина {name}"),
                    Language::En => format!("Removed machine {name}"),
                };
                self.set_toast(msg, false, cx);
                self.refresh_status(cx);
                self.refresh_clean_audit(cx);
            }
            Err(err) => {
                self.hosts_form_error = Some(err.to_string());
                cx.notify();
            }
        }
    }

    pub fn cancel_remove_host(&mut self, cx: &mut Context<Self>) {
        if self.hosts_confirm_delete.is_some() {
            self.hosts_confirm_delete = None;
            cx.notify();
        }
    }

    pub fn close_modal(&mut self, cx: &mut Context<Self>) {
        if self.active_modal != ActiveModal::None {
            self.active_modal = ActiveModal::None;
            self.clean_confirm_delete = false;
            self.mutagen_inspect_text = None;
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

    pub fn refresh_status(&mut self, cx: &mut Context<Self>) {
        self.refresh_status_opts(false, cx);
    }

    pub fn refresh_status_opts(&mut self, no_rex: bool, cx: &mut Context<Self>) {
        if self.is_polling {
            return;
        }
        self.is_polling = true;
        cx.notify();

        let client = self.client.clone();
        let rt = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let result = rt
                .spawn(async move { client.fetch_status_opts(no_rex).await })
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("join error: {e}")));

            let _ = this.update(cx, |ctrl, cx| {
                ctrl.is_polling = false;
                match result {
                    Ok(snap) => {
                        ctrl.probe_ms = snap.elapsed_ms;
                        let history = snap.history();
                        let mut next_hosts = snap.response.hosts;
                        if no_rex {
                            // Preserve previously known Rex blocks during lightweight polls
                            let prev_rex: HashMap<String, Vec<_>> = ctrl
                                .hosts
                                .iter()
                                .map(|h| (h.name.clone(), h.rex_blocks.clone()))
                                .collect();
                            for h in &mut next_hosts {
                                if h.rex_blocks.is_empty()
                                    && let Some(prev) = prev_rex.get(&h.name)
                                {
                                    h.rex_blocks = prev.clone();
                                }
                            }
                        }
                        ctrl.hosts = next_hosts;
                        ctrl.announce_finished_jobs(&history, cx);
                        ctrl.history = history;
                        ctrl.last_error = None;
                        if !ctrl.hosts.iter().any(|h| h.name == ctrl.selected_host)
                            && let Some(first) = ctrl.hosts.first()
                        {
                            ctrl.selected_host = first.name.clone();
                        }
                        if let Some(sb) = &mut ctrl.status_bar {
                            let tooltip = if ctrl.hosts.is_empty() {
                                "Fleet …".to_string()
                            } else {
                                format!("Fleet — {}", format_menu_bar_summary(&ctrl.hosts))
                            };
                            sb.set_tooltip(&tooltip);
                        }
                        if ctrl.dock_tab == DockTab::LiveLog {
                            ctrl.refresh_selected_log(cx);
                        }
                    }
                    Err(err) => {
                        ctrl.last_error = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Announces jobs that finished since the previous poll and ran long enough to matter.
    fn announce_finished_jobs(&mut self, history: &[HistoryJob], cx: &mut Context<Self>) {
        let reachable: Vec<String> = self
            .hosts
            .iter()
            .filter(|h| h.reachable)
            .map(|h| h.name.clone())
            .collect();
        let mut last: Option<(String, bool)> = None;
        // Oldest first, so the toast shows the most recent result.
        for job in history.iter().rev() {
            let is_new = self.seen_finished.insert(format!("{}:{}", job.host, job.id));
            let primed = self.history_primed_hosts.contains(&job.host);
            if !is_new || !primed || job.duration_s < NOTIFY_MIN_DURATION_S {
                continue;
            }
            let name = if job.label.is_empty() {
                job.id.as_str()
            } else {
                job.label.as_str()
            };
            let text =
                L10n::job_finished(self.language, name, &job.host, job.duration_s, job.exit_code);
            notify_user("Fleet", &text);
            last = Some((text, job.exit_code != 0));
        }
        self.history_primed_hosts.extend(reachable);
        if let Some((text, is_error)) = last {
            self.set_toast(text, is_error, cx);
        }
    }

    fn is_job_running(&self, host: &str, job_id: &str) -> bool {
        self.hosts
            .iter()
            .find(|h| h.name == host)
            .is_some_and(|h| h.jobs.iter().any(|j| j.id == job_id))
    }

    fn stop_log_stream(&mut self) {
        self.log_stream_gen = self.log_stream_gen.wrapping_add(1);
        self.log_stream_key = None;
    }

    /// Keeps the log view in step with the selected job.
    /// A running job is streamed once; a finished job is fetched once.
    pub fn refresh_selected_log(&mut self, cx: &mut Context<Self>) {
        let target = if self.active_log_pinned {
            self.active_log_key.clone()
        } else if let Some(host) = self.selected_host_data() {
            if let Some(job) = host.jobs.first() {
                Some((host.name.clone(), job.id.clone()))
            } else {
                self.history
                    .iter()
                    .find(|j| j.host == host.name)
                    .map(|j| (j.host.clone(), j.id.clone()))
            }
        } else {
            None
        };

        let Some(key) = target else {
            self.stop_log_stream();
            self.active_log_pinned = false;
            self.active_log_key = None;
            self.log_loaded_key = None;
            self.active_log_text.clear();
            self.active_log_loading = false;
            return;
        };

        if self.active_log_key.as_ref() != Some(&key) {
            self.active_log_text.clear();
            self.log_loaded_key = None;
        }
        self.active_log_key = Some(key.clone());

        if self.log_stream_key.as_ref() == Some(&key) {
            // The stream is already delivering this log.
            return;
        }
        if self.is_job_running(&key.0, &key.1) {
            self.start_log_stream(key, cx);
        } else if self.log_loaded_key.as_ref() != Some(&key) {
            self.stop_log_stream();
            self.fetch_log_once(key, cx);
        }
    }

    fn start_log_stream(&mut self, key: (String, String), cx: &mut Context<Self>) {
        self.stop_log_stream();
        let generation = self.log_stream_gen;
        self.log_stream_key = Some(key.clone());
        self.log_loaded_key = None;
        self.active_log_loading = self.active_log_text.is_empty();

        let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(32);
        let client = self.client.clone();
        let (host, job_id) = key;
        self.runtime.spawn(async move {
            let _ = client
                .stream_logs(&host, &job_id, LOG_TAIL_LINES, tx)
                .await;
        });

        cx.spawn(async move |this, cx| {
            // The first chunk replaces what the view shows; later chunks are appended.
            let mut first = true;
            while let Some(chunk) = rx.recv().await {
                let keep = this
                    .update(cx, |ctrl, cx| {
                        if ctrl.log_stream_gen != generation {
                            return false;
                        }
                        if first {
                            ctrl.active_log_text.clear();
                        }
                        ctrl.active_log_text.push_str(&chunk);
                        trim_log_head(&mut ctrl.active_log_text, LOG_VIEW_MAX_BYTES);
                        ctrl.active_log_loading = false;
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    // Dropping `rx` closes the channel, which stops `fleet logs -f`.
                    return;
                }
                first = false;
            }
            // The stream ended: the job finished or the connection broke.
            // The next status poll decides: stream again, or fetch the final log once.
            let _ = this.update(cx, |ctrl, cx| {
                if ctrl.log_stream_gen == generation {
                    ctrl.log_stream_key = None;
                    ctrl.active_log_loading = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn fetch_log_once(&mut self, key: (String, String), cx: &mut Context<Self>) {
        self.active_log_loading = true;
        // Marked before the request so that polls during the fetch do not start a second one.
        self.log_loaded_key = Some(key.clone());

        let client = self.client.clone();
        let rt = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let (host, job_id) = key.clone();
            let result = rt
                .spawn(async move { client.fetch_logs(&host, &job_id, LOG_TAIL_LINES).await })
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("join error: {e}")));

            let _ = this.update(cx, |ctrl, cx| {
                if ctrl.active_log_key.as_ref() != Some(&key) {
                    return;
                }
                ctrl.active_log_loading = false;
                match result {
                    Ok(text) => ctrl.active_log_text = text,
                    Err(err) => {
                        let detail = err.to_string();
                        // A removed log does not come back, so the poll does not ask for it again.
                        let missing = detail.contains("log not found")
                            || detail.contains("No such file");
                        // Retry on the next poll unless the user pinned this log.
                        if !ctrl.active_log_pinned && !missing {
                            ctrl.log_loaded_key = None;
                        }
                        if missing {
                            ctrl.active_log_text = L10n::log_removed(ctrl.language).to_string();
                        } else if ctrl.active_log_text.is_empty() {
                            ctrl.active_log_text = match ctrl.language {
                                Language::Ru => format!("(лог недоступен: {detail})"),
                                Language::En => format!("(log unavailable: {detail})"),
                            };
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn inspect_job_log(&mut self, host: String, job_id: String, cx: &mut Context<Self>) {
        self.dock_tab = DockTab::LiveLog;
        self.stop_log_stream();
        self.active_log_key = Some((host, job_id));
        self.active_log_pinned = true;
        self.log_loaded_key = None;
        self.active_log_text.clear();
        self.refresh_selected_log(cx);
        cx.notify();
    }

    pub fn refresh_clean_audit(&mut self, cx: &mut Context<Self>) {
        if self.clean_loading {
            return;
        }
        self.clean_loading = true;
        cx.notify();

        let client = self.client.clone();
        let rt = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let result = rt
                .spawn(async move { client.fetch_clean_audit().await })
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("join error: {e}")));

            let _ = this.update(cx, |ctrl, cx| {
                ctrl.clean_loading = false;
                if let Ok(audit) = result {
                    let valid_keys: HashSet<String> =
                        audit.stale_containers.iter().map(|c| c.key()).collect();
                    ctrl.clean_selected.retain(|k| valid_keys.contains(k));
                    ctrl.clean_confirm_delete = false;
                    ctrl.clean_audit = audit;
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn toggle_clean_item(&mut self, key: &str, cx: &mut Context<Self>) {
        self.clean_confirm_delete = false;
        if !self.clean_selected.remove(key) {
            self.clean_selected.insert(key.to_string());
        }
        cx.notify();
    }

    pub fn toggle_clean_select_all(&mut self, cx: &mut Context<Self>) {
        self.clean_confirm_delete = false;
        let total = self.clean_audit.stale_containers.len();
        if self.clean_selected.len() == total {
            self.clean_selected.clear();
        } else {
            self.clean_selected = self
                .clean_audit
                .stale_containers
                .iter()
                .map(|c| c.key())
                .collect();
        }
        cx.notify();
    }

    pub fn cancel_clean_confirm(&mut self, cx: &mut Context<Self>) {
        if self.clean_confirm_delete {
            self.clean_confirm_delete = false;
            cx.notify();
        }
    }

    pub fn request_delete_selected_stale_containers(&mut self, cx: &mut Context<Self>) {
        if self.clean_deleting || self.clean_selected.is_empty() {
            return;
        }
        if !self.clean_confirm_delete {
            self.clean_confirm_delete = true;
            cx.notify();
            return;
        }
        self.clean_confirm_delete = false;
        self.delete_selected_stale_containers(cx);
    }

    pub fn delete_selected_stale_containers(&mut self, cx: &mut Context<Self>) {
        if self.clean_deleting || self.clean_selected.is_empty() {
            return;
        }
        let mut by_host: HashMap<String, Vec<String>> = HashMap::new();
        for item in &self.clean_audit.stale_containers {
            if self.clean_selected.contains(&item.key()) {
                let ssh_name = self
                    .hosts
                    .iter()
                    .find(|h| h.name == item.host)
                    .map(|h| h.ssh.clone())
                    .unwrap_or_else(|| item.host.clone());
                by_host.entry(ssh_name).or_default().push(item.name.clone());
            }
        }
        if by_host.is_empty() {
            return;
        }

        self.clean_deleting = true;
        cx.notify();

        let client = self.client.clone();
        let rt = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let result = rt
                .spawn(async move {
                    let mut removed = 0usize;
                    for (host_ssh, names) in by_host {
                        client.remove_containers(&host_ssh, &names).await?;
                        removed += names.len();
                    }
                    Ok::<usize, anyhow::Error>(removed)
                })
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("join error: {e}")));

            let _ = this.update(cx, |ctrl, cx| {
                ctrl.clean_deleting = false;
                match result {
                    Ok(n) => {
                        ctrl.clean_selected.clear();
                        ctrl.clean_confirm_delete = false;
                        let msg = match ctrl.language {
                            Language::Ru => format!("Удалено устаревших контейнеров: {n}"),
                            Language::En => format!("Removed {n} stale container(s)"),
                        };
                        ctrl.set_toast(msg, false, cx);
                        ctrl.refresh_clean_audit(cx);
                        ctrl.refresh_status(cx);
                    }
                    Err(err) => {
                        ctrl.set_toast(err.to_string(), true, cx);
                    }
                }
            });
        })
        .detach();
    }

    pub fn stop_containers_on_host(
        &mut self,
        host_ssh: String,
        names: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        if self.busy_action || names.is_empty() {
            return;
        }
        self.busy_action = true;
        cx.notify();

        let client = self.client.clone();
        let rt = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let host_label = host_ssh.clone();
            let result = rt
                .spawn(async move { client.remove_containers(&host_ssh, &names).await })
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("join error: {e}")));

            let _ = this.update(cx, |ctrl, cx| {
                ctrl.busy_action = false;
                match result {
                    Ok(n) => {
                        let msg = L10n::containers_removed(ctrl.language, n, &host_label);
                        ctrl.set_toast(msg, false, cx);
                        ctrl.refresh_status(cx);
                    }
                    Err(err) => ctrl.set_toast(err.to_string(), true, cx),
                }
            });
        })
        .detach();
    }

    pub fn kill_job(&mut self, host: String, job_id: String, cx: &mut Context<Self>) {
        if self.busy_action {
            return;
        }
        self.busy_action = true;
        cx.notify();

        let client = self.client.clone();
        let rt = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let (host_label, job_label) = (host.clone(), job_id.clone());
            let result = rt
                .spawn(async move { client.kill_job(&host, &job_id).await })
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("join error: {e}")));

            let _ = this.update(cx, |ctrl, cx| {
                ctrl.busy_action = false;
                match result {
                    Ok(()) => {
                        let msg = L10n::job_stopped(ctrl.language, &job_label, &host_label);
                        ctrl.set_toast(msg, false, cx);
                        ctrl.refresh_status(cx);
                    }
                    Err(err) => ctrl.set_toast(err.to_string(), true, cx),
                }
            });
        })
        .detach();
    }

    pub fn inspect_mutagen_session(&mut self, name: String, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let rt = self.runtime.clone();
        let name_clone = name.clone();
        cx.spawn(async move |this, cx| {
            let result = rt
                .spawn(async move { client.inspect_mutagen(&name_clone).await })
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("join error: {e}")));

            let _ = this.update(cx, |ctrl, cx| {
                let text = match result {
                    Ok(t) => t,
                    Err(e) => format!("{}: {e}", L10n::pick(ctrl.language, "Ошибка", "Error")),
                };
                ctrl.mutagen_inspect_text = Some((name, text));
                cx.notify();
            });
        })
        .detach();
    }

    pub fn submit_run_task(&mut self, req: RunTaskRequest, cx: &mut Context<Self>) {
        if self.busy_action {
            return;
        }
        self.busy_action = true;
        cx.notify();

        let client = self.client.clone();
        let rt = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let result = rt
                .spawn(async move { client.run_task(&req).await })
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("join error: {e}")));

            let _ = this.update(cx, |ctrl, cx| {
                ctrl.busy_action = false;
                match result {
                    Ok(resp) => {
                        ctrl.active_modal = ActiveModal::None;
                        ctrl.active_log_pinned = false;
                        ctrl.stop_log_stream();
                        ctrl.active_log_key = None;
                        if !resp.host.is_empty() {
                            ctrl.selected_host = resp.host.clone();
                        }
                        let msg = match ctrl.language {
                            Language::Ru => format!("Запущено {} на {}", resp.job_id, resp.host),
                            Language::En => format!("Started {} on {}", resp.job_id, resp.host),
                        };
                        ctrl.set_toast(msg, false, cx);
                        ctrl.refresh_status(cx);
                    }
                    Err(err) => {
                        ctrl.set_toast(err.to_string(), true, cx);
                    }
                }
            });
        })
        .detach();
    }

    pub fn request_open_main_window(&mut self, cx: &mut Context<Self>) {
        cx.emit(AppEvent::OpenMainWindow);
    }
}

/// Drops the oldest lines so that `text` is at most `max_bytes` long.
fn trim_log_head(text: &mut String, max_bytes: usize) {
    if text.len() <= max_bytes {
        return;
    }
    let mut cut = text.len() - max_bytes;
    while !text.is_char_boundary(cut) {
        cut += 1;
    }
    // Prefer to cut on a line boundary.
    if let Some(nl) = text[cut..].find('\n') {
        cut += nl + 1;
    }
    text.drain(..cut);
}

#[cfg(test)]
mod tests {
    use super::trim_log_head;

    #[test]
    fn trim_log_head_keeps_whole_trailing_lines() {
        let mut text = "первая\nвторая\nтретья\n".to_string();
        trim_log_head(&mut text, 20);
        assert_eq!(text, "третья\n");

        let mut short = "ok\n".to_string();
        trim_log_head(&mut short, 20);
        assert_eq!(short, "ok\n");
    }
}
