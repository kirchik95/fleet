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

pub fn export(out: PathBuf) -> anyhow::Result<()> {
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
            for (locale, lang) in [("en", Language::En), ("ru", Language::Ru)] {
                let folder = out.join(locale);
                std::fs::create_dir(&folder).expect("create locale directory");
                for (file, theme, modal) in [
                    ("main-dark", ThemePreference::Dark, ActiveModal::None),
                    ("main-light", ThemePreference::Light, ActiveModal::None),
                    ("run-task", ThemePreference::Dark, ActiveModal::RunTask),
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
                        "notifications",
                        ThemePreference::Light,
                        ActiveModal::ManageHosts,
                    ),
                    ("clean-hygiene", ThemePreference::Light, ActiveModal::Clean),
                    ("menu-bar-popover", ThemePreference::Dark, ActiveModal::None),
                ] {
                    let controller = cx.new(|_| {
                        let mut ctrl =
                            FleetController::new(rt.clone(), None, FleetClient::discover());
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
                        ctrl.theme_preference = theme;
                        ctrl.active_modal = modal;
                        ctrl.log.key =
                            Some((ctrl.hosts[0].name.clone(), ctrl.hosts[0].jobs[0].id.clone()));
                        ctrl.log.text = include_str!("screenshots/output.txt").into();
                        if file.starts_with("add-worker") {
                            ctrl.editor.tab = HostsTab::Add;
                            ctrl.editor.setup_agent = true;
                        } else if file.starts_with("install-agent") {
                            ctrl.editor.tab = HostsTab::Monitoring;
                            ctrl.daemon.known = true;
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
                                        },
                                    )
                                    .collect(),
                            });
                        } else {
                            ctrl.editor.tab = HostsTab::Notifications;
                        }
                        ctrl.notifications.enabled = false;
                        ctrl.cleanup.audit.stale_containers =
                            vec![fleet_core::StaleContainerFinding {
                                host: ctrl.selected_host.clone(),
                                name: "catalog-cache".into(),
                                id: "c".repeat(64),
                                age_hours: 48.,
                                status: "Up 2 days".into(),
                                ..Default::default()
                            }];
                        ctrl
                    });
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
    let menu = file == "menu-bar-popover";
    let size = if menu {
        size(px(360.), px(490.))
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
    let handle = if menu {
        gpui_kit::open_window(options, cx, move |w, cx| {
            cx.new(|cx| MenuBarPopoverView::new(ctrl, w, cx))
        })?
        .0
    } else {
        let (handle, view) = gpui_kit::open_window(options, cx, move |w, cx| {
            cx.new(|cx| MainWindowView::new(ctrl, w, cx))
        })?;
        if file == "run-task" {
            handle.update(cx, |_, window, cx| {
                view.update(cx, |v, cx| v.fill_example(window, cx))
            })?;
        }
        if file.starts_with("add-worker") {
            handle.update(cx, |_, window, cx| {
                view.update(cx, |v, cx| v.fill_worker_example(window, cx))
            })?;
        }
        handle
    };
    handle.update(cx, |_, window, cx| -> anyhow::Result<()> {
        window.draw(cx).clear(cx);
        let frame = window.render_to_image()?;
        frame.save(folder.join(format!("{file}.png")))?;
        window.remove_window();
        Ok(())
    })??;
    Ok(())
}
