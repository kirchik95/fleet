mod active_job;
pub(super) mod art;
mod dock;
mod filters;
mod forward;
#[cfg(all(test, feature = "screenshots"))]
mod gestures;
mod header;
mod history;
mod live_log;
mod onboarding;
mod overview;
mod palette;
mod processes;
mod queue;
mod sidebar;
mod stop_job;
mod test_results;
mod titlebar;
use super::controls::{stale_banner, subscribe_inputs};
use crate::actions::{
    CloseModal, CycleTheme, FindMachine, OpenCleanSheet, OpenCommandPalette, OpenHostsSheet,
    OpenRunTaskSheet, OpenSettings, RefreshNow, ShowForecastMap, ToggleAutoRefresh, ToggleLanguage,
};
use crate::controller::{ActiveModal, AppEvent, FleetController, HostsTab};
use crate::selection::ProjectAccess;
use crate::theme::{FleetTheme, MONO_FONT, UI_FONT};
use crate::views::clean_sheet::render_clean_sheet;
use crate::views::hosts_sheet::{
    AddHostFormState, ComparisonForm, HostsSheetCallbacks, RenameFormState, render_hosts_sheet,
    subscribe_add_host_inputs,
};
use crate::views::parallel_sheet::{self, ParallelForm};
use crate::views::row_list::RowList;
use crate::views::run_task_sheet::{RunTaskFormState, render_run_task_sheet};
use fleet_core::{L10n, Language};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dashboard {
    Machines,
    Map,
}

pub struct MainWindowView {
    dashboard: Dashboard,
    art: art::Artwork,
    pub(super) controller: Entity<FleetController>,
    focus_handle: FocusHandle,
    machine_search: Entity<InputState>,
    palette: palette::Palette,
    pub(super) parallel_form: ParallelForm,
    service_port: Entity<InputState>,
    machine_filter: filters::MachineFilter,
    history_filters: history::Filters,
    history_rows: RowList,
    dock_height: Option<Pixels>,
    pub(super) run_form: RunTaskFormState,
    project_check: Option<Task<()>>,
    add_host_form: AddHostFormState,
    rename_form: RenameFormState,
    comparison_form: ComparisonForm,
    /// The map fits its pane until the user picks a scale.
    map_zoom: Option<f32>,
    map_scroll: ScrollHandle,
    layers: overview::Layers,
    map_run_pending: bool,
    resume_after_palette: bool,
    _subscriptions: Vec<Subscription>,
}

impl MainWindowView {
    #[cfg(feature = "screenshots")]
    pub(crate) fn show_map(&mut self) {
        self.dashboard = Dashboard::Map;
    }

    #[cfg(feature = "screenshots")]
    pub(crate) fn fill_worker_example(
        &mut self,
        advanced: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.add_host_form.advanced = advanced;
        self.add_host_form
            .select_ssh_alias("build@atlas", window, cx);
    }

    #[cfg(feature = "screenshots")]
    pub(crate) fn show_filter_example(&mut self, window: &mut Window, cx: &mut App) {
        self.machine_filter = filters::MachineFilter::Running;
        self.machine_search
            .update(cx, |input, cx| input.set_value("for", window, cx));
    }

    #[cfg(feature = "screenshots")]
    pub(crate) fn enlarge_log_example(&mut self) {
        self.dock_height = Some(px(300.));
    }

    #[cfg(feature = "screenshots")]
    pub(crate) fn fill_rename_example(&mut self, window: &mut Window, cx: &mut App) {
        let host = &self.controller.read(cx).editor.configs[2];
        let (label, code) = (host.title().to_owned(), host.short_name.clone());
        self.rename_form.fill(&label, &code, window, cx);
    }

    #[cfg(feature = "screenshots")]
    pub(crate) fn fill_comparison_example(&self, window: &mut Window, cx: &mut App) {
        use crate::controller::comparison::{Side, State};
        let (first, local, second) = match &self.controller.read(cx).stats.comparison.state {
            State::Single { job } => (job, String::new(), None),
            State::Ready { job, local_seconds } => (job, local_seconds.to_string(), None),
            State::Pair { a, b } => (a, String::new(), Some((b.host.clone(), b.job_id.clone()))),
            _ => return,
        };
        let (host, id) = (first.host.clone(), first.job_id.clone());
        self.comparison_form.fill(&host, &id, &local, window, cx);
        if let Some((host, id)) = second {
            self.comparison_form
                .fill_worker(Side::B, &host, &id, window, cx);
        }
    }

    #[cfg(feature = "screenshots")]
    pub(crate) fn fill_example(&mut self, window: &mut Window, cx: &mut App) {
        self.run_form.sync_before_run = true;
        let form = &self.run_form;
        for (input, value) in [
            (&form.sync_dir_input, "~/Projects/catalog"),
            (&form.locks_input, "test-db"),
            (&form.label_input, "integration tests"),
            (&form.cwd_input, "~/fleet-work/catalog"),
            (&form.cmd_input, "cargo test --release --test integration"),
        ] {
            input.update(cx, |state, cx| state.set_value(value, window, cx));
        }
    }

    #[cfg(feature = "screenshots")]
    pub(crate) fn fill_measured_example(&mut self, window: &mut Window, cx: &mut App) {
        self.fill_example(window, cx);
        self.run_form.prefer_measured = true;
        self.run_form
            .cwd_input
            .update(cx, |input, cx| input.set_value("", window, cx));
    }

    #[cfg(feature = "screenshots")]
    pub(crate) fn fill_queue_example(&mut self, window: &mut Window, cx: &mut App) {
        self.fill_example(window, cx);
        self.run_form.queue_priority = Some("high");
        self.run_form
            .cwd_input
            .update(cx, |input, cx| input.set_value("", window, cx));
    }

    pub fn new(
        controller: Entity<FleetController>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let run_form = RunTaskFormState::new(window, cx);
        let add_host_form = AddHostFormState::new(window, cx);
        let rename_form = RenameFormState::new(window, cx);
        let comparison_form = ComparisonForm::new(window, cx);
        let placeholder = filters::placeholder(controller.read(cx).language);
        let machine_search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .clean_on_escape()
        });
        let parallel_form = ParallelForm::new(window, cx);
        let service_port = cx.new(|cx| InputState::new(window, cx).placeholder("5173"));
        let mut subscriptions = Vec::new();
        subscriptions.extend(comparison_form.subscribe(&controller, window, cx));
        subscriptions.extend(subscribe_inputs(
            [
                &parallel_form.project,
                &parallel_form.command,
                &parallel_form.targets,
            ],
            window,
            cx,
            Self::preview_parallel,
        ));
        subscriptions.extend(subscribe_inputs(
            [&service_port],
            window,
            cx,
            Self::submit_forward,
        ));
        subscriptions.push(cx.subscribe_in(
            &machine_search,
            window,
            |_, _, event: &InputEvent, _, cx| {
                if matches!(
                    event,
                    InputEvent::Change | InputEvent::Focus | InputEvent::Blur
                ) {
                    cx.notify();
                }
            },
        ));
        subscriptions.push(cx.observe_window_activation(window, |_, window, cx| {
            if window.is_window_active() {
                cx.set_reduce_motion(fleet_macos::workspace::reduce_motion());
            }
            cx.notify();
        }));
        let (palette, events) = palette::Palette::new(controller.read(cx).language, window, cx);
        subscriptions.push(events);
        subscriptions.push(cx.observe_in(&controller, window, |this, _, window, cx| {
            this.sync_palette_focus(window, cx);
            // New data can change the height of a row that is not in view.
            this.history_rows.remeasure();
            cx.notify();
        }));
        subscriptions.push(cx.subscribe_in(
            &run_form.sync_dir_input,
            window,
            |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.check_project(true, cx);
                }
            },
        ));

        // Keep typing in the palette until it closes. An explicitly opened sheet wins.
        subscriptions.push(cx.observe_in(&controller, window, |this, _, window, cx| {
            if this.resume_after_palette
                && this.controller.read(cx).active_modal != ActiveModal::CommandPalette
            {
                this.resume_after_palette = false;
                this.resume_map_draft(window, cx);
            }
        }));
        let run_inputs = [
            &run_form.label_input,
            &run_form.cwd_input,
            &run_form.cmd_input,
            &run_form.sync_dir_input,
            &run_form.locks_input,
        ];
        subscriptions.extend(subscribe_inputs(
            run_inputs,
            window,
            cx,
            Self::submit_run_form,
        ));
        subscriptions.extend(subscribe_add_host_inputs(
            &add_host_form,
            window,
            cx,
            &controller,
            Self::on_host_ssh_edited,
            Self::on_host_caps_edited,
            Self::submit_add_host_form,
        ));
        subscriptions.extend(subscribe_inputs(
            [&rename_form.label_input, &rename_form.code_input],
            window,
            cx,
            Self::submit_rename_form,
        ));

        let ctrl_theme = controller.clone();
        subscriptions.push(cx.observe_window_appearance(window, move |_, window, cx| {
            let pref = ctrl_theme.read(cx).theme_preference;
            FleetTheme::resolve(window, pref).sync_kit_theme(cx);
            cx.notify();
        }));

        subscriptions.push(cx.subscribe_in(
            &controller,
            window,
            |this, _, event: &AppEvent, window, cx| match event {
                // The popover shows no log, so new output does not notify the controller.
                AppEvent::LogUpdated => cx.notify(),
                AppEvent::StatusUpdated => this.check_project(false, cx),
                AppEvent::LaunchFinished { failed } => {
                    if std::mem::take(&mut this.map_run_pending) && *failed {
                        if this.controller.read(cx).active_modal == ActiveModal::CommandPalette {
                            this.resume_after_palette = true;
                        } else {
                            this.resume_map_draft(window, cx);
                        }
                    }
                }
                AppEvent::JobInspected | AppEvent::OpenMainWindow => {
                    this.set_dashboard(Dashboard::Machines, cx);
                }
                AppEvent::ThemeChanged | AppEvent::LanguageChanged => {
                    let pref = this.controller.read(cx).theme_preference;
                    if matches!(event, AppEvent::LanguageChanged) {
                        let lang = this.controller.read(cx).language;
                        this.palette.set_language(lang, window, cx);
                        let placeholder = filters::placeholder(lang);
                        this.machine_search.update(cx, |input, cx| {
                            input.set_placeholder(placeholder, window, cx);
                        });
                    }
                    FleetTheme::resolve(window, pref).sync_kit_theme(cx);
                    cx.notify();
                }
                AppEvent::ModalOpened(ActiveModal::RunTask) => {
                    // A second group must be explicitly permitted for each new task.
                    this.run_form.clear_reasons();
                    this.run_form.close_templates();
                    this.run_form.groups.truncate(1);
                    this.run_form.prefer_measured = false;
                    this.run_form.capture_changes = false;
                    this.run_form.queue_priority = None;
                    this.run_form.restore = None;
                    this.run_form
                        .set_target(this.controller.read(cx).run_task_default_host.clone(), None);
                    this.check_project(true, cx);
                    cx.notify();
                }
                AppEvent::ModalOpened(ActiveModal::ManageHosts) => {
                    this.add_host_form.reset(window, cx);
                    this.comparison_form.fill("", "", "", window, cx);
                    if this.controller.read(cx).editor.first_worker {
                        let input = this.add_host_form.ssh_input.read(cx).focus_handle(cx);
                        window.focus(&input, cx);
                    }
                    cx.notify();
                }
                AppEvent::RenameStarted { label, code } => {
                    this.rename_form.fill(label, code, window, cx);
                    cx.notify();
                }
                AppEvent::HostProbeFinished(info) => {
                    this.add_host_form.apply_probe(info, window, cx);
                    cx.notify();
                }
                _ => {}
            },
        ));

        // The map reads these fields of the closed task form.
        for input in [&run_form.cwd_input, &run_form.locks_input] {
            subscriptions.push(cx.observe(input, |this, _, cx| this.layers.refresh(cx)));
        }
        subscriptions.push(cx.observe_self(|this, cx| this.layers.refresh(cx)));

        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        let init_pref = controller.read(cx).theme_preference;
        FleetTheme::resolve(window, init_pref).sync_kit_theme(cx);

        Self {
            controller,
            dashboard: Dashboard::Machines,
            art: art::Artwork::shared(cx),
            focus_handle,
            run_form,
            project_check: None,
            machine_search,
            palette,
            parallel_form,
            service_port,
            machine_filter: filters::MachineFilter::All,
            history_filters: history::Filters::default(),
            // A failed job has a second line.
            history_rows: RowList::new([px(33.), px(51.)]),
            dock_height: None,
            add_host_form,
            rename_form,
            comparison_form,
            map_zoom: None,
            map_scroll: ScrollHandle::new(),
            layers: overview::Layers::new(cx),
            map_run_pending: false,
            resume_after_palette: false,
            _subscriptions: subscriptions,
        }
    }

    fn preview_parallel(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let request = self.parallel_form.request(cx);
        self.controller
            .update(cx, |c, cx| c.preview_parallel(request, cx));
    }

    fn set_dashboard(&mut self, mode: Dashboard, cx: &mut Context<Self>) {
        if self.dashboard != mode {
            self.dashboard = mode;
            self.controller.update(cx, |ctrl, cx| {
                ctrl.set_dock_visible(mode == Dashboard::Machines, cx)
            });
            cx.notify();
        }
    }

    pub(super) fn check_project(&mut self, changed: bool, cx: &mut Context<Self>) {
        // A folder on a network volume can take longer to check than a status poll.
        if !changed && self.project_check.is_some() {
            return;
        }
        let client = &self.controller.read(cx).client;
        let form = &mut self.run_form;
        if !form.sync_before_run || client.is_demo() {
            form.project = ProjectAccess::NoCopy;
            self.project_check = None;
            return;
        }
        let source = form.sync_dir_input.read(cx).value().to_string();
        if source.trim().is_empty() {
            form.project = ProjectAccess::InvalidFolder;
            self.project_check = None;
            return;
        }
        if changed {
            form.project = ProjectAccess::Checking;
        }
        let catalog = client.catalog().to_owned();
        let check = cx.background_spawn(async move { ProjectAccess::load(&catalog, &source) });
        // Replacing the task cancels delivery of results for the previous input.
        self.project_check = Some(cx.spawn(async move |this, cx| {
            let project = check.await;
            let _ = this.update(cx, |view, cx| {
                view.project_check = None;
                view.run_form.project = project;
                cx.notify();
            });
        }));
    }

    fn resume_map_draft(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.controller.read(cx).active_modal != ActiveModal::None {
            return;
        }
        // Opening a fresh form would clear the worker and the launch options.
        self.controller.update(cx, |c, cx| {
            c.active_modal = ActiveModal::RunTask;
            cx.notify();
        });
        // Never redirect keystrokes intended for a search field into a command.
        if self.focus_handle.is_focused(window) {
            window.focus(&self.run_form.cmd_input.read(cx).focus_handle(cx), cx);
        } else {
            window.focus(&self.focus_handle, cx);
        }
    }

    pub(super) fn submit_run_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run_form
            .discard_stale_reasons(self.controller.read(cx), cx);
        if !self.run_form.can_submit(self.controller.read(cx), cx) {
            return;
        }
        let req = self.run_form.build_request(cx);
        let preview = self
            .run_form
            .checked_host(&req)
            .map(str::to_owned)
            .or_else(|| {
                (req.host == "auto")
                    .then(|| {
                        self.run_form
                            .project
                            .pick(
                                &self.run_form.requirements(cx),
                                &self.controller.read(cx).hosts,
                            )
                            .map(|h| h.name.clone())
                    })
                    .flatten()
            });
        self.run_form.clear_reasons();
        self.map_run_pending = self.dashboard == Dashboard::Map && req.queue_priority.is_none();
        if self.map_run_pending {
            window.focus(&self.focus_handle, cx);
        }
        self.controller.update(cx, |ctrl, cx| {
            if self.map_run_pending {
                // The draft stays with this window, independent of dashboard switches.
                ctrl.active_modal = ActiveModal::None;
            }
            ctrl.submit_run_task_inner(req, preview, None, self.run_form.restore.as_ref(), cx);
        });
    }

    pub(super) fn inspect_candidate(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ctrl = self.controller.read(cx);
        let Some(host) = ctrl.hosts.iter().find(|h| h.name == name) else {
            return;
        };
        if ctrl.active_modal != ActiveModal::RunTask {
            return;
        }
        if !self.machine_filter.matches(
            host,
            &self.machine_search.read(cx).value().trim().to_lowercase(),
        ) {
            self.machine_filter = filters::MachineFilter::All;
            self.machine_search
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        self.controller.update(cx, |c, cx| {
            c.close_modal(cx);
            c.select_host(name.into(), cx);
        });
        self.set_dashboard(Dashboard::Machines, cx);
    }

    fn on_host_ssh_edited(&mut self, cx: &mut Context<Self>) {
        self.add_host_form.forget_hardware();
        cx.notify();
    }

    fn on_host_caps_edited(&mut self, cx: &mut Context<Self>) {
        self.add_host_form.caps_manually_edited = true;
        cx.notify();
    }

    fn submit_add_host_form(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let cfg = self.add_host_form.build_config(cx);
        self.controller
            .update(cx, |ctrl, cx| ctrl.add_host(cfg, cx));
    }

    fn submit_rename_form(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let (label, code) = self.rename_form.values(cx);
        self.controller
            .update(cx, |ctrl, cx| ctrl.rename_host(label, code, cx));
    }

    fn render_detail_pane(&self, height: Pixels, theme: &FleetTheme, cx: &Context<Self>) -> Div {
        let ctrl = self.controller.read(cx);
        let lang = ctrl.language;
        let Some(host) = ctrl.selected_host_data() else {
            let has_error = ctrl.last_error.is_some();
            let retry = self.controller.clone();
            return div()
                .flex_1()
                .h_full()
                .bg(theme.surface)
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(12.0))
                .child(
                    div()
                        .font_family(MONO_FONT)
                        .text_size(px(12.0))
                        .text_color(theme.text_muted)
                        .child(if let Some(err) = &ctrl.last_error {
                            match lang {
                                Language::Ru => format!("Ошибка опроса fleet: {err}"),
                                Language::En => format!("Fleet poll error: {err}"),
                            }
                        } else {
                            L10n::pick(
                                lang,
                                "Опрос машин через fleet…",
                                "Polling machines via fleet…",
                            )
                            .to_string()
                        }),
                )
                .children(self.render_forward(theme, cx))
                .when(has_error && !ctrl.is_polling, |el| {
                    el.child(
                        div()
                            .id("empty-retry-btn")
                            .px(px(13.0))
                            .py(px(7.0))
                            .rounded(px(7.0))
                            .bg(theme.primary_btn_bg)
                            .cursor_pointer()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.primary_btn_fg)
                            .child(L10n::pick(lang, "Повторить опрос", "Retry"))
                            .on_click(move |_, _, cx| {
                                retry.update(cx, |c, cx| c.refresh_status(cx));
                            }),
                    )
                });
        };

        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(theme.surface)
            .flex()
            .flex_col()
            .child(self.render_host_header(host, lang, theme, height < px(710.), ctrl.rex))
            .child(self.render_active_job_section(host, lang, theme, ctrl))
            .children(self.render_forward(theme, cx))
            .child(self.render_split_pane(host, lang, theme, height, cx))
    }
}
impl Render for MainWindowView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pref = self.controller.read(cx).theme_preference;
        let theme = FleetTheme::resolve(window, pref);
        let ctrl = self.controller.read(cx);
        let lang = ctrl.language;
        let stale = ctrl.last_error.is_some() && !ctrl.hosts.is_empty();
        let first_worker = ctrl.needs_first_worker();
        let modal = &ctrl.active_modal;
        // A failed launch from the map can reopen the same draft after the palette closes.
        if *modal != ActiveModal::RunTask && !self.map_run_pending && !self.resume_after_palette {
            self.run_form.clear_forecast_choice();
        }
        self.run_form.discard_stale_reasons(ctrl, cx);
        let forecast_map = self.run_form.forecast_map.as_ref();
        let toast = self.controller.read(cx).toast.clone();

        let modal_el = match modal {
            ActiveModal::None => None,
            ActiveModal::CommandPalette => {
                Some(self.render_palette(window.viewport_size().height, &theme, cx))
            }
            ActiveModal::StopJob { host, job_id } => {
                Some(stop_job::render(&self.controller, host, job_id, &theme, cx))
            }
            ActiveModal::Clean => Some(render_clean_sheet(&self.controller, &theme, cx)),
            ActiveModal::ParallelTests => Some(parallel_sheet::render(
                &self.controller,
                &self.parallel_form,
                &theme,
                cx,
            )),
            ActiveModal::RunTask => Some(if let Some(map) = forecast_map {
                self.render_forecast_map(&map.scroll, &theme, window, cx)
            } else {
                render_run_task_sheet(&self.controller, &self.run_form, &theme, cx)
            }),
            ActiveModal::ManageHosts => Some(render_hosts_sheet(
                &self.controller,
                &self.add_host_form,
                &self.rename_form,
                &self.comparison_form,
                &theme,
                cx,
                HostsSheetCallbacks {
                    on_pick_alias: |this, alias, window, cx| {
                        this.add_host_form.select_ssh_alias(&alias, window, cx);
                        this.controller
                            .update(cx, |ctrl, cx| ctrl.clear_host_probe(cx));
                        cx.notify();
                    },
                    on_probe: |this, cx| {
                        let ssh = this.add_host_form.ssh_input.read(cx).value().to_string();
                        this.controller
                            .update(cx, |ctrl, cx| ctrl.probe_candidate_host(ssh, cx));
                    },
                    on_set_os: |this, os, window, cx| {
                        let is_mac = os == "macos";
                        this.add_host_form.os = os;
                        this.add_host_form.arch = if is_mac {
                            "arm64".to_string()
                        } else {
                            "x86_64".to_string()
                        };
                        if this.add_host_form.max_jobs == 4 && is_mac {
                            this.add_host_form.max_jobs = 2;
                        } else if this.add_host_form.max_jobs == 2 && !is_mac {
                            this.add_host_form.max_jobs = 4;
                        }
                        this.add_host_form.sync_default_caps(window, cx);
                        cx.notify();
                    },
                    on_set_arch: |this, arch, window, cx| {
                        this.add_host_form.arch = arch;
                        this.add_host_form.sync_default_caps(window, cx);
                        cx.notify();
                    },
                    on_set_docker: |this, docker, window, cx| {
                        this.add_host_form.docker = docker;
                        this.add_host_form.sync_default_caps(window, cx);
                        cx.notify();
                    },
                    on_adjust_slots: |this, delta, cx| {
                        let next = (this.add_host_form.max_jobs as i32 + delta).clamp(1, 16) as u32;
                        this.add_host_form.max_jobs = next;
                        cx.notify();
                    },
                    on_toggle_advanced: |this, cx| {
                        this.add_host_form.advanced = !this.add_host_form.advanced;
                        cx.notify();
                    },
                    on_toggle_primary: |this, cx| {
                        this.add_host_form.primary = !this.add_host_form.primary;
                        cx.notify();
                    },
                    on_submit: Self::submit_add_host_form,
                    on_rename: Self::submit_rename_form,
                },
            )),
        };

        div()
            .id("fleet-main-window")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &OpenCommandPalette, _, cx| {
                this.controller
                    .update(cx, |c, cx| c.open_command_palette(cx));
            }))
            .on_action(cx.listener(|this, _: &FindMachine, window, cx| {
                let ctrl = this.controller.read(cx);
                if ctrl.active_modal == ActiveModal::None && !ctrl.needs_first_worker() {
                    this.set_dashboard(Dashboard::Machines, cx);
                    let focus = this.machine_search.read(cx).focus_handle(cx);
                    window.focus(&focus, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &RefreshNow, _, cx| {
                this.controller.update(cx, |c, cx| {
                    c.refresh_status(cx);
                    c.refresh_clean_audit(cx);
                });
            }))
            .on_action(cx.listener(|this, _: &ShowForecastMap, window, cx| {
                this.open_forecast_map(window, cx);
            }))
            .map(|el| {
                if forecast_map.is_some() {
                    // Other sheets would replace the task that owns this forecast.
                    el.on_action(|_: &OpenRunTaskSheet, _, cx| cx.stop_propagation())
                        .on_action(|_: &OpenCleanSheet, _, cx| cx.stop_propagation())
                        .on_action(|_: &OpenHostsSheet, _, cx| cx.stop_propagation())
                        .on_action(|_: &OpenSettings, _, cx| cx.stop_propagation())
                } else {
                    el.on_action(cx.listener(|this, _: &OpenCleanSheet, _, cx| {
                        this.controller.update(cx, |c, cx| c.open_clean_modal(cx));
                    }))
                    .on_action(cx.listener(|this, _: &OpenRunTaskSheet, _, cx| {
                        this.controller
                            .update(cx, |c, cx| c.open_run_task_modal(None, cx));
                    }))
                    .on_action(cx.listener(
                        |this, _: &OpenHostsSheet, _, cx| {
                            this.controller
                                .update(cx, |c, cx| c.open_hosts_modal(HostsTab::List, cx));
                        },
                    ))
                }
            })
            .on_action(cx.listener(|this, _: &CloseModal, window, cx| {
                if this.run_form.forecast_map.is_some() {
                    this.close_forecast_map(window, cx);
                } else {
                    this.controller.update(cx, |c, cx| c.close_modal(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &CycleTheme, _, cx| {
                this.controller.update(cx, |c, cx| c.cycle_theme(cx));
            }))
            .on_action(cx.listener(|this, _: &ToggleLanguage, _, cx| {
                this.controller.update(cx, |c, cx| c.toggle_language(cx));
            }))
            .on_action(cx.listener(|this, _: &ToggleAutoRefresh, _, cx| {
                this.controller
                    .update(cx, |c, cx| c.toggle_auto_refresh(cx));
            }))
            .relative()
            .w_full()
            .h_full()
            .bg(theme.surface)
            .font_family(UI_FONT)
            .text_color(theme.text)
            .flex()
            .flex_col()
            .child(self.layers.show(overview::Part::Titlebar, window))
            .when(stale, |el| el.child(stale_banner(lang, &theme)))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .map(|body| match self.dashboard {
                        _ if first_worker => body.child(self.onboarding(lang, &theme)),
                        Dashboard::Machines => {
                            body.child(self.render_sidebar(&theme, window, cx)).child(
                                self.render_detail_pane(window.viewport_size().height, &theme, cx),
                            )
                        }
                        Dashboard::Map => body.child(self.render_overview(&theme, window, cx)),
                    })
                    .map(|body| {
                        super::design::enter(
                            ("dashboard", self.dashboard as usize),
                            body.relative(),
                        )
                    }),
            )
            .when_some(modal_el, |el, overlay| el.child(overlay))
            .when_some(toast, |el, t| {
                el.child(
                    div()
                        .absolute()
                        .right(px(16.0))
                        .bottom(px(16.0))
                        .px(px(12.0))
                        .py(px(8.0))
                        .rounded(px(8.0))
                        .bg(if t.is_error {
                            theme.orange.bg
                        } else {
                            theme.surface_selected
                        })
                        .border_1()
                        .border_color(if t.is_error {
                            theme.orange.fg
                        } else {
                            theme.border_strong
                        })
                        .font_family(MONO_FONT)
                        .text_size(px(11.0))
                        .text_color(if t.is_error {
                            theme.orange.fg
                        } else {
                            theme.text
                        })
                        .child(t.text)
                        .with_animation(
                            "toast-entry",
                            Animation::new(std::time::Duration::from_millis(170)),
                            |el, p| el.opacity(p).bottom(px(8. + 8. * p)),
                        ),
                )
            })
    }
}
