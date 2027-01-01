//! Render the real views against static, public demo data. Never load a worker catalog or job log.
use crate::assets::FleetAssets;
use crate::controller::{ActiveModal, FleetController, HostsTab};
use crate::views::{MainWindowView, MenuBarPopoverView};
use fleet_core::cli::{AgentAction, AgentInstall, AgentStatus};
use fleet_core::monitor::daemon::{Status, WorkerStatus};
use fleet_core::{FleetClient, Language, ThemePreference};
use gpui_kit::*;
use std::path::{Path, PathBuf};
use std::sync::Arc;

// A hidden macOS window is limited by the attached display. Paint the same
// layout at 3x in tiles so even a 1x worker can export a full Retina image.
pub(crate) const SCALE: f32 = 3.;

struct Canvas<V: Render> {
    view: Entity<V>,
    origin: Point<Pixels>,
    size: Size<Pixels>,
}

impl<V: Render> Render for Canvas<V> {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .absolute()
            .left(-self.origin.x)
            .top(-self.origin.y)
            .w(self.size.width)
            .h(self.size.height)
            .child(self.view.clone())
    }
}

fn open_canvas<V: Render>(
    options: WindowOptions,
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
) -> anyhow::Result<(AnyWindowHandle, Entity<V>, Entity<Canvas<V>>)> {
    let (handle, canvas) = gpui_kit::open_window(options, cx, move |w, cx| {
        let view = build(w, cx);
        cx.new(|_| Canvas {
            view,
            origin: Point::default(),
            size: w.viewport_size(),
        })
    })?;
    let view = canvas.read(cx).view.clone();
    Ok((handle, view, canvas))
}

fn save_canvas<V: Render>(
    handle: AnyWindowHandle,
    canvas: Entity<Canvas<V>>,
    path: PathBuf,
    cx: &mut App,
) -> anyhow::Result<()> {
    handle.update(cx, |_, window, cx| -> anyhow::Result<()> {
        let size = window.viewport_size();
        let width = (f32::from(size.width) * SCALE) as u32;
        let height = (f32::from(size.height) * SCALE) as u32;
        let mut frame = image::RgbaImage::new(width, height);
        window.set_scale_factor(SCALE);
        let mut y = 0;
        while y < height {
            let mut x = 0;
            let mut rows = 0;
            while x < width {
                canvas.update(cx, |c, cx| {
                    c.origin = point(px(x as f32 / SCALE), px(y as f32 / SCALE));
                    cx.notify();
                });
                window.refresh();
                window.draw(cx).clear(cx);
                let tile = window.render_to_image()?;
                rows = tile.height().min(height - y);
                let cols = tile.width().min(width - x);
                anyhow::ensure!(rows > 0 && cols > 0, "Empty screenshot tile");
                for row in 0..rows {
                    let dst = ((y + row) * width + x) as usize * 4;
                    let src = (row * tile.width()) as usize * 4;
                    let len = cols as usize * 4;
                    frame.as_flat_samples_mut().samples[dst..dst + len]
                        .copy_from_slice(&tile.as_raw()[src..src + len]);
                }
                x += cols;
            }
            y += rows;
        }
        frame.save(path)?;
        window.remove_window();
        Ok(())
    })?
}

pub fn export(out: PathBuf, only: Vec<String>) -> anyhow::Result<()> {
    std::fs::create_dir(&out)?;
    let rt = Arc::new(
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?,
    );
    gpui_kit::application()
        .with_assets(FleetAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            for (locale, lang) in [("en", Language::En), ("ru", Language::Ru)] {
                let folder = out.join(locale);
                std::fs::create_dir(&folder).expect("create locale directory");
                for (file, theme, modal) in [
                    (
                        "diagnostics",
                        ThemePreference::Light,
                        ActiveModal::ManageHosts,
                    ),
                    (
                        "diagnostics-dark",
                        ThemePreference::Dark,
                        ActiveModal::ManageHosts,
                    ),
                    (
                        "statistics",
                        ThemePreference::Light,
                        ActiveModal::ManageHosts,
                    ),
                    (
                        "statistics-dark",
                        ThemePreference::Dark,
                        ActiveModal::ManageHosts,
                    ),
                    ("statistics-analytics", ThemePreference::Light,ActiveModal::ManageHosts),
                    ("statistics-analytics-dark",ThemePreference::Dark,ActiveModal::ManageHosts),
                    ("statistics-analytics-empty",ThemePreference::Light,ActiveModal::ManageHosts),
                    ("statistics-analytics-empty-dark",ThemePreference::Dark,ActiveModal::ManageHosts),
                    ("worker-performance",ThemePreference::Light,ActiveModal::ManageHosts),
                    ("worker-performance-dark",ThemePreference::Dark,ActiveModal::ManageHosts),
                    ("statistics-savings",ThemePreference::Light,ActiveModal::ManageHosts),
                    ("statistics-savings-dark",ThemePreference::Dark,ActiveModal::ManageHosts),
                    ("statistics-workers",ThemePreference::Light,ActiveModal::ManageHosts),
                    ("statistics-workers-dark",ThemePreference::Dark,ActiveModal::ManageHosts),
                    ("statistics-submission",ThemePreference::Light,ActiveModal::ManageHosts),
                    ("statistics-submission-dark",ThemePreference::Dark,ActiveModal::ManageHosts),
                    ("launch-delay",ThemePreference::Light,ActiveModal::ManageHosts),
                    ("launch-delay-dark",ThemePreference::Dark,ActiveModal::ManageHosts),
                    ("forecast-result",ThemePreference::Light,ActiveModal::ManageHosts),
                    ("forecast-result-dark",ThemePreference::Dark,ActiveModal::ManageHosts),
                    (
                        "infrastructure",
                        ThemePreference::Light,
                        ActiveModal::ManageHosts,
                    ),
                    (
                        "infrastructure-dark",
                        ThemePreference::Dark,
                        ActiveModal::ManageHosts,
                    ),
                    ("limits", ThemePreference::Light, ActiveModal::ManageHosts),
                    ("projects", ThemePreference::Light, ActiveModal::ManageHosts),
                    ("projects-dark", ThemePreference::Dark, ActiveModal::ManageHosts),
                    ("storage", ThemePreference::Light, ActiveModal::ManageHosts),
                    ("updates", ThemePreference::Light, ActiveModal::ManageHosts),
                    (
                        "updates-dark",
                        ThemePreference::Dark,
                        ActiveModal::ManageHosts,
                    ),
                    ("design-system", ThemePreference::Light,ActiveModal::None),
                    ("design-system-dark", ThemePreference::Dark,ActiveModal::None),
                    ("command-palette", ThemePreference::Light, ActiveModal::CommandPalette),
                    ("command-palette-dark", ThemePreference::Dark, ActiveModal::CommandPalette),
                    ("parallel-tests", ThemePreference::Light, ActiveModal::ParallelTests),
                    ("parallel-tests-dark", ThemePreference::Dark, ActiveModal::ParallelTests),
                    ("task-templates", ThemePreference::Light, ActiveModal::RunTask),
                    ("task-templates-dark", ThemePreference::Dark, ActiveModal::RunTask),
                    ("task-template-edit", ThemePreference::Light, ActiveModal::RunTask),
                    ("task-template-edit-dark", ThemePreference::Dark, ActiveModal::RunTask),
                    ("priority", ThemePreference::Light, ActiveModal::RunTask),
                    ("priority-dark", ThemePreference::Dark, ActiveModal::RunTask),
                    ("measured-pick", ThemePreference::Light, ActiveModal::RunTask),
                    ("measured-pick-dark", ThemePreference::Dark, ActiveModal::RunTask),
                    ("queue-errors", ThemePreference::Light, ActiveModal::None),
                    ("queue-errors-dark", ThemePreference::Dark, ActiveModal::None),
                    ("queue", ThemePreference::Light, ActiveModal::None),
                    ("queue-dark", ThemePreference::Dark, ActiveModal::None),
                    ("queue-drafts", ThemePreference::Light, ActiveModal::None),
                    ("queue-drafts-dark", ThemePreference::Dark, ActiveModal::None),
                    ("map-queue", ThemePreference::Light, ActiveModal::None),
                    ("map-queue-dark", ThemePreference::Dark, ActiveModal::None),
                    ("history", ThemePreference::Light,ActiveModal::None),
                    ("history-dark", ThemePreference::Dark,ActiveModal::None),
                    ("history-check", ThemePreference::Light,ActiveModal::None),
                    ("history-check-dark", ThemePreference::Dark,ActiveModal::None),
                    ("history-filters", ThemePreference::Light,ActiveModal::None),
                    ("history-filters-dark", ThemePreference::Dark,ActiveModal::None),
                    ("test-results", ThemePreference::Light,ActiveModal::None),
                    ("test-results-dark", ThemePreference::Dark,ActiveModal::None),
                    ("test-results-empty", ThemePreference::Light,ActiveModal::None),
                    ("test-results-empty-dark", ThemePreference::Dark,ActiveModal::None),
                    ("rex", ThemePreference::Light,ActiveModal::None),
                    ("rex-dark", ThemePreference::Dark,ActiveModal::None),
                    ("idle", ThemePreference::Light,ActiveModal::None),
                    ("onboarding", ThemePreference::Light, ActiveModal::None),
                    ("onboarding-dark", ThemePreference::Dark, ActiveModal::None),
                    ("offline", ThemePreference::Dark,ActiveModal::None),
                    ("remove-worker", ThemePreference::Light,ActiveModal::ManageHosts),
                    ("clean-confirm", ThemePreference::Light,ActiveModal::Clean),
                    ("stop-confirm", ThemePreference::Light,ActiveModal::None),
                    ("stop-confirm-dark", ThemePreference::Dark,ActiveModal::None),
                    ("main-dark", ThemePreference::Dark, ActiveModal::None),
                    ("main-light", ThemePreference::Light, ActiveModal::None),
                    ("main-filtered", ThemePreference::Light, ActiveModal::None),
                    ("main-filtered-dark", ThemePreference::Dark, ActiveModal::None),
                    ("main-expanded", ThemePreference::Light, ActiveModal::None),
                    ("main-expanded-dark", ThemePreference::Dark, ActiveModal::None),
                    ("forecast", ThemePreference::Light, ActiveModal::None),
                    ("forecast-dark", ThemePreference::Dark, ActiveModal::None),
                    ("reserved-light", ThemePreference::Light, ActiveModal::None),
                    ("reserved-dark", ThemePreference::Dark, ActiveModal::None),
                    ("map-light", ThemePreference::Light, ActiveModal::None),
                    ("map-dark", ThemePreference::Dark, ActiveModal::None),
                    ("map-fleet", ThemePreference::Light, ActiveModal::None),
                    ("map-fleet-dark", ThemePreference::Dark, ActiveModal::None),
                    ("rename-worker", ThemePreference::Light, ActiveModal::ManageHosts),
                    ("rename-worker-dark", ThemePreference::Dark, ActiveModal::ManageHosts),
                    ("icons", ThemePreference::Light, ActiveModal::ManageHosts),
                    ("icons-dark", ThemePreference::Dark, ActiveModal::ManageHosts),
                    ("workers", ThemePreference::Light, ActiveModal::ManageHosts),
                    (
                        "workers-dark",
                        ThemePreference::Dark,
                        ActiveModal::ManageHosts,
                    ),
                    (
                        "notifications-dark",
                        ThemePreference::Dark,
                        ActiveModal::ManageHosts,
                    ),
                    (
                        "menu-bar-popover-light",
                        ThemePreference::Light,
                        ActiveModal::None,
                    ),
                    (
                        "clean-hygiene-dark",
                        ThemePreference::Dark,
                        ActiveModal::Clean,
                    ),
                    (
                        "run-task-light",
                        ThemePreference::Light,
                        ActiveModal::RunTask,
                    ),
                    ("run-task", ThemePreference::Dark, ActiveModal::RunTask),
                    ("why-worker", ThemePreference::Light, ActiveModal::RunTask),
                    ("why-worker-dark", ThemePreference::Dark, ActiveModal::RunTask),
                    ("worker-forecast", ThemePreference::Light, ActiveModal::RunTask),
                    ("worker-forecast-dark", ThemePreference::Dark, ActiveModal::RunTask),
                    ("map-forecast", ThemePreference::Light, ActiveModal::RunTask),
                    ("map-forecast-dark", ThemePreference::Dark, ActiveModal::RunTask),
                    (
                        "add-worker",
                        ThemePreference::Light,
                        ActiveModal::ManageHosts,
                    ),
                    (
                        "add-worker-dark",
                        ThemePreference::Dark,
                        ActiveModal::ManageHosts,
                    ),
                    ("add-worker-advanced", ThemePreference::Light, ActiveModal::ManageHosts),
                    ("add-worker-advanced-dark", ThemePreference::Dark, ActiveModal::ManageHosts),
                    (
                        "install-agent",
                        ThemePreference::Light,
                        ActiveModal::ManageHosts,
                    ),
                    (
                        "install-agent-dark",
                        ThemePreference::Dark,
                        ActiveModal::ManageHosts,
                    ),
                    (
                        "monitoring",
                        ThemePreference::Dark,
                        ActiveModal::ManageHosts,
                    ),
                    (
                        "monitoring-light",
                        ThemePreference::Light,
                        ActiveModal::ManageHosts,
                    ),
                    (
                        "appearance",
                        ThemePreference::Light,
                        ActiveModal::ManageHosts,
                    ),
                    (
                        "appearance-dark",
                        ThemePreference::Dark,
                        ActiveModal::ManageHosts,
                    ),
                    ("integrations", ThemePreference::Light, ActiveModal::ManageHosts),
                    ("integrations-dark", ThemePreference::Dark, ActiveModal::ManageHosts),
                    (
                        "notifications",
                        ThemePreference::Light,
                        ActiveModal::ManageHosts,
                    ),
                    ("clean-hygiene", ThemePreference::Light, ActiveModal::Clean),
                    ("menu-bar-popover", ThemePreference::Dark, ActiveModal::None),
                ] {
                    if !only.is_empty() && !only.iter().any(|name| file.starts_with(name)) {
                        continue;
                    }
                    let controller = cx.new(|_| {
                        let mut ctrl =
                            FleetController::new(rt.clone(), None, FleetClient::discover());
                        if file.starts_with("onboarding") {
                            ctrl.language = lang;
                            ctrl.theme_preference = theme;
                            ctrl.show_demo_onboarding();
                            return ctrl;
                        }
                        let workers = include_str!("screenshots/workers.json");
                        ctrl.hosts = serde_json::from_str(workers).unwrap();
                        ctrl.editor.configs = serde_json::from_str(workers).unwrap();
                        ctrl.hosts[0].stale_containers = ctrl.hosts[0]
                            .containers
                            .iter()
                            .filter(|c| c.stale)
                            .cloned()
                            .collect();
                        ctrl.probe_ms = 8;
                        ctrl.selected_host = ctrl.hosts[0].name.clone();
                        ctrl.language = lang;
                        if lang == Language::Ru {
                            ctrl.hosts[0].jobs[0].label = "Тесты каталога".into();
                            ctrl.hosts[1].jobs[0].label = "Замер скорости поиска".into();
                            ctrl.hosts[0].history[0].label = "Сборка".into();
                            ctrl.hosts[1].history[0].label = "Сборка образа Docker".into();
                            ctrl.hosts[2].history[0].label = "Модульные тесты".into();
                        }
                        if matches!(file, "forecast" | "forecast-dark") {
                            forecast_history(&mut ctrl.hosts[0]);
                        }
                        if file.starts_with("history-filters") {
                            history_filters_example(&mut ctrl.hosts, lang);
                        }
                        ctrl.history = fleet_core::StatusSnapshot::history_from(&ctrl.hosts);
                        ctrl.theme_preference = theme;
                        ctrl.active_modal = modal;
                        ctrl.mark_demo_snapshot_fresh();
                        if file.starts_with("stop-confirm") {
                            ctrl.active_modal = ActiveModal::StopJob {
                                host: ctrl.selected_host.clone(),
                                job_id: ctrl.hosts[0].jobs[0].id.clone(),
                            };
                        }
                        ctrl.log.key =
                            Some((ctrl.hosts[0].name.clone(), ctrl.hosts[0].jobs[0].id.clone()));
                        ctrl.log.text = include_str!("screenshots/output.txt").into();
                        if file.starts_with("worker-forecast") || file.starts_with("map-forecast") {
                            forecast_workers(&mut ctrl);
                        }
                        if file.starts_with("test-results") {
                            let host = &mut ctrl.hosts[2];
                            ctrl.selected_host = host.name.clone();
                            ctrl.log.key = Some((host.name.clone(), host.history[0].id.clone()));
                            ctrl.log.text = if file.starts_with("test-results-empty") {
                                host.history[0].exit_code = 0;
                                include_str!("screenshots/test-empty.txt")
                            } else {
                                include_str!("screenshots/test-failure.txt")
                            }.into();
                            ctrl.log.tests = fleet_core::test_summary::parse_tests(&ctrl.log.text);
                            ctrl.history = fleet_core::StatusSnapshot::history_from(&ctrl.hosts);
                        }
                        if file.starts_with("main-") || file.starts_with("run-task") || file.starts_with("measured-pick") {
                            ctrl.hosts[0].jobs[0].locks = vec!["test-db".into(), "port-5432".into()];
                        }
                        if file.starts_with("reserved-") {
                            let host = &mut ctrl.hosts[1];
                            host.cpu_pct = Some(6.1);
                            host.load = vec![0.61, 0.53, 0.5];
                            ctrl.selected_host = host.name.clone();
                            ctrl.log.key = Some((host.name.clone(), host.jobs[0].id.clone()));
                            ctrl.log.text = "Running index benchmark…".into();
                        }
                        if file.starts_with("menu-bar-popover") {
                            ctrl.hosts[2].disk_free_gb = 12.;
                            ctrl.hosts[2].min_free_disk_gb = 15.;
                            ctrl.group_by_project = file.ends_with("light");
                        }
                        if file.starts_with("infrastructure")
                            || file.starts_with("projects")
                            || file == "storage"
                            || file == "limits"
                        {
                            ctrl.editor.tab = HostsTab::Infrastructure;
                            ctrl.infra.name = ctrl.selected_host.clone();
                            let settings = fleet_core::policy::Settings {
                                name: ctrl.infra.name.clone(),
                                ssh: "build@forge".into(),
                                max_jobs: 4,
                                min_free_ram_gb: 6.,
                                min_free_disk_gb: 25.,
                                revision: "demo".into(),
                                allowed_projects: file.starts_with("projects").then(|| vec![
                                    "/Users/demo/Projects/catalog".into(),
                                    "/Users/demo/Projects/search".into(),
                                ]),
                                policy: fleet_core::policy::Policy {
                                    cpu_limit: Some(85),
                                    enforce_limits: true,
                                    hours: (file != "storage").then(|| "09:00-21:00".into()),
                                    ..Default::default()
                                },
                            };
                            ctrl.infra.original = Some(settings.clone());
                            ctrl.infra.draft = Some(settings);
                            if file.starts_with("projects") {
                                ctrl.infra.section = crate::controller::WorkerSection::Projects;
                            }
                            if file == "limits" {
                                ctrl.infra.section = crate::controller::WorkerSection::Limits;
                            }
                            if file == "storage" {
                                ctrl.infra.section = crate::controller::WorkerSection::Disk;
                                use fleet_core::cli::infrastructure::{Cache, Storage};
                                ctrl.infra.storage = Some(Storage {
                                    host: ctrl.infra.name.clone(),
                                    ssh: "build@forge".into(),
                                    idle: true,
                                    days: 14,
                                    copies: 2,
                                    bytes: 618659840,
                                    caches: vec![Cache {
                                        name: "catalog".into(),
                                        bytes: 1233125376,
                                        token: "demo".into(),
                                    }],
                                });
                            }
                        } else if file.starts_with("diagnostics")
                            || file.starts_with("statistics")
                            || file.starts_with("worker-performance")
                            || comparison_screen(file)
                            || file.starts_with("updates")
                        {
                            operations(&mut ctrl, file);
                        } else if file.starts_with("icons") {
                            ctrl.editor.tab = HostsTab::List;
                            ctrl.icon_picker = Some(ctrl.selected_host.clone());
                            ctrl.machine_icons.insert(ctrl.selected_host.clone(), "rack".into());
                        } else if file.starts_with("rename-worker") {
                            ctrl.editor.tab = HostsTab::List;
                            let label = if lang == Language::Ru { "Мини на полке" } else { "Shelf mini" };
                            ctrl.editor.configs[2].display_name = label.into();
                            ctrl.hosts[2].display_name = label.into();
                            ctrl.editor.renaming = Some(ctrl.hosts[2].name.clone());
                        } else if file.starts_with("workers") {
                            ctrl.editor.tab = HostsTab::List;
                        } else if file.starts_with("add-worker") {
                            ctrl.editor.tab = HostsTab::Add;
                            ctrl.editor.setup_agent = true;
                        } else if file.starts_with("install-agent") {
                            ctrl.editor.tab = HostsTab::Monitoring;
                            ctrl.daemon.known = true;
                            ctrl.login.enabled = Some(false);
                            let mut status = AgentStatus {
                                host: ctrl.selected_host.clone(),
                                ssh: Some("build@forge".into()),
                                platform: Some("linux-x86_64".into()),
                                ..Default::default()
                            };
                            let manifest = format!("{}  linux-x86_64/fleet-agent", "0".repeat(64));
                            let plan = AgentInstall::from_manifest(&status, &manifest).unwrap();
                            status.installer = Some(plan.clone());
                            ctrl.agent.pending = Some(AgentAction::Install(plan));
                            ctrl.agent.host = Some(status.host.clone());
                            ctrl.agent.status = Some(status);
                        } else if file.starts_with("monitoring") {
                            ctrl.editor.tab = HostsTab::Monitoring;
                            ctrl.daemon.known = true;
                            ctrl.login.enabled = Some(false);
                            ctrl.agent.host = Some(ctrl.selected_host.clone());
                            ctrl.agent.status = Some(fleet_core::cli::AgentStatus {
                                host: ctrl.selected_host.clone(),
                                running: true,
                                installed: true,
                                enabled: true,
                                pid: Some(3016),
                                subscribers: Some(2),
                                installed_version: Some(env!("CARGO_PKG_VERSION").into()),
                                version: Some(env!("CARGO_PKG_VERSION").into()),
                                ..Default::default()
                            });
                            ctrl.daemon.status = Some(Status {
                                pid: 1,
                                version: env!("CARGO_PKG_VERSION").into(),
                                catalog_error: None,
                                workers: ctrl
                                    .hosts
                                    .iter()
                                    .zip([
                                        (480, 38, 126_310, 310_280, 3192),
                                        (1250, 12, 45320, 78965, 860),
                                        (5600, 5, 8492, 15040, 371),
                                    ])
                                    .map(
                                        |(
                                            h,
                                            (age, rpc_requests, rx_bytes, saved_bytes, tx_bytes),
                                        )| WorkerStatus {
                                            agent_version: Some(env!("CARGO_PKG_VERSION").into()),
                                            name: h.name.clone(),
                                            age_ms: Some(age),
                                            connected: true,
                                            updates: 8,
                                            retries: 0,
                                            rpc: true,
                                            rpc_requests,
                                            rx_bytes,
                                            saved_bytes,
                                            tx_bytes,
                                            error: None,
                                            last_try_ms: None,
                                        },
                                    )
                                    .collect(),
                            });
                        } else if file.starts_with("appearance") {
                            ctrl.editor.tab = HostsTab::Appearance;
                        } else if file.starts_with("integrations") {
                            ctrl.editor.tab = HostsTab::Integrations;
                        } else {
                            ctrl.editor.tab = HostsTab::Notifications;
                        }
                        ctrl.notifications.jobs = false;
                        ctrl.notifications.recoveries = false;
                        ctrl.cleanup.audit.ok = true;
                        ctrl.cleanup.audit.stale_containers =
                            vec![fleet_core::StaleContainerFinding {
                                host: ctrl.selected_host.clone(),
                                name: "catalog-cache".into(),
                                id: "c".repeat(64),
                                age_hours: 48.,
                                status: "Up 2 days".into(),
                                ..Default::default()
                            }];
                        if file.contains("queue") {
                            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
                            let demo = |host: &str, priority: &str, ru, en, elapsed| fleet_core::QueueEntry {
                                id: format!("q-{elapsed:016x}"),
                                host: host.into(),
                                project: "catalog".into(),
                                label: fleet_core::L10n::pick(lang, ru, en).into(),
                                priority: priority.into(),
                                status: "waiting".into(),
                                queued_at: now - elapsed,
                                timeout_s: 600,
                            };
                            ctrl.queue = vec![demo("studio","high","Проверка сборки","Build verification", 33u64),demo("auto","normal","Модульные тесты","Unit tests", 76),demo("studio","low","Проверка документации","Documentation checks", 102)];
                            ctrl.dock_tab=crate::controller::DockTab::Queue;
                            if file.starts_with("queue-drafts") {
                                ctrl.queue.truncate(2);
                                ctrl.queue_state.drafts.push(fleet_core::settings::drafts::QueueDraft {
                                    id: "q-1234567890abcdef".into(),
                                    label: fleet_core::L10n::pick(lang, "Сборка сайта", "Website build").into(),
                                    host: "auto".into(),
                                    priority: "normal".into(),
                                    expires_at: now + 420,
                                    groups: vec![],
                                    cwd: String::new(),
                                    sync_local_dir: None,
                                    locks: vec![],
                                    bg: true,
                                    exclusive: false,
                                    capture_changes: false,
                                    prefer_measured: false,
                                    forecast_choice: false,
                                });
                            }
                        }
                        if file.starts_with("parallel-tests") {
                            ctrl.parallel.example(&mut ctrl.hosts);
                            forecast_history(&mut ctrl.hosts[1]);
                        }
                        if file.starts_with("history") {
                            ctrl.show_rerun_example(file.starts_with("history-check"));
                            ctrl.dock_tab=crate::controller::DockTab::History;
                        }
                        if file.starts_with("rex"){
                            ctrl.dock_tab=crate::controller::DockTab::RexTabs;
                            ctrl.hosts[0].rex_blocks=serde_json::from_str(r#"[{"session":"fleet","window":"tests","id":"01","label":"catalog / integration tests"},{"session":"dev","window":"build","id":"02","label":"search / build"}]"#).unwrap();
                        }
                        if file=="idle" || file=="offline" {
                            ctrl.selected_host=ctrl.hosts[2].name.clone();
                            ctrl.log.key=None;
                            ctrl.log.text.clear();
                            if file=="offline" {
                                ctrl.hosts[2].reachable=false;
                                ctrl.hosts[2].state=fleet_core::HostState::Offline;
                            }
                        }
                        if file.starts_with("map-fleet") {
                            // A second set of workers without jobs. Keep the public demo names.
                            let mut more = ctrl.hosts.clone();
                            for (host, name) in more.iter_mut().zip(["atlas", "nova", "pixel"]) {
                                host.name = name.into();
                                host.jobs.clear();
                                host.exclusive_lock = None;
                                host.state = fleet_core::HostState::Idle;
                                host.cpu_pct = Some(4.);
                            }
                            more[2].reachable = false;
                            ctrl.hosts.extend(more);
                        }
                        if file=="remove-worker" {
                            ctrl.editor.tab=HostsTab::List;
                            ctrl.editor.confirm_delete=Some(ctrl.hosts[2].name.clone());
                        }
                        if file=="clean-confirm" {
                            ctrl.cleanup.selected.insert(ctrl.cleanup.audit.stale_containers[0].key());
                            ctrl.cleanup.confirm_delete=true;
                        }
                        ctrl
                    });
                    if file.starts_with("queue-errors") {
                        controller.update(cx, |ctrl, cx| {
                            let text = |ru, en| fleet_core::L10n::pick(lang, ru, en).to_owned();
                            ctrl.queue.truncate(1);
                            ctrl.report_launch_error(
                                Some(("auto".into(), text("Сборка приложения", "App build"))),
                                fleet_core::cli::QueueEnd::Expired.into(),
                                cx,
                            );
                            ctrl.report_launch_error(
                                Some(("studio".into(), text("Проверка каталога", "Catalog check"))),
                                anyhow::Error::msg(text(
                                    "Нет связи с машиной. Проверьте подключение по SSH.",
                                    "Worker offline. Check the SSH connection.",
                                )),
                                cx,
                            );
                            ctrl.toast = None;
                        });
                    }
                    capture(&folder, file, controller, cx).expect("render screenshot");
                }
            }
            cx.quit();
        });
    Ok(())
}

fn capture(
    folder: &Path,
    file: &str,
    ctrl: Entity<FleetController>,
    cx: &mut App,
) -> anyhow::Result<()> {
    let menu = file.starts_with("menu-bar-popover");
    let size = if menu {
        size(px(386.), px(crate::views::MENU_HEIGHT))
    } else {
        size(px(1160.), px(800.))
    };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size, cx))),
        titlebar: None,
        show: false,
        focus: false,
        ..Default::default()
    };
    let path = folder.join(format!("{file}.png"));
    if file.starts_with("design-system") {
        let (handle, _, canvas) = open_canvas(options, cx, move |w, cx| {
            let model = ctrl.read(cx);
            let theme = crate::theme::FleetTheme::resolve(w, model.theme_preference);
            let lang = model.language;
            cx.new(|_| crate::views::catalog::Catalog { theme, lang })
        })?;
        save_canvas(handle, canvas, path, cx)
    } else if menu {
        let (handle, _, canvas) = open_canvas(options, cx, move |w, cx| {
            cx.new(|cx| MenuBarPopoverView::new(ctrl, w, cx))
        })?;
        save_canvas(handle, canvas, path, cx)
    } else {
        let (handle, view, canvas) = open_canvas(options, cx, move |w, cx| {
            cx.new(|cx| MainWindowView::new(ctrl, w, cx))
        })?;
        let forecast_map = file.starts_with("map-forecast");
        let dashboard_map = file.starts_with("map-") && !forecast_map;
        if dashboard_map {
            view.update(cx, |v, _| v.show_map());
        }
        if file.starts_with("run-task") || dashboard_map {
            handle.update(cx, |_, window, cx| {
                view.update(cx, |v, cx| v.fill_example(window, cx))
            })?;
        }
        if file.starts_with("why-worker") || file.starts_with("worker-forecast") || forecast_map {
            handle.update(cx, |_, window, cx| {
                view.update(cx, |v, cx| {
                    v.fill_choice_example(
                        file.starts_with("worker-forecast") || forecast_map,
                        window,
                        cx,
                    );
                    if forecast_map {
                        v.open_forecast_map(window, cx);
                    }
                })
            })?;
        }
        if file.starts_with("task-template") {
            handle.update(cx, |_, window, cx| {
                view.update(cx, |v, cx| {
                    v.fill_template_example(file.starts_with("task-template-edit"), window, cx)
                })
            })?;
        }
        if file.starts_with("priority") {
            handle.update(cx, |_, window, cx| {
                view.update(cx, |v, cx| v.fill_queue_example(window, cx))
            })?;
        }
        if file.starts_with("measured-pick") {
            handle.update(cx, |_, window, cx| {
                view.update(cx, |v, cx| v.fill_measured_example(window, cx))
            })?;
        }
        if comparison_screen(file) {
            handle.update(cx, |_, window, cx| {
                view.update(cx, |v, cx| v.fill_comparison_example(window, cx))
            })?;
        }
        if file.starts_with("rename-worker") {
            handle.update(cx, |_, window, cx| {
                view.update(cx, |v, cx| v.fill_rename_example(window, cx))
            })?;
        }
        if file.starts_with("add-worker") {
            handle.update(cx, |_, window, cx| {
                view.update(cx, |v, cx| {
                    v.fill_worker_example(file.starts_with("add-worker-advanced"), window, cx)
                })
            })?;
        }
        if file.starts_with("main-filtered") {
            handle.update(cx, |_, window, cx| {
                view.update(cx, |v, cx| v.show_filter_example(window, cx))
            })?;
        }
        if file.starts_with("history-filters") {
            view.update(cx, |v, _| v.show_history_filters_example());
        }
        if file.starts_with("main-expanded") || file.starts_with("queue") {
            view.update(cx, |v, _| v.enlarge_log_example());
        }
        save_canvas(handle, canvas, path, cx)
    }
}

/// Two idle Macs with the same current load. Auto prefers the primary Mac,
/// while previous runs favour the newer one. Only studio is running a job.
pub(crate) fn forecast_workers(ctrl: &mut FleetController) {
    ctrl.hosts[0] = fleet_core::HostStatus {
        name: "forge".into(),
        short_name: "M3".into(),
        cpu_model: "Apple M3".into(),
        history: ctrl.hosts[0].history.clone(),
        ..ctrl.hosts[2].clone()
    };
    ctrl.hosts[2].primary = true;
    ctrl.selected_host = ctrl.hosts[2].name.clone();
    ctrl.log.key = None;
    ctrl.log.text.clear();
}

fn history_filters_example(hosts: &mut [fleet_core::HostStatus], lang: Language) {
    let rows = [
        ("Интеграционные тесты", "Integration tests", 106, 1),
        ("Сборка", "Build", 124, 0),
        ("Модульные тесты", "Unit tests", 34, 0),
    ];
    for (index, (ru, en, duration_s, exit_code)) in rows.into_iter().enumerate() {
        hosts[index].history.push(fleet_core::HistoryJob {
            id: format!("demo-filter-{index}"),
            project: "catalog".into(),
            caller: "codex".into(),
            label: fleet_core::L10n::pick(lang, ru, en).into(),
            finished_at: 1_797_751_200 - index as i64 * 300,
            duration_s,
            exit_code,
            failed_stage: (exit_code != 0).then(|| "run".into()),
            ..Default::default()
        });
    }
}

pub(crate) fn forecast_history(host: &mut fleet_core::HostStatus) {
    let active = &mut host.jobs[0];
    active.started_at = Some(1_797_753_600);
    active.cwd = "~/fleet-work/catalog".into();
    for (i, duration_s) in [170, 172, 174, 168, 181].into_iter().enumerate() {
        let finished_at = 1_797_750_600 + i as i64 * 600;
        host.history.push(fleet_core::HistoryJob {
            host: host.name.clone(),
            id: format!("demo-forecast-{i}"),
            project: active.project.clone(),
            branch: active.branch.clone(),
            cwd: Some(active.cwd.clone()),
            cmd: active.cmd.clone(),
            label: active.label.clone(),
            started_at: finished_at - duration_s as i64,
            finished_at,
            duration_s,
            ..Default::default()
        });
    }
}

fn comparison_screen(file: &str) -> bool {
    [
        "statistics-savings",
        "statistics-workers",
        "statistics-submission",
        "launch-delay",
        "forecast-result",
    ]
    .iter()
    .any(|prefix| file.starts_with(prefix))
}

fn operations(c: &mut FleetController, file: &str) {
    use fleet_core::cli::{Diagnostics, UpdatePlan, WorkerUpdate};
    use fleet_core::monitor::daemon::statistics::{
        Agent, Analytics, ForecastAccuracy, Offload, Phase, PickComparison, Project, Report,
        Reservation, SubmissionSamples, Worker, WorkerSubmissions,
    };
    let current = env!("CARGO_PKG_VERSION");
    if file.starts_with("diagnostics") {
        c.editor.tab = HostsTab::Diagnostics;
        c.health.name = c.selected_host.clone();
        c.health.data = Some(Diagnostics {
            host: c.selected_host.clone(),
            ssh: "build@forge".into(),
            ssh_ms: Some(86),
            agent: Some(current.into()),
            agent_running: true,
            daemon: Some(current.into()),
            running_version: Some(current.into()),
            connected: true,
            free_gb: Some(126.4),
            threshold_gb: 20.,
            local_rsync: true,
            remote_rsync: true,
            docker: Some("unavailable".into()),
            can_start_docker: true,
            compatible: Some(true),
            platform: Some("Linux x86_64".into()),
            expected: current.into(),
            ..Default::default()
        });
    } else if file.starts_with("updates") {
        c.editor.tab = HostsTab::Updates;
        c.daemon.known = true;
        c.daemon.status = Some(Status {
            pid: 1,
            version: current.into(),
            catalog_error: None,
            workers: vec![],
        });
        c.updates.auto = true;
        c.updates.detailed = true;
        c.updates.plan = Some(UpdatePlan {
            current: current.into(),
            latest: current.into(),
            scope: "demo".into(),
            available: false,
            agents: c
                .hosts
                .iter()
                .enumerate()
                .map(|(i, h)| WorkerUpdate {
                    name: h.name.clone(),
                    target: format!("build@{}", h.name),
                    installed: Some(if i == 1 { "0.6.0" } else { current }.into()),
                    upgrade: i == 1,
                    running: i != 2,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        });
    } else {
        c.editor.tab = HostsTab::Statistics;
        use crate::controller::comparison::{Mode, State, StatsTab};
        if file.starts_with("worker-performance") {
            c.stats.tab = StatsTab::Performance;
        } else if file.starts_with("statistics-analytics") {
            c.stats.tab = StatsTab::Analytics;
        } else if comparison_screen(file) {
            c.stats.tab = StatsTab::Compare;
            let now = fleet_core::monitor::timestamp();
            for entry in &mut c.history {
                entry.finished_at = now - 60;
            }
            use fleet_core::monitor::daemon::statistics::{JobTiming, SubmitDetails};
            let mut job = Box::new(JobTiming {
                host: "forge".into(),
                job_id: "demo-0".into(),
                duration_s: Some(96),
                exit_code: Some(0),
                select_ms: Some(100),
                wait_ms: Some(2_000),
                sync_ms: Some(3_400),
                submit_ms: Some(200),
                submit_details: Some(SubmitDetails {
                    mode: "agent".into(),
                    prepare_ms: 20,
                    ssh_ms: 180,
                    request_bytes: 864,
                    after_sync_ms: Some(35),
                }),
                pull_ms: Some(800),
                observed_total_ms: Some(102_500),
                ..Default::default()
            });
            let forecast = file.starts_with("forecast-result");
            let show_launch_delay = file.starts_with("launch-delay") || forecast;
            if show_launch_delay {
                use fleet_core::monitor::daemon::statistics::{LaunchDelay, LaunchStage};
                job.wait_ms = Some(0);
                job.submit_ms = Some(4_820);
                job.submit_details = Some(SubmitDetails {
                    mode: "agent".into(),
                    prepare_ms: 20,
                    ssh_ms: 4_800,
                    request_bytes: 864,
                    after_sync_ms: Some(35),
                });
                job.observed_total_ms = Some(105_120);
                job.launch_delay = Some(LaunchDelay {
                    stage: LaunchStage::Ssh,
                    measured_ms: 4_800,
                    median_ms: 600,
                    samples: 5,
                });
            }
            if forecast {
                use fleet_core::monitor::daemon::statistics::{ForecastResult, TimeEstimate};
                job.result = Some("success".into());
                job.setup_s = Some(16);
                let estimate = TimeEstimate {
                    samples: 8,
                    total_ms: 98_000,
                    low_ms: 93_000,
                    high_ms: 102_000,
                    select_ms: 200,
                    wait_ms: 0,
                    sync_ms: Some(3_200),
                    submit_ms: 600,
                    worker_ms: 94_000,
                    setup_ms: Some(15_000),
                };
                job.forecast_result = ForecastResult::compare(estimate, &job);
            }
            c.stats.comparison.state =
                if file.starts_with("statistics-submission") || show_launch_delay {
                    c.stats.comparison.mode = Mode::Single;
                    State::Single { job }
                } else if file.starts_with("statistics-workers") {
                    c.stats.comparison.mode = Mode::Workers;
                    // The second execution is shorter, but its queue and transfers take longer.
                    let mut other = c.history[0].clone();
                    other.host = "studio".into();
                    other.id = "demo-1".into();
                    other.duration_s = 84;
                    c.history.truncate(1);
                    c.history.push(other);
                    State::Pair {
                        a: job,
                        b: Box::new(JobTiming {
                            host: "studio".into(),
                            job_id: "demo-1".into(),
                            duration_s: Some(84),
                            exit_code: Some(0),
                            select_ms: Some(100),
                            wait_ms: Some(18_000),
                            sync_ms: Some(6_000),
                            submit_ms: Some(200),
                            submit_details: Some(SubmitDetails {
                                mode: "script".into(),
                                prepare_ms: 40,
                                ssh_ms: 160,
                                request_bytes: 12_480,
                                after_sync_ms: Some(50),
                            }),
                            pull_ms: Some(1_200),
                            observed_total_ms: Some(109_500),
                            ..Default::default()
                        }),
                    }
                } else {
                    State::Ready {
                        job,
                        local_seconds: 150,
                    }
                };
        }
        c.stats.days = 7;
        let series = |base: f64, phase: f64| {
            (0..28)
                .map(|k| {
                    (k != 10 && k != 11).then(|| {
                        base + (k as f64 * 1.73 + phase).sin() * 13. + (k as f64 * 0.49).sin() * 9.
                    })
                })
                .collect()
        };
        let phase = |count, avg, p95| Phase {
            count,
            avg_ms: Some(avg),
            p95_ms: Some(p95),
        };
        let comparisons = !file.starts_with("statistics-analytics-empty");
        c.stats.report = Some(Report {
            days: 7,
            analytics: Analytics {
                forecast_accuracy: comparisons.then_some(ForecastAccuracy {
                    samples: 50,
                    within_range: 42,
                    median_abs_error_ms: 1_240,
                    large_errors: 3,
                }),
                pick_comparison: comparisons.then_some(PickComparison {
                    samples: 12,
                    auto_faster: 3,
                    recommended_faster: 7,
                    median_delta_ms: 3_400,
                }),
                worker_submissions: [
                    ("forge", 52, 180., Some(240), 14, 4, 4, 1),
                    ("studio", 32, 150., Some(600), 6, 2, 3, 0),
                    ("mini", 8, 220., None, 4, 4, 2, 0),
                ]
                .into_iter()
                .map(
                    |(name, count, median, p95_ms, script, unknown, excluded, missing)| {
                        WorkerSubmissions {
                            name: name.into(),
                            accepted: count + script + unknown + excluded + missing,
                            unconfirmed: if name == "studio" { 2 } else { 0 },
                            excluded,
                            missing,
                            agent: SubmissionSamples {
                                count,
                                median_ms: Some(median),
                                p95_ms,
                            },
                            script: SubmissionSamples {
                                count: script,
                                median_ms: (script >= SubmissionSamples::MIN_MEDIAN_COUNT)
                                    .then_some(1120.),
                                p95_ms: None,
                            },
                            unknown: SubmissionSamples {
                                count: unknown,
                                ..Default::default()
                            },
                        }
                    },
                )
                .collect(),
                completed: 136,
                failed: 3,
                compute_seconds: 15458,
                busy_seconds: 9871,
                joined_requests: 11,
                offload: Some(Offload {
                    jobs: 76,
                    avg_wait_ms: 3160.,
                    avg_sync_ms: 2301.,
                    avg_remote_ms: 119250.,
                }),
                peak_parallel: 5,
                attempts: 140,
                accepted: 136,
                waited: 16,
                timeouts: 1,
                setup_failures: 1,
                capacity_minutes: 8456,
                idle_and_full_minutes: 108,
                agents: [
                    ("codex", 74, 1, 8668, 76),
                    ("claude", 41, 2, 5149, 42),
                    ("omp", 21, 0, 1641, 22),
                ]
                .into_iter()
                .map(|(name, jobs, failed, seconds, attempts)| Agent {
                    name: name.into(),
                    jobs,
                    failed,
                    seconds,
                    attempts,
                    accepted: jobs,
                })
                .collect(),
                pressures: [
                    ("exclusive".into(), 5),
                    ("resource".into(), 8),
                    ("slots_full".into(), 3),
                ]
                .into(),
                pressure_wait_ms: [
                    ("exclusive".into(), 294_100),
                    ("resource".into(), 159_780),
                    ("slots_full".into(), 42_000),
                ]
                .into(),
                reservation_samples: 128,
                reservations: [
                    ("codex", "resource", 32, 3240),
                    ("claude", "exclusive", 9, 1260),
                    ("omp", "resource", 6, 480),
                ]
                .into_iter()
                .map(|(caller, kind, jobs, seconds)| Reservation {
                    caller: caller.into(),
                    kind: kind.into(),
                    jobs,
                    seconds,
                })
                .collect(),
                outcomes: [("accepted".into(), 136), ("no_worker".into(), 4)].into(),
                select: phase(140, 72., 193),
                wait: phase(140, 3542., 21014),
                sync: phase(79, 2373., 5230),
                submit: phase(136, 260., 470),
                setup: phase(44, 23112., 61000),
                remote: phase(136, 113662., 228000),
                pull: phase(96, 795., 3430),
                ..Default::default()
            },
            workers: c
                .hosts
                .iter()
                .zip([
                    (52., 65., 37., 21., 75, 2, 146.),
                    (36., 57., 43., 55., 43, 1, 86.),
                    (23., 31., 52., 71., 18, 0, 45.),
                ])
                .map(
                    |(h, (cpu, ram, disk, idle, jobs, failed, duration))| Worker {
                        name: h.name.clone(),
                        samples: 18126,
                        capacity_minutes: 8432,
                        full_minutes: 289,
                        peak_jobs: 3,
                        cpu: Some(cpu),
                        ram: Some(ram),
                        disk: Some(disk),
                        idle_pct: Some(idle),
                        stream_bytes: 24831000,
                        jobs,
                        failed,
                        avg_seconds: Some(duration),
                        cpu_series: series(cpu, 0.),
                        ram_series: series(ram, 0.8),
                        failures: if failed > 0 {
                            vec![(1, failed)]
                        } else {
                            vec![]
                        },
                    },
                )
                .collect(),
            projects: [
                ("catalog-api", 74, 1, 138.),
                ("studio-web", 41, 2, 96.),
                ("fleet", 21, 0, 61.),
            ]
            .into_iter()
            .map(|(name, jobs, failed, avg_seconds)| Project {
                name: name.into(),
                jobs,
                failed,
                avg_seconds,
            })
            .collect(),
        });
    }
}
