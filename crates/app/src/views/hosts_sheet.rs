use crate::assets::icons;
use crate::controller::{FleetController, HostsTab};
use crate::theme::{FleetTheme, MONO_FONT, UI_FONT};
use crate::views::render_status_badge;
use fleet_core::{
    HostConfig, HostProbeInfo, HostStatus, L10n, Language, default_capabilities, derive_short_name,
    hosts_config_path,
};
use fleet_macos::open_file_in_editor;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

pub struct AddHostFormState {
    pub ssh_input: Entity<InputState>,
    pub name_input: Entity<InputState>,
    pub short_name_input: Entity<InputState>,
    pub caps_input: Entity<InputState>,
    pub role_input: Entity<InputState>,
    pub rex_input: Entity<InputState>,
    pub os: String,
    pub arch: String,
    pub docker: String,
    pub cpu_model: String,
    pub ram_total_gb: f64,
    pub max_jobs: u32,
    pub primary: bool,
    pub caps_manually_edited: bool,
}

impl AddHostFormState {
    pub fn new(window: &mut Window, cx: &mut App) -> Self {
        let ssh_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("gpu-box / user@192.168.1.50")
                .default_value("")
        });
        let name_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("gpu-box")
                .default_value("")
        });
        let short_name_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("GPU")
                .default_value("")
        });
        let caps_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("linux, x86_64, docker")
                .default_value("linux, x86_64")
        });
        let role_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Heavy builds / tests")
                .default_value("")
        });
        let rex_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Mac mini 4")
                .default_value("")
        });

        Self {
            ssh_input,
            name_input,
            short_name_input,
            caps_input,
            role_input,
            rex_input,
            os: "linux".to_string(),
            arch: "x86_64".to_string(),
            docker: String::new(),
            cpu_model: String::new(),
            ram_total_gb: 0.0,
            max_jobs: 4,
            primary: false,
            caps_manually_edited: false,
        }
    }

    pub fn reset(&mut self, window: &mut Window, cx: &mut App) {
        self.os = "linux".to_string();
        self.arch = "x86_64".to_string();
        self.docker.clear();
        self.cpu_model.clear();
        self.ram_total_gb = 0.0;
        self.max_jobs = 4;
        self.primary = false;
        self.caps_manually_edited = false;

        for input in [
            &self.ssh_input,
            &self.name_input,
            &self.short_name_input,
            &self.role_input,
            &self.rex_input,
        ] {
            input.update(cx, |state, cx| state.set_value("", window, cx));
        }
        self.caps_input
            .update(cx, |state, cx| state.set_value("linux, x86_64", window, cx));
    }

    pub fn select_ssh_alias(&mut self, alias: &str, window: &mut Window, cx: &mut App) {
        let name = derive_name_from_ssh(alias);
        let short = derive_short_name(&name);
        self.ssh_input
            .update(cx, |state, cx| state.set_value(alias.to_string(), window, cx));
        self.name_input
            .update(cx, |state, cx| state.set_value(name, window, cx));
        self.short_name_input
            .update(cx, |state, cx| state.set_value(short, window, cx));
    }

    pub fn apply_probe(&mut self, info: &HostProbeInfo, window: &mut Window, cx: &mut App) {
        self.os = info.os.clone();
        self.arch = info.arch.clone();
        self.docker = info.docker.clone();
        self.cpu_model = info.cpu_model.clone();
        self.ram_total_gb = info.ram_total_gb;
        self.max_jobs = info.suggested_max_jobs;
        self.caps_manually_edited = false;

        let caps_text = info.capabilities.join(", ");
        self.caps_input
            .update(cx, |state, cx| state.set_value(caps_text, window, cx));

        let current_name = self.name_input.read(cx).value().trim().to_string();
        if current_name.is_empty() {
            let ssh = self.ssh_input.read(cx).value().trim().to_string();
            if !ssh.is_empty() {
                let derived = derive_name_from_ssh(&ssh);
                let short = derive_short_name(&derived);
                self.name_input
                    .update(cx, |state, cx| state.set_value(derived, window, cx));
                if self.short_name_input.read(cx).value().trim().is_empty() {
                    self.short_name_input
                        .update(cx, |state, cx| state.set_value(short, window, cx));
                }
            }
        }
    }

    pub fn sync_default_caps(&mut self, window: &mut Window, cx: &mut App) {
        if self.caps_manually_edited {
            return;
        }
        let caps = default_capabilities(&self.os, &self.arch, &self.docker, self.ram_total_gb);
        self.caps_input
            .update(cx, |state, cx| state.set_value(caps.join(", "), window, cx));
    }

    pub fn build_config(&self, cx: &App) -> HostConfig {
        let ssh = self.ssh_input.read(cx).value().trim().to_string();
        let raw_name = self.name_input.read(cx).value().trim().to_string();
        let name = if raw_name.is_empty() && !ssh.is_empty() {
            derive_name_from_ssh(&ssh)
        } else {
            raw_name
        };
        let short_name = self.short_name_input.read(cx).value().trim().to_string();
        let caps: Vec<String> = self
            .caps_input
            .read(cx)
            .value()
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let role = self.role_input.read(cx).value().trim().to_string();
        let rex = self.rex_input.read(cx).value().trim().to_string();
        let is_linux = self.os == "linux";

        HostConfig {
            name,
            short_name,
            primary: self.primary,
            aliases: Vec::new(),
            ssh,
            rex,
            os: self.os.clone(),
            arch: self.arch.clone(),
            cpu_model: self.cpu_model.clone(),
            docker: self.docker.clone(),
            role,
            capabilities: caps,
            protected_containers: Vec::new(),
            protected_services: Vec::new(),
            max_jobs: self.max_jobs.max(1),
            busy_cpu_pct: if is_linux { 700.0 } else { 400.0 },
            min_free_ram_gb: if is_linux { 4.0 } else { 2.5 },
            min_free_disk_gb: 15.0,
            overflow_priority: 0,
            extra: serde_json::Map::new(),
        }
    }
}

fn derive_name_from_ssh(ssh: &str) -> String {
    let trimmed = ssh.trim();
    let host_part = trimmed.rsplit('@').next().unwrap_or(trimmed);
    let host_only = host_part.split(':').next().unwrap_or(host_part);
    host_only
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string()
}

pub fn subscribe_add_host_inputs<V: 'static>(
    form: &AddHostFormState,
    window: &mut Window,
    cx: &mut Context<V>,
    on_caps_edit: fn(&mut V, &mut Context<V>),
    on_submit: fn(&mut V, &mut Window, &mut Context<V>),
) -> Vec<Subscription> {
    let mut subs = Vec::new();
    for input in [
        &form.ssh_input,
        &form.name_input,
        &form.short_name_input,
        &form.role_input,
        &form.rex_input,
    ] {
        subs.push(
            cx.subscribe_in(input, window, move |this, _, event: &InputEvent, window, cx| {
                match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { .. } => on_submit(this, window, cx),
                    _ => {}
                }
            }),
        );
    }
    subs.push(cx.subscribe_in(
        &form.caps_input,
        window,
        move |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::Change => on_caps_edit(this, cx),
            InputEvent::PressEnter { .. } => on_submit(this, window, cx),
            _ => {}
        },
    ));
    subs
}

pub struct HostsSheetCallbacks<V: 'static> {
    pub on_pick_alias: fn(&mut V, String, &mut Window, &mut Context<V>),
    pub on_probe: fn(&mut V, &mut Context<V>),
    pub on_set_os: fn(&mut V, String, &mut Window, &mut Context<V>),
    pub on_set_arch: fn(&mut V, String, &mut Window, &mut Context<V>),
    pub on_set_docker: fn(&mut V, String, &mut Window, &mut Context<V>),
    pub on_adjust_slots: fn(&mut V, i32, &mut Context<V>),
    pub on_toggle_primary: fn(&mut V, &mut Context<V>),
    pub on_submit: fn(&mut V, &mut Window, &mut Context<V>),
}

pub fn render_hosts_sheet<V: 'static>(
    controller: &Entity<FleetController>,
    form: &AddHostFormState,
    theme: &FleetTheme,
    cx: &mut Context<V>,
    cb: HostsSheetCallbacks<V>,
) -> AnyElement {
    let ctrl = controller.read(cx);
    let lang = ctrl.language;
    let tab = ctrl.hosts_modal_tab;
    let configs = ctrl.host_configs.clone();
    let live_hosts = ctrl.hosts.clone();
    let ssh_aliases = ctrl.ssh_aliases.clone();
    let confirm_delete = ctrl.hosts_confirm_delete.clone();
    let probing = ctrl.host_probing;
    let probe_result = ctrl.host_probe_result.clone();
    let form_error = ctrl.hosts_form_error.clone();

    let cfg_path = hosts_config_path();
    let cfg_display = compact_home_path(&cfg_path.display().to_string());

    let ctrl_backdrop = controller.clone();
    let ctrl_close = controller.clone();
    let ctrl_tab_list = controller.clone();
    let ctrl_tab_add = controller.clone();
    let ctrl_footer_cancel = controller.clone();
    let ctrl_footer_add_tab = controller.clone();

    let on_submit = cb.on_submit;

    div()
        .id("hosts-modal-backdrop")
        .absolute()
        .inset_0()
        .bg(theme.backdrop)
        .flex()
        .items_center()
        .justify_center()
        .on_click(move |_, _, cx| {
            ctrl_backdrop.update(cx, |c, cx| c.close_modal(cx));
        })
        .child(
            div()
                .id("hosts-modal-card")
                .w(px(660.0))
                .max_h(px(680.0))
                .rounded(px(12.0))
                .bg(theme.surface)
                .border_1()
                .border_color(theme.border_strong)
                .overflow_hidden()
                .flex()
                .flex_col()
                .font_family(UI_FONT)
                .text_color(theme.text)
                .on_click(|_, _, cx| {
                    cx.stop_propagation();
                })
                // Header
                .child(
                    div()
                        .px(px(22.0))
                        .py(px(16.0))
                        .bg(theme.surface_subtle)
                        .border_b_1()
                        .border_color(theme.border)
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .text_size(px(16.0))
                                        .font_weight(FontWeight::BOLD)
                                        .line_height(px(20.0))
                                        .child(L10n::pick(
                                            lang,
                                            "Управление машинами",
                                            "Manage Machines",
                                        )),
                                )
                                .child(
                                    div()
                                        .font_family(MONO_FONT)
                                        .text_size(px(11.0))
                                        .text_color(theme.text_muted)
                                        .child(cfg_display),
                                ),
                        )
                        .child(
                            div()
                                .id("hosts-close-btn")
                                .size(px(26.0))
                                .rounded(px(6.0))
                                .bg(theme.surface)
                                .border_1()
                                .border_color(theme.border)
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.surface_hover))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    svg()
                                        .path(icons::CLOSE)
                                        .size(px(10.0))
                                        .text_color(theme.text_secondary),
                                )
                                .on_click(move |_, _, cx| {
                                    ctrl_close.update(cx, |c, cx| c.close_modal(cx));
                                }),
                        ),
                )
                // Tabs strip
                .child(
                    div()
                        .px(px(22.0))
                        .py(px(10.0))
                        .bg(theme.surface)
                        .border_b_1()
                        .border_color(theme.border)
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(render_modal_tab(
                            "hosts-tab-list",
                            match lang {
                                Language::Ru => format!("Список · {}", configs.len()),
                                Language::En => format!("Machines · {}", configs.len()),
                            },
                            tab == HostsTab::List,
                            theme,
                            move |_, _, cx| {
                                ctrl_tab_list
                                    .update(cx, |c, cx| c.set_hosts_modal_tab(HostsTab::List, cx));
                            },
                        ))
                        .child(render_modal_tab(
                            "hosts-tab-add",
                            L10n::pick(lang, "+ Добавить машину", "+ Add Machine").to_string(),
                            tab == HostsTab::Add,
                            theme,
                            move |_, _, cx| {
                                ctrl_tab_add
                                    .update(cx, |c, cx| c.set_hosts_modal_tab(HostsTab::Add, cx));
                            },
                        )),
                )
                // Scrollable body
                .child(
                    div()
                        .id("hosts-modal-body")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px(px(22.0))
                        .py(px(16.0))
                        .flex()
                        .flex_col()
                        .gap(px(12.0))
                        .when_some(form_error, |el, err| {
                            el.child(
                                div()
                                    .px(px(12.0))
                                    .py(px(9.0))
                                    .rounded(px(8.0))
                                    .bg(theme.orange.bg)
                                    .border_1()
                                    .border_color(theme.orange.border)
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.0))
                                    .text_color(theme.orange.fg)
                                    .child(err),
                            )
                        })
                        .child(match tab {
                            HostsTab::List => render_hosts_list_tab(
                                controller,
                                &configs,
                                &live_hosts,
                                confirm_delete.as_deref(),
                                lang,
                                theme,
                            )
                            .into_any_element(),
                            HostsTab::Add => render_add_host_tab(
                                form,
                                &ssh_aliases,
                                probing,
                                probe_result.as_ref(),
                                lang,
                                theme,
                                cx,
                                cb,
                            )
                            .into_any_element(),
                        }),
                )
                // Footer
                .child(
                    div()
                        .px(px(22.0))
                        .py(px(14.0))
                        .bg(theme.surface_subtle)
                        .border_t_1()
                        .border_color(theme.border)
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .id("hosts-open-file-btn")
                                .px(px(12.0))
                                .py(px(7.0))
                                .rounded(px(7.0))
                                .bg(theme.surface)
                                .border_1()
                                .border_color(theme.border)
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.surface_hover))
                                .font_family(MONO_FONT)
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.text_secondary)
                                .child(L10n::pick(lang, "Открыть hosts.json", "Open hosts.json"))
                                .on_click(move |_, _, _| {
                                    open_file_in_editor(&cfg_path);
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .id("hosts-cancel-btn")
                                        .px(px(14.0))
                                        .py(px(7.0))
                                        .rounded(px(7.0))
                                        .bg(theme.surface)
                                        .border_1()
                                        .border_color(theme.border)
                                        .cursor_pointer()
                                        .hover(|s| s.bg(theme.surface_hover))
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.text_secondary)
                                        .child(if tab == HostsTab::List {
                                            L10n::pick(lang, "Закрыть", "Close")
                                        } else {
                                            L10n::pick(lang, "Отмена", "Cancel")
                                        })
                                        .on_click(move |_, _, cx| {
                                            ctrl_footer_cancel.update(cx, |c, cx| c.close_modal(cx));
                                        }),
                                )
                                .child(if tab == HostsTab::List {
                                    div()
                                        .id("hosts-footer-go-add-btn")
                                        .px(px(14.0))
                                        .py(px(7.0))
                                        .rounded(px(7.0))
                                        .bg(theme.primary_btn_bg)
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.primary_btn_fg)
                                        .child(
                                            svg()
                                                .path(icons::PLUS)
                                                .size(px(11.0))
                                                .text_color(theme.primary_btn_fg),
                                        )
                                        .child(L10n::pick(
                                            lang,
                                            "Добавить машину",
                                            "Add Machine",
                                        ))
                                        .on_click(move |_, _, cx| {
                                            ctrl_footer_add_tab.update(cx, |c, cx| {
                                                c.set_hosts_modal_tab(HostsTab::Add, cx)
                                            });
                                        })
                                } else {
                                    div()
                                        .id("hosts-submit-add-btn")
                                        .px(px(16.0))
                                        .py(px(7.0))
                                        .rounded(px(7.0))
                                        .bg(theme.cta_bg)
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.cta_fg)
                                        .child(L10n::pick(
                                            lang,
                                            "Добавить машину",
                                            "Add Machine",
                                        ))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            on_submit(this, window, cx);
                                        }))
                                }),
                        ),
                ),
        )
        .into_any_element()
}

fn render_hosts_list_tab(
    controller: &Entity<FleetController>,
    configs: &[HostConfig],
    live_hosts: &[HostStatus],
    confirm_delete: Option<&str>,
    lang: Language,
    theme: &FleetTheme,
) -> Div {
    let can_remove = configs.len() > 1;

    div()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .when(configs.is_empty(), |el| {
            el.child(
                div()
                    .p(px(16.0))
                    .rounded(px(8.0))
                    .bg(theme.surface_card)
                    .border_1()
                    .border_color(theme.border)
                    .text_size(px(12.0))
                    .text_color(theme.text_muted)
                    .child(L10n::pick(
                        lang,
                        "В hosts.json пока нет машин. Перейдите на вкладку «+ Добавить машину».",
                        "No machines in hosts.json yet. Switch to “+ Add Machine”.",
                    )),
            )
        })
        .children(configs.iter().enumerate().map(|(idx, cfg)| {
            let live = live_hosts
                .iter()
                .find(|h| h.name.eq_ignore_ascii_case(&cfg.name));
            let active_jobs = live.map(|h| h.jobs.len()).unwrap_or(0);
            let is_confirming = confirm_delete == Some(cfg.name.as_str());
            let is_linux = cfg.os.eq_ignore_ascii_case("linux");
            let icon_path = if is_linux {
                icons::PC_TOWER
            } else {
                icons::MAC_MINI_IDLE
            };

            let mut meta_parts = vec![format!("ssh: {}", cfg.ssh)];
            let hw = [cfg.os.as_str(), cfg.arch.as_str()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            if !hw.is_empty() {
                meta_parts.push(hw);
            }
            meta_parts.push(match lang {
                Language::Ru => format!("{} слот.", cfg.max_jobs.max(1)),
                Language::En => format!("{} slots", cfg.max_jobs.max(1)),
            });
            if !cfg.docker.is_empty() {
                meta_parts.push(cfg.docker.clone());
            }
            if !cfg.rex.is_empty() {
                meta_parts.push(format!("rex: {}", cfg.rex));
            }
            let meta_line = meta_parts.join(" · ");

            let ctrl_remove = controller.clone();
            let ctrl_cancel = controller.clone();
            let name_remove = cfg.name.clone();

            div()
                .id(("hosts-list-row", idx))
                .px(px(12.0))
                .py(px(10.0))
                .rounded(px(9.0))
                .bg(theme.surface_card)
                .border_1()
                .border_color(if is_confirming {
                    theme.orange.fg
                } else {
                    theme.border
                })
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            div()
                                .size(px(28.0))
                                .rounded(px(7.0))
                                .bg(theme.icon_box_bg)
                                .border_1()
                                .border_color(theme.icon_box_border)
                                .flex()
                                .items_center()
                                .justify_center()
                                .flex_shrink_0()
                                .child(
                                    svg()
                                        .path(icon_path)
                                        .size(px(15.0))
                                        .text_color(theme.icon_neutral),
                                ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(3.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .font_family(MONO_FONT)
                                                .text_size(px(13.0))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(theme.text)
                                                .child(cfg.name.clone()),
                                        )
                                        .when(!cfg.short_name.is_empty(), |el| {
                                            el.child(
                                                div()
                                                    .px(px(5.0))
                                                    .py(px(1.0))
                                                    .rounded(px(4.0))
                                                    .bg(theme.surface)
                                                    .border_1()
                                                    .border_color(theme.border)
                                                    .font_family(MONO_FONT)
                                                    .text_size(px(9.5))
                                                    .text_color(theme.text_muted)
                                                    .child(cfg.short_name.clone()),
                                            )
                                        })
                                        .when(cfg.primary, |el| {
                                            el.child(
                                                div()
                                                    .px(px(5.0))
                                                    .py(px(1.0))
                                                    .rounded(px(4.0))
                                                    .bg(theme.blue.bg)
                                                    .border_1()
                                                    .border_color(theme.blue.border)
                                                    .font_family(MONO_FONT)
                                                    .text_size(px(9.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme.blue.fg)
                                                    .child("PRIMARY"),
                                            )
                                        })
                                        .when_some(live, |el, h| {
                                            el.child(render_status_badge(h.state, false, theme))
                                        })
                                        .when(active_jobs > 0, |el| {
                                            el.child(
                                                div()
                                                    .px(px(6.0))
                                                    .py(px(1.0))
                                                    .rounded(px(4.0))
                                                    .bg(theme.amber.bg)
                                                    .border_1()
                                                    .border_color(theme.amber.border)
                                                    .font_family(MONO_FONT)
                                                    .text_size(px(9.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme.amber.fg)
                                                    .child(match lang {
                                                        Language::Ru => {
                                                            format!("активных: {active_jobs}")
                                                        }
                                                        Language::En => {
                                                            format!("{active_jobs} active")
                                                        }
                                                    }),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .font_family(MONO_FONT)
                                        .text_size(px(10.5))
                                        .text_color(theme.text_secondary)
                                        .child(meta_line),
                                )
                                .when(!cfg.role.is_empty(), |el| {
                                    el.child(
                                        div()
                                            .truncate()
                                            .text_size(px(11.0))
                                            .text_color(theme.text_muted)
                                            .child(cfg.role.clone()),
                                    )
                                }),
                        ),
                )
                .child(if !can_remove {
                    div()
                        .flex_shrink_0()
                        .px(px(9.0))
                        .py(px(5.0))
                        .rounded(px(6.0))
                        .bg(theme.surface)
                        .border_1()
                        .border_color(theme.border)
                        .font_family(MONO_FONT)
                        .text_size(px(10.5))
                        .text_color(theme.text_muted)
                        .child(L10n::pick(lang, "Последняя", "Last host"))
                        .into_any_element()
                } else if is_confirming {
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .id(("host-cancel-del", idx))
                                .px(px(9.0))
                                .py(px(5.0))
                                .rounded(px(6.0))
                                .bg(theme.surface)
                                .border_1()
                                .border_color(theme.border_strong)
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.surface_hover))
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.text_secondary)
                                .child(L10n::pick(lang, "Отмена", "Cancel"))
                                .on_click(move |_, _, cx| {
                                    ctrl_cancel.update(cx, |c, cx| c.cancel_remove_host(cx));
                                }),
                        )
                        .child(
                            div()
                                .id(("host-confirm-del", idx))
                                .px(px(10.0))
                                .py(px(5.0))
                                .rounded(px(6.0))
                                .bg(rgb(0xC92A2A))
                                .cursor_pointer()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(0xFFFFFF))
                                .child(L10n::pick(lang, "Подтвердить", "Confirm"))
                                .on_click(move |_, _, cx| {
                                    ctrl_remove.update(cx, |c, cx| {
                                        c.request_remove_host(name_remove.clone(), cx)
                                    });
                                }),
                        )
                        .into_any_element()
                } else {
                    div()
                        .id(("host-del-btn", idx))
                        .flex_shrink_0()
                        .px(px(10.0))
                        .py(px(5.0))
                        .rounded(px(6.0))
                        .bg(theme.surface)
                        .border_1()
                        .border_color(theme.border)
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.orange.bg).border_color(theme.orange.border))
                        .text_size(px(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.orange.fg)
                        .child(L10n::pick(lang, "Удалить", "Remove"))
                        .on_click(move |_, _, cx| {
                            ctrl_remove.update(cx, |c, cx| {
                                c.request_remove_host(name_remove.clone(), cx)
                            });
                        })
                        .into_any_element()
                })
        }))
        .child(
            div()
                .px(px(2.0))
                .pt(px(2.0))
                .text_size(px(11.0))
                .text_color(theme.text_muted)
                .child(L10n::pick(
                    lang,
                    "Удаление убирает запись из hosts.json. Активные задачи и файлы на самой машине не затрагиваются.",
                    "Removing deletes the entry from hosts.json. Running jobs and files on the remote machine are not touched.",
                )),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_add_host_tab<V: 'static>(
    form: &AddHostFormState,
    ssh_aliases: &[String],
    probing: bool,
    probe_result: Option<&Result<HostProbeInfo, String>>,
    lang: Language,
    theme: &FleetTheme,
    cx: &mut Context<V>,
    cb: HostsSheetCallbacks<V>,
) -> Div {
    let on_pick_alias = cb.on_pick_alias;
    let on_probe = cb.on_probe;
    let on_set_os = cb.on_set_os;
    let on_set_arch = cb.on_set_arch;
    let on_set_docker = cb.on_set_docker;
    let on_adjust_slots = cb.on_adjust_slots;
    let on_toggle_primary = cb.on_toggle_primary;

    let current_ssh = form.ssh_input.read(cx).value().trim().to_string();

    div()
        .flex()
        .flex_col()
        .gap(px(13.0))
        // Quick-pick aliases from ~/.ssh/config
        .when(!ssh_aliases.is_empty(), |el| {
            el.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(10.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_muted)
                            .child(L10n::pick(
                                lang,
                                "НАЙДЕНО В ~/.SSH/CONFIG (КЛИК ЗАПОЛНИТ ПОЛЯ)",
                                "FROM ~/.SSH/CONFIG (CLICK TO FILL)",
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(6.0))
                            .children(ssh_aliases.iter().take(12).enumerate().map(
                                |(idx, alias)| {
                                    let selected = current_ssh.eq_ignore_ascii_case(alias);
                                    let alias_click = alias.clone();
                                    div()
                                        .id(("ssh-alias-chip", idx))
                                        .px(px(9.0))
                                        .py(px(4.0))
                                        .rounded(px(6.0))
                                        .bg(if selected {
                                            theme.orange.bg
                                        } else {
                                            theme.surface_card
                                        })
                                        .border_1()
                                        .border_color(if selected {
                                            theme.orange.fg
                                        } else {
                                            theme.border
                                        })
                                        .cursor_pointer()
                                        .hover(|s| s.bg(theme.surface_hover))
                                        .font_family(MONO_FONT)
                                        .text_size(px(11.0))
                                        .font_weight(if selected {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::MEDIUM
                                        })
                                        .text_color(if selected {
                                            theme.text
                                        } else {
                                            theme.text_secondary
                                        })
                                        .child(alias.clone())
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            on_pick_alias(this, alias_click.clone(), window, cx);
                                        }))
                                },
                            )),
                    ),
            )
        })
        // Row 1: SSH target + Probe button
        .child(
            div()
                .flex()
                .items_end()
                .gap(px(10.0))
                .child(render_input_field(
                    L10n::pick(
                        lang,
                        "SSH (АЛИАС ИЗ ~/.SSH/CONFIG ИЛИ USER@HOST)",
                        "SSH (ALIAS FROM ~/.SSH/CONFIG OR USER@HOST)",
                    ),
                    &form.ssh_input,
                    theme,
                ))
                .child(
                    div()
                        .id("hosts-probe-btn")
                        .h(px(36.0))
                        .px(px(13.0))
                        .rounded(px(7.0))
                        .bg(theme.surface_card)
                        .border_1()
                        .border_color(theme.border_strong)
                        .cursor(if probing {
                            CursorStyle::Arrow
                        } else {
                            CursorStyle::PointingHand
                        })
                        .hover(|s| s.bg(theme.surface_hover))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            svg()
                                .path(icons::REFRESH)
                                .size(px(12.0))
                                .text_color(if probing {
                                    theme.orange.fg
                                } else {
                                    theme.text_secondary
                                }),
                        )
                        .child(
                            div()
                                .font_family(MONO_FONT)
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.text)
                                .child(if probing {
                                    L10n::pick(lang, "Проверка…", "Probing…")
                                } else {
                                    L10n::pick(lang, "Проверить SSH", "Probe SSH")
                                }),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !probing {
                                on_probe(this, cx);
                            }
                        })),
                ),
        )
        // Probe feedback banner
        .when_some(probe_result, |el, res| match res {
            Ok(info) => {
                let docker_str = if info.docker.is_empty() {
                    L10n::pick(lang, "без Docker", "no Docker")
                } else {
                    info.docker.as_str()
                };
                let rsync_str = if info.has_rsync {
                    "rsync ✓"
                } else {
                    L10n::pick(lang, "rsync не найден", "rsync missing")
                };
                let summary = format!(
                    "✓ {} {} · {} ({}c) · {:.0}G RAM · {} · {}",
                    info.os,
                    info.arch,
                    info.cpu_model,
                    info.cores,
                    info.ram_total_gb,
                    docker_str,
                    rsync_str,
                );
                el.child(
                    div()
                        .px(px(11.0))
                        .py(px(8.0))
                        .rounded(px(7.0))
                        .bg(theme.green.bg)
                        .border_1()
                        .border_color(theme.green.border)
                        .font_family(MONO_FONT)
                        .text_size(px(11.0))
                        .text_color(theme.green.fg)
                        .child(summary),
                )
            }
            Err(err) => el.child(
                div()
                    .px(px(11.0))
                    .py(px(8.0))
                    .rounded(px(7.0))
                    .bg(theme.amber.bg)
                    .border_1()
                    .border_color(theme.amber.border)
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(11.0))
                            .text_color(theme.amber.fg)
                            .child(err.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.text_secondary)
                            .child(L10n::pick(
                                lang,
                                "Для автопроверки нужен вход по SSH-ключу без пароля. Машину можно добавить и вручную.",
                                "Passwordless SSH key auth is needed for probing. You can still add the machine manually.",
                            )),
                    ),
            ),
        })
        // Row 2: Name + Short name + Slots stepper
        .child(
            div()
                .flex()
                .items_end()
                .gap(px(10.0))
                .child(render_input_field(
                    L10n::pick(lang, "ИМЯ В FLEET", "HOST NAME"),
                    &form.name_input,
                    theme,
                ))
                .child(
                    div().w(px(104.0)).flex_shrink_0().child(render_input_field(
                        L10n::pick(lang, "КОРОТКОЕ", "SHORT"),
                        &form.short_name_input,
                        theme,
                    )),
                )
                .child(
                    div()
                        .w(px(116.0))
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .gap(px(5.0))
                        .child(
                            div()
                                .font_family(MONO_FONT)
                                .text_size(px(10.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.text_muted)
                                .child(L10n::pick(lang, "СЛОТЫ", "SLOTS")),
                        )
                        .child(
                            div()
                                .h(px(36.0))
                                .px(px(6.0))
                                .rounded(px(7.0))
                                .bg(theme.surface_code)
                                .border_1()
                                .border_color(theme.border)
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .id("host-slots-dec")
                                        .size(px(24.0))
                                        .rounded(px(5.0))
                                        .bg(theme.surface)
                                        .border_1()
                                        .border_color(theme.border)
                                        .cursor_pointer()
                                        .hover(|s| s.bg(theme.surface_hover))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .font_family(MONO_FONT)
                                        .text_size(px(13.0))
                                        .text_color(theme.text)
                                        .child("−")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            on_adjust_slots(this, -1, cx);
                                        })),
                                )
                                .child(
                                    div()
                                        .font_family(MONO_FONT)
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.text)
                                        .child(form.max_jobs.to_string()),
                                )
                                .child(
                                    div()
                                        .id("host-slots-inc")
                                        .size(px(24.0))
                                        .rounded(px(5.0))
                                        .bg(theme.surface)
                                        .border_1()
                                        .border_color(theme.border)
                                        .cursor_pointer()
                                        .hover(|s| s.bg(theme.surface_hover))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .font_family(MONO_FONT)
                                        .text_size(px(13.0))
                                        .text_color(theme.text)
                                        .child("+")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            on_adjust_slots(this, 1, cx);
                                        })),
                                ),
                        ),
                ),
        )
        // Row 3: OS + Arch + Docker segmented selectors
        .child(
            div()
                .flex()
                .gap(px(12.0))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(5.0))
                        .child(
                            div()
                                .font_family(MONO_FONT)
                                .text_size(px(10.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.text_muted)
                                .child(L10n::pick(lang, "ОС", "OS")),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(5.0))
                                .child(render_choice_chip(
                                    "host-os-linux",
                                    "Linux",
                                    form.os == "linux",
                                    theme,
                                    cx.listener(move |this, _, window, cx| {
                                        on_set_os(this, "linux".to_string(), window, cx);
                                    }),
                                ))
                                .child(render_choice_chip(
                                    "host-os-macos",
                                    "macOS",
                                    form.os == "macos",
                                    theme,
                                    cx.listener(move |this, _, window, cx| {
                                        on_set_os(this, "macos".to_string(), window, cx);
                                    }),
                                )),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(5.0))
                        .child(
                            div()
                                .font_family(MONO_FONT)
                                .text_size(px(10.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.text_muted)
                                .child(L10n::pick(lang, "АРХ.", "ARCH")),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(5.0))
                                .child(render_choice_chip(
                                    "host-arch-x86",
                                    "x86_64",
                                    form.arch == "x86_64",
                                    theme,
                                    cx.listener(move |this, _, window, cx| {
                                        on_set_arch(this, "x86_64".to_string(), window, cx);
                                    }),
                                ))
                                .child(render_choice_chip(
                                    "host-arch-arm",
                                    "arm64",
                                    form.arch == "arm64",
                                    theme,
                                    cx.listener(move |this, _, window, cx| {
                                        on_set_arch(this, "arm64".to_string(), window, cx);
                                    }),
                                )),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(5.0))
                        .child(
                            div()
                                .font_family(MONO_FONT)
                                .text_size(px(10.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.text_muted)
                                .child("DOCKER"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(5.0))
                                .child(render_choice_chip(
                                    "host-docker-none",
                                    L10n::pick(lang, "Нет", "None"),
                                    form.docker.is_empty(),
                                    theme,
                                    cx.listener(move |this, _, window, cx| {
                                        on_set_docker(this, String::new(), window, cx);
                                    }),
                                ))
                                .child(render_choice_chip(
                                    "host-docker-native",
                                    "Native",
                                    form.docker == "native",
                                    theme,
                                    cx.listener(move |this, _, window, cx| {
                                        on_set_docker(this, "native".to_string(), window, cx);
                                    }),
                                ))
                                .child(render_choice_chip(
                                    "host-docker-colima",
                                    "Colima",
                                    form.docker.starts_with("colima"),
                                    theme,
                                    cx.listener(move |this, _, window, cx| {
                                        on_set_docker(this, "colima".to_string(), window, cx);
                                    }),
                                ))
                                .child(render_choice_chip(
                                    "host-docker-desktop",
                                    "Desktop",
                                    form.docker == "docker-desktop",
                                    theme,
                                    cx.listener(move |this, _, window, cx| {
                                        on_set_docker(
                                            this,
                                            "docker-desktop".to_string(),
                                            window,
                                            cx,
                                        );
                                    }),
                                )),
                        ),
                ),
        )
        // Row 4: Capabilities
        .child(render_input_field(
            L10n::pick(
                lang,
                "ВОЗМОЖНОСТИ (CAPABILITIES, ЧЕРЕЗ ЗАПЯТУЮ)",
                "CAPABILITIES (COMMA-SEPARATED)",
            ),
            &form.caps_input,
            theme,
        ))
        // Row 5: Role + Rex (optional)
        .child(
            div()
                .flex()
                .gap(px(10.0))
                .child(render_input_field(
                    L10n::pick(lang, "РОЛЬ (НЕОБЯЗАТЕЛЬНО)", "ROLE (OPTIONAL)"),
                    &form.role_input,
                    theme,
                ))
                .child(
                    div().w(px(200.0)).flex_shrink_0().child(render_input_field(
                        L10n::pick(lang, "REX (НЕОБЯЗАТЕЛЬНО)", "REX HOST (OPTIONAL)"),
                        &form.rex_input,
                        theme,
                    )),
                ),
        )
        // Row 6: Primary toggle
        .child(render_toggle_row(
            "host-toggle-primary",
            L10n::pick(lang, "Основной воркер (primary)", "Primary worker (primary)"),
            L10n::pick(
                lang,
                "Предпочитать по умолчанию для --host auto (сбросит флаг у других машин)",
                "Prefer by default for --host auto (clears primary flag on other hosts)",
            ),
            form.primary,
            theme,
            cx.listener(move |this, _, _, cx| on_toggle_primary(this, cx)),
        ))
}

fn compact_home_path(path: &str) -> String {
    if let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
        && let Some(rest) = path.strip_prefix(&home)
    {
        return format!("~{rest}");
    }
    path.to_string()
}

fn render_modal_tab(
    id: &'static str,
    label: String,
    active: bool,
    theme: &FleetTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(12.0))
        .py(px(6.0))
        .rounded(px(7.0))
        .bg(if active {
            theme.surface_selected
        } else {
            theme.surface_card
        })
        .border_1()
        .border_color(if active {
            theme.border_strong
        } else {
            theme.border
        })
        .cursor_pointer()
        .hover(|s| if active { s } else { s.bg(theme.surface_hover) })
        .font_family(MONO_FONT)
        .text_size(px(11.0))
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .text_color(if active {
            theme.text
        } else {
            theme.text_secondary
        })
        .child(label)
        .on_click(on_click)
}

fn render_choice_chip(
    id: &'static str,
    label: &str,
    selected: bool,
    theme: &FleetTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(30.0))
        .px(px(9.0))
        .rounded(px(6.0))
        .bg(if selected {
            theme.orange.bg
        } else {
            theme.surface_card
        })
        .border_1()
        .border_color(if selected {
            theme.orange.fg
        } else {
            theme.border
        })
        .cursor_pointer()
        .hover(|s| if selected { s } else { s.bg(theme.surface_hover) })
        .flex()
        .items_center()
        .justify_center()
        .font_family(MONO_FONT)
        .text_size(px(11.0))
        .font_weight(if selected {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .text_color(if selected {
            theme.text
        } else {
            theme.text_secondary
        })
        .child(label.to_string())
        .on_click(on_click)
}

fn render_input_field(label: &str, state: &Entity<InputState>, theme: &FleetTheme) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(5.0))
        .child(
            div()
                .font_family(MONO_FONT)
                .text_size(px(10.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text_muted)
                .child(label.to_string()),
        )
        .child(
            div()
                .h(px(36.0))
                .w_full()
                .px(px(10.0))
                .rounded(px(7.0))
                .bg(theme.surface_code)
                .border_1()
                .border_color(theme.border)
                .flex()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_family(MONO_FONT)
                        .child(
                            Input::new(state)
                                .appearance(false)
                                .px_0()
                                .py_0()
                                .text_size(px(12.0))
                                .line_height(px(16.0)),
                        ),
                ),
        )
}

fn render_toggle_row(
    id: &'static str,
    title: &str,
    subtitle: &str,
    checked: bool,
    theme: &FleetTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(12.0))
        .py(px(9.0))
        .rounded(px(8.0))
        .bg(theme.surface_card)
        .border_1()
        .border_color(theme.border)
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .on_click(on_click)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.text)
                        .child(title.to_string()),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.text_muted)
                        .child(subtitle.to_string()),
                ),
        )
        .child(
            div()
                .w(px(34.0))
                .h(px(19.0))
                .p(px(2.0))
                .rounded_full()
                .bg(if checked {
                    theme.green.fg
                } else {
                    theme.track_bg
                })
                .flex()
                .items_center()
                .justify_end()
                .when(!checked, |el| el.justify_start())
                .flex_shrink_0()
                .child(div().size(px(15.0)).rounded_full().bg(rgb(0xFFFFFF))),
        )
}
