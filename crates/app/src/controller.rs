use fleet_core::{
    CleanAuditResponse, FleetClient, FleetJob, HistoryJob, HostStatus, L10n, Language,
    RunTaskRequest, ThemePreference, format_menu_bar_summary,
};
use fleet_macos::{
    StatusBarController, load_language, load_theme_preference, save_language,
    save_theme_preference,
};
use gpui_kit::{Context, EventEmitter};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockTab {
    LiveLog,
    History,
    RexTabs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveModal {
    None,
    Clean,
    RunTask,
}

#[derive(Debug, Clone)]
pub enum AppEvent {
    OpenMainWindow,
    ThemeChanged,
    LanguageChanged,
    ModalOpened(ActiveModal),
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

    // History cache
    pub history: Vec<HistoryJob>,

    // Hygiene / Clean cache
    pub clean_audit: CleanAuditResponse,
    pub clean_selected: HashSet<String>,
    pub clean_confirm_delete: bool,
    pub clean_loading: bool,
    pub clean_deleting: bool,
    pub mutagen_inspect_text: Option<(String, String)>,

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
            history: Vec::new(),
            clean_audit: CleanAuditResponse::default(),
            clean_selected: HashSet::new(),
            clean_confirm_delete: false,
            clean_loading: false,
            clean_deleting: false,
            mutagen_inspect_text: None,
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
        self.refresh_history(cx);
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
                            if tick.is_multiple_of(5) {
                                ctrl.refresh_history(cx);
                            }
                            if tick.is_multiple_of(10) {
                                ctrl.refresh_clean_audit(cx);
                            }
                        } else {
                            // Idle backoff: poll every 15s (every 5th tick), full Rex check every 45s.
                            if tick.is_multiple_of(5) {
                                ctrl.refresh_status_opts(!tick.is_multiple_of(15), cx);
                            }
                            if tick.is_multiple_of(15) {
                                ctrl.refresh_history(cx);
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
            self.active_log_key = None;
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
            DockTab::History => self.refresh_history(cx),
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

    pub fn close_modal(&mut self, cx: &mut Context<Self>) {
        if self.active_modal != ActiveModal::None {
            self.active_modal = ActiveModal::None;
            self.clean_confirm_delete = false;
            self.mutagen_inspect_text = None;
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
                        ctrl.last_error = None;
                        if !ctrl.hosts.iter().any(|h| h.name == ctrl.selected_host)
                            && let Some(first) = ctrl.hosts.first()
                        {
                            ctrl.selected_host = first.name.clone();
                        }
                        if let Some(sb) = &mut ctrl.status_bar {
                            let summary = format_menu_bar_summary(&ctrl.hosts);
                            sb.set_title(&summary);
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

    pub fn refresh_history(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let rt = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let result = rt
                .spawn(async move { client.fetch_history(12).await })
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("join error: {e}")));

            if let Ok(items) = result {
                let _ = this.update(cx, |ctrl, cx| {
                    ctrl.history = items;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn refresh_selected_log(&mut self, cx: &mut Context<Self>) {
        if self.active_log_pinned {
            let Some((pinned_host, pinned_job)) = self.active_log_key.clone() else {
                self.active_log_pinned = false;
                return;
            };
            let is_still_running = self
                .hosts
                .iter()
                .find(|h| h.name == pinned_host)
                .is_some_and(|h| h.jobs.iter().any(|j| j.id == pinned_job));
            if !is_still_running {
                // Keep inspected historical/finished log intact across polls
                return;
            }
            self.fetch_log_into_view(pinned_host, pinned_job, 80, cx);
            return;
        }

        let target = if let Some(host) = self.selected_host_data() {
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

        let Some((host_name, job_id)) = target else {
            self.active_log_key = None;
            self.active_log_text.clear();
            return;
        };

        self.active_log_key = Some((host_name.clone(), job_id.clone()));
        self.fetch_log_into_view(host_name, job_id, 60, cx);
    }

    fn fetch_log_into_view(
        &mut self,
        host_name: String,
        job_id: String,
        lines: usize,
        cx: &mut Context<Self>,
    ) {
        self.active_log_loading = true;

        let client = self.client.clone();
        let rt = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let h_clone = host_name.clone();
            let j_clone = job_id.clone();
            let result = rt
                .spawn(async move { client.fetch_logs(&h_clone, &j_clone, lines).await })
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("join error: {e}")));

            let _ = this.update(cx, |ctrl, cx| {
                if ctrl.active_log_key.as_ref() == Some(&(host_name, job_id)) {
                    ctrl.active_log_loading = false;
                    match result {
                        Ok(text) => ctrl.active_log_text = text,
                        Err(err) => {
                            if ctrl.active_log_text.is_empty() {
                                ctrl.active_log_text = match ctrl.language {
                                    Language::Ru => format!("(лог недоступен: {err})"),
                                    Language::En => format!("(log unavailable: {err})"),
                                };
                            }
                        }
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn inspect_job_log(&mut self, host: String, job_id: String, cx: &mut Context<Self>) {
        self.dock_tab = DockTab::LiveLog;
        self.active_log_key = Some((host.clone(), job_id.clone()));
        self.active_log_pinned = true;
        self.active_log_text.clear();
        self.active_log_loading = true;
        cx.notify();

        let client = self.client.clone();
        let rt = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let h_clone = host.clone();
            let j_clone = job_id.clone();
            let result = rt
                .spawn(async move { client.fetch_logs(&h_clone, &j_clone, 80).await })
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("join error: {e}")));

            let _ = this.update(cx, |ctrl, cx| {
                if ctrl.active_log_key.as_ref() == Some(&(host, job_id)) {
                    ctrl.active_log_loading = false;
                    ctrl.active_log_text = match result {
                        Ok(t) => t,
                        Err(e) => match ctrl.language {
                            Language::Ru => format!("Ошибка чтения лога: {e}"),
                            Language::En => format!("Failed to read log: {e}"),
                        },
                    };
                    cx.notify();
                }
            });
        })
        .detach();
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
            let result = rt
                .spawn(async move { client.remove_containers(&host_ssh, &names).await })
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("join error: {e}")));

            let _ = this.update(cx, |ctrl, cx| {
                ctrl.busy_action = false;
                match result {
                    Ok(msg) => {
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
            let result = rt
                .spawn(async move { client.kill_job(&host, &job_id).await })
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("join error: {e}")));

            let _ = this.update(cx, |ctrl, cx| {
                ctrl.busy_action = false;
                match result {
                    Ok(msg) => {
                        ctrl.set_toast(msg, false, cx);
                        ctrl.refresh_status(cx);
                        ctrl.refresh_history(cx);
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
