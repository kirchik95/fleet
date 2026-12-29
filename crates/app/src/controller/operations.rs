use super::{ActiveModal, AgentIntent, FleetController, HostsTab};
use fleet_core::{
    L10n,
    cli::{Diagnostics, UpdateOutcome, UpdatePlan, UpdateResult},
    monitor::daemon::statistics::{Report, Sample},
};
use gpui_kit::Context;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct Health {
    pub name: String,
    pub data: Option<Diagnostics>,
    pub error: Option<String>,
    pub busy: bool,
    pub confirm: bool,
}

#[derive(Default)]
pub(crate) struct Statistics {
    pub tab: super::comparison::StatsTab,
    pub submission_filter: Option<super::comparison::SubmissionFilter>,
    pub comparison: super::comparison::Comparison,
    pub days: u32,
    pub report: Option<Report>,
    pub error: Option<String>,
    pub loading: bool,
    pub selected: usize,
    last_recorded: Option<Instant>,
    revision: u64,
}

#[derive(Default)]
pub(crate) struct Updates {
    pub plan: Option<UpdatePlan>,
    pub result: Option<UpdateResult>,
    pub busy: bool,
    pub applying: bool,
    pub auto: bool,
    pub scope: String,
    pub confirm_scope: bool,
    pub error: Option<String>,
    /// What a run in the background has to tell. The next check does not clear it.
    pub notice: Option<String>,
    pub confirm: bool,
    pub include_agents: bool,
    pub detailed: bool,
    last_check: Option<Instant>,
}

impl Updates {
    pub(super) fn new(client: &fleet_core::FleetClient) -> Self {
        Self {
            auto: !client.is_demo() && fleet_macos::defaults::check_for_updates(),
            result: client.previous_update(),
            scope: if client.is_demo() {
                String::new()
            } else {
                fleet_macos::defaults::background_scope()
            },
            include_agents: true,
            ..Default::default()
        }
    }
}

impl FleetController {
    pub(super) fn operations_tab(&mut self, tab: HostsTab, cx: &mut Context<Self>) {
        self.health.confirm = false;
        self.infra.confirm = None;
        if tab == HostsTab::Monitoring {
            self.login_item(None, cx);
        }
        self.updates.confirm = false;
        self.updates.confirm_scope = false;
        if tab == HostsTab::Statistics {
            self.load_stats(
                if self.stats.days == 0 {
                    7
                } else {
                    self.stats.days
                },
                cx,
            );
        } else if tab == HostsTab::Updates {
            self.check_daemon(cx);
            self.check_updates(true, cx);
        }
    }

    pub(super) fn busy_toast(&mut self, cx: &mut Context<Self>) {
        let text = L10n::pick(
            self.language,
            "Дождитесь завершения операции.",
            "Wait for the current operation to finish.",
        );
        self.set_toast(text, true, cx);
    }

    pub(crate) fn diagnose(&mut self, name: String, repair: bool, cx: &mut Context<Self>) {
        if self.client.is_demo()
            || self.updates.applying
            || self.active_modal != ActiveModal::ManageHosts
        {
            return;
        }
        if self.health.busy {
            return self.busy_toast(cx);
        }
        let Some(config) = self.editor.configs.iter().find(|h| h.name == name) else {
            return;
        };
        let address = config.ssh.clone();
        let start = if repair {
            if self.editor.tab != HostsTab::Diagnostics
                || !self.health.confirm
                || !self
                    .health
                    .data
                    .as_ref()
                    .is_some_and(|d| d.host == name && d.ssh == address && d.can_start_docker)
            {
                return;
            }
            Some(address.clone())
        } else {
            None
        };
        self.set_hosts_modal_tab(HostsTab::Diagnostics, cx);
        self.health = Health {
            name: name.clone(),
            busy: true,
            ..Default::default()
        };
        let client = self.client.clone();
        let task = self
            .runtime
            .spawn(async move { client.diagnose(&name, start.as_deref()).await });
        cx.notify();
        Self::on_done(async move { task.await? }, cx, move |c, result, cx| {
            c.health.busy = false;
            match result {
                Ok(d) if d.ssh == address => c.health.data = Some(d),
                Ok(_) => {
                    c.health.error = Some(
                        L10n::pick(
                            c.language,
                            "Адрес машины изменился. Откройте настройки заново.",
                            "Worker target changed. Reopen Settings.",
                        )
                        .into(),
                    )
                }
                Err(e) => c.health.error = Some(e.to_string()),
            }
            cx.notify();
        });
    }

    pub(crate) fn manage_diagnosed(&mut self, cx: &mut Context<Self>) {
        let name = self.health.name.clone();
        self.set_hosts_modal_tab(HostsTab::Monitoring, cx);
        self.agent_intent(&name, AgentIntent::Inspect, cx);
    }

    pub(super) fn record_direct(&mut self) {
        if self
            .stats
            .last_recorded
            .is_some_and(|t| t.elapsed() < Duration::from_secs(30))
        {
            return;
        }
        let Some(endpoint) = self.client.daemon().cloned() else {
            return;
        };
        let samples: Vec<_> = self
            .hosts
            .iter()
            .filter(|h| h.reachable && h.transport == "ssh")
            .map(|h| Sample::from_host(h, 0))
            .collect();
        if samples.is_empty() {
            return;
        }
        self.stats.last_recorded = Some(Instant::now());
        self.runtime.spawn_blocking(move || {
            if let Err(e) = endpoint.record_statistics(samples) {
                eprintln!("Fleet statistics: {e}");
            }
        });
    }

    pub(crate) fn load_stats(&mut self, days: u32, cx: &mut Context<Self>) {
        self.stats.comparison.clear();
        if self.stats.days != days {
            self.stats.submission_filter = None;
            self.stats.report = None;
        }
        self.stats.days = days;
        let Some(endpoint) = self.client.daemon().cloned() else {
            cx.notify();
            return;
        };
        self.stats.loading = true;
        self.stats.error = None;
        self.stats.revision += 1;
        let revision = self.stats.revision;
        let catalog = self.client.catalog().to_owned();
        let task = self.runtime.spawn_blocking(move || {
            let hosts = fleet_core::load_host_configs_from(&catalog)?;
            endpoint.statistics(&hosts, days)
        });
        cx.notify();
        Self::on_done(async move { task.await? }, cx, move |c, result, cx| {
            if c.stats.revision != revision {
                return;
            }
            c.stats.loading = false;
            c.stats.report = None;
            match result {
                Ok(report) => {
                    if c.stats.selected >= report.workers.len() {
                        c.stats.selected = 0;
                    }
                    c.stats.report = Some(report);
                }
                Err(e) => c.stats.error = Some(e.to_string()),
            }
            cx.notify();
        });
    }

    pub(super) fn update_due(&mut self, cx: &mut Context<Self>) {
        if self.updates.auto
            && self
                .updates
                .last_check
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(86400))
            && !(self.active_modal == ActiveModal::ManageHosts
                && self.editor.tab == HostsTab::Updates)
        {
            self.check_updates(!self.updates.scope.is_empty(), cx);
        } else if self.background_allowed() && !self.is_polling {
            self.begin_update(true, cx);
        }
    }

    fn background_allowed(&self) -> bool {
        let u = &self.updates;
        u.auto
            && u.detailed
            && !u.scope.is_empty()
            && self.active_modal == ActiveModal::None
            && !self.main_window_open()
            && !self.busy_action
            && !self.parallel.busy
            // Confirming an update quits the app and cancels its pending tickets.
            && self.queue_state.pending == 0
            && self.auto_refresh
            && self.last_error.is_none()
            && self
                .monitor
                .last_success
                .is_some_and(|t| t.elapsed() < Duration::from_secs(45))
            && u.plan
                .as_ref()
                .is_some_and(|plan| plan.permits_background(&u.scope, &self.hosts))
    }

    pub(crate) fn set_install_scope(&mut self, approved: bool, cx: &mut Context<Self>) {
        if self.client.is_demo() || self.updates.applying {
            return;
        }
        let u = &mut self.updates;
        if approved {
            if !u.confirm_scope || !u.auto || !u.detailed || u.busy {
                return;
            }
            let Some(plan) = &u.plan else {
                return;
            };
            if plan.scope.is_empty() {
                return;
            }
            u.scope = plan.scope.clone();
            u.notice = None;
        } else {
            u.scope.clear();
        }
        u.confirm_scope = false;
        fleet_macos::defaults::save_background_scope(&u.scope);
        cx.notify();
    }

    pub(crate) fn toggle_checks(&mut self, cx: &mut Context<Self>) {
        if self.client.is_demo() || self.updates.applying {
            return;
        }
        self.updates.auto = !self.updates.auto;
        fleet_macos::defaults::save_update_checks(self.updates.auto);
        if !self.updates.auto {
            self.set_install_scope(false, cx);
        } else if self.updates.plan.is_none() {
            self.check_updates(true, cx);
        }
        cx.notify();
    }

    pub(crate) fn check_updates(&mut self, agents: bool, cx: &mut Context<Self>) {
        if self.client.is_demo() || self.updates.busy || self.updates.applying {
            return;
        }
        self.updates.busy = true;
        self.updates.confirm_scope = false;
        self.updates.confirm = false;
        self.updates.error = None;
        self.updates.last_check = Some(Instant::now());
        let client = self.client.clone();
        let task = self
            .runtime
            .spawn(async move { client.check_updates(agents).await });
        cx.notify();
        Self::on_done(async move { task.await? }, cx, move |c, result, cx| {
            c.updates.busy = false;
            c.updates.detailed = agents;
            c.updates.plan = None;
            match result {
                Ok(plan) => {
                    if !plan.scope.is_empty()
                        && !c.updates.scope.is_empty()
                        && plan.scope != c.updates.scope
                    {
                        c.set_install_scope(false, cx);
                        let warning = L10n::pick(
                            c.language,
                            "Состав машин изменился. Для установки в фоне нужно новое подтверждение.",
                            "Worker list changed. Approve automatic installation again.",
                        );
                        c.updates.notice = Some(warning.into());
                    }
                    if !agents && plan.available && c.updates.auto {
                        c.set_toast(
                            format!(
                                "{} Fleet {}",
                                L10n::pick(c.language, "Доступна версия", "Available update"),
                                plan.latest
                            ),
                            false,
                            cx,
                        );
                    }
                    c.updates.plan = Some(plan);
                }
                Err(e) => c.updates.error = Some(e.to_string()),
            }
            if !agents
                && c.active_modal == ActiveModal::ManageHosts
                && c.editor.tab == HostsTab::Updates
            {
                c.check_updates(true, cx);
            }
            cx.notify();
        });
    }

    pub(crate) fn apply_update(&mut self, cx: &mut Context<Self>) {
        if self.active_modal == ActiveModal::ManageHosts
            && self.editor.tab == HostsTab::Updates
            && self.updates.confirm
        {
            self.begin_update(false, cx);
        }
    }

    fn begin_update(&mut self, background: bool, cx: &mut Context<Self>) {
        if self.client.is_demo()
            || self.updates.busy
            || self.updates.applying
            || self.agent.busy
            || self.editor.saving
            || self.health.busy
            || self.daemon.changing
            || self.parallel.busy
            || !self.updates.detailed
        {
            return;
        }
        let Some(plan) = self.updates.plan.clone() else {
            return;
        };
        let agents = background || self.updates.include_agents || !plan.available;
        if !(plan.available || agents && plan.agents.iter().any(|a| a.upgrade)) {
            return;
        }
        self.updates.confirm = false;
        self.updates.applying = true;
        self.updates.error = None;
        self.updates.notice = None;
        self.updates.result = None;
        let client = self.client.clone();
        let task = self
            .runtime
            .spawn_blocking(move || client.apply_update(&plan, agents, background));
        cx.notify();
        Self::on_done(async move { task.await? }, cx, move |c, result, cx| {
            c.updates.applying = false;
            match result {
                Ok(UpdateOutcome::Ready(ready)) => {
                    if background && !c.background_allowed() {
                        // Dropping the pipe cancels the installation if the user returned.
                        cx.notify();
                        return;
                    }
                    c.quit_for_update(move || ready.confirm(), cx);
                    return;
                }
                Ok(UpdateOutcome::Installed(report)) => {
                    c.updates.result = Some(report);
                    c.updates.plan = None;
                    if !background {
                        c.check_updates(true, cx);
                    }
                }
                Err(e) => {
                    c.updates.plan = None;
                    let target = if background {
                        &mut c.updates.notice
                    } else {
                        &mut c.updates.error
                    };
                    *target = Some(e.to_string());
                }
            }
            cx.notify();
        });
    }

    pub(crate) fn quit_for_update(
        &mut self,
        handoff: impl FnOnce() -> anyhow::Result<()> + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.queue_state.confirming_quit {
            self.updates.error = Some(L10n::pick(
                self.language,
                "Fleet отменил обновление, потому что уже открыт диалог выхода. Закройте диалог и повторите обновление.",
                "Fleet cancelled the update because a quit dialog was already open. Close the dialog and try again.",
            ).into());
            cx.notify();
            return;
        }
        // The installer waits for our process to exit once we confirm.
        // Declining the prompt drops the pipe before that handoff.
        self.updates.applying = true;
        self.confirm_quit(
            fleet_macos::confirm_quit_for_update,
            cx,
            move |c, confirmed, cx| {
                c.updates.applying = false;
                if confirmed {
                    c.updates.plan = None;
                    match handoff() {
                        Ok(()) => cx.quit(),
                        Err(e) => c.updates.error = Some(e.to_string()),
                    }
                }
                cx.notify();
            },
        );
    }
}
