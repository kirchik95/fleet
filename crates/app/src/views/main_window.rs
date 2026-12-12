use crate::actions::{
    CloseModal, CycleTheme, OpenCleanSheet, OpenHostsSheet, OpenRunTaskSheet, RefreshNow,
    ToggleAutoRefresh, ToggleLanguage,
};
use crate::assets::icons;
use crate::controller::{ActiveModal, AppEvent, DockTab, FleetController, HostsTab};
use crate::theme::{FleetTheme, MONO_FONT, UI_FONT};
use crate::views::clean_sheet::render_clean_sheet;
use crate::views::hosts_sheet::{
    AddHostFormState, HostsSheetCallbacks, render_hosts_sheet, subscribe_add_host_inputs,
};
use crate::views::run_task_sheet::{
    RunTaskCallbacks, RunTaskFormState, render_run_task_sheet, subscribe_run_task_inputs,
};
use crate::views::{render_host_icon_box, render_status_badge};
use fleet_core::{
    HostStatus, L10n, Language, compact_cmd, format_duration, format_duration_compact,
};
use fleet_macos::{copy_to_clipboard, open_rex_for_host, open_ssh_in_terminal};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

pub struct MainWindowView {
    controller: Entity<FleetController>,
    focus_handle: FocusHandle,
    run_form: RunTaskFormState,
    add_host_form: AddHostFormState,
    _subscriptions: Vec<Subscription>,
}

impl MainWindowView {
    pub fn new(
        controller: Entity<FleetController>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let run_form = RunTaskFormState::new(window, cx);
        let add_host_form = AddHostFormState::new(window, cx);
        let mut subscriptions = Vec::new();
        subscriptions.push(cx.observe(&controller, |_, _, cx| cx.notify()));

        subscriptions.extend(subscribe_run_task_inputs(
            &run_form,
            window,
            cx,
            Self::submit_run_form,
        ));
        subscriptions.extend(subscribe_add_host_inputs(
            &add_host_form,
            window,
            cx,
            Self::on_host_caps_edited,
            Self::submit_add_host_form,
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
                AppEvent::ThemeChanged | AppEvent::LanguageChanged => {
                    let pref = this.controller.read(cx).theme_preference;
                    FleetTheme::resolve(window, pref).sync_kit_theme(cx);
                    cx.notify();
                }
                AppEvent::ModalOpened(ActiveModal::RunTask) => {
                    this.run_form.target_host =
                        this.controller.read(cx).run_task_default_host.clone();
                    cx.notify();
                }
                AppEvent::ModalOpened(ActiveModal::ManageHosts) => {
                    this.add_host_form.reset(window, cx);
                    cx.notify();
                }
                AppEvent::HostProbeFinished(info) => {
                    this.add_host_form.apply_probe(info, window, cx);
                    cx.notify();
                }
                _ => {}
            },
        ));

        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        let init_pref = controller.read(cx).theme_preference;
        FleetTheme::resolve(window, init_pref).sync_kit_theme(cx);

        Self {
            controller,
            focus_handle,
            run_form,
            add_host_form,
            _subscriptions: subscriptions,
        }
    }

    fn submit_run_form(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let req = self.run_form.build_request(cx);
        self.controller
            .update(cx, |ctrl, cx| ctrl.submit_run_task(req, cx));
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

    fn render_titlebar(&self, theme: &FleetTheme, cx: &Context<Self>) -> Div {
        let ctrl = self.controller.read(cx);
        let lang = ctrl.language;
        let (online, total) = ctrl.online_count();
        let probe_s = format!("{:.2}s", ctrl.probe_ms as f64 / 1000.0);
        let hygiene = ctrl.total_hygiene_issues();
        let auto_on = ctrl.auto_refresh;
        let is_polling = ctrl.is_polling;
        let theme_label = L10n::theme_label(lang, ctrl.theme_preference);

        let ctrl_lang = self.controller.clone();
        let ctrl_refresh = self.controller.clone();
        let ctrl_clean = self.controller.clone();
        let ctrl_run = self.controller.clone();
        let ctrl_theme = self.controller.clone();

        div()
            .h(px(48.0))
            .w_full()
            .flex_shrink_0()
            .bg(theme.chrome_bg)
            .border_b_1()
            .border_color(theme.border)
            .pl(px(82.0))
            .pr(px(14.0))
            .window_control_area(WindowControlArea::Drag)
            .flex()
            .items_center()
            .justify_between()
            // Left: separator + brand + online pill
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(div().w(px(1.0)).h(px(18.0)).bg(theme.border_strong))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                svg()
                                    .path(if theme.is_dark {
                                        icons::BRAND_DARK
                                    } else {
                                        icons::BRAND_LIGHT
                                    })
                                    .size(px(16.0)),
                            )
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(theme.text)
                                    .child("FLEET"),
                            ),
                    )
                    .child(
                        div()
                            .px(px(9.0))
                            .py(px(4.0))
                            .rounded(px(6.0))
                            .bg(theme.surface)
                            .border_1()
                            .border_color(theme.border)
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .size(px(7.0))
                                    .rounded_full()
                                    .bg(if online > 0 {
                                        theme.green.fg
                                    } else {
                                        theme.orange.fg
                                    }),
                            )
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.text)
                                    .child(L10n::online_count(lang, online, total)),
                            )
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .child(format!("· {probe_s}")),
                            ),
                    ),
            )
            // Right: language toggle + theme toggle + auto refresh + Clean + Run Task
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("titlebar-lang-btn")
                            .h(px(28.0))
                            .px(px(9.0))
                            .rounded(px(7.0))
                            .bg(theme.surface)
                            .border_1()
                            .border_color(theme.border)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.surface_hover))
                            .flex()
                            .items_center()
                            .justify_center()
                            .font_family(MONO_FONT)
                            .text_size(px(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_secondary)
                            .child(lang.badge())
                            .on_click(move |_, _, cx| {
                                ctrl_lang.update(cx, |c, cx| c.toggle_language(cx));
                            }),
                    )
                    .child(
                        div()
                            .id("titlebar-theme-btn")
                            .h(px(28.0))
                            .px(px(9.0))
                            .rounded(px(7.0))
                            .bg(theme.surface)
                            .border_1()
                            .border_color(theme.border)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.surface_hover))
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .child(
                                svg()
                                    .path(if theme.is_dark {
                                        icons::THEME_MOON
                                    } else {
                                        icons::THEME_SUN
                                    })
                                    .size(px(12.0))
                                    .text_color(theme.text_secondary),
                            )
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.0))
                                    .text_color(theme.text_secondary)
                                    .child(theme_label),
                            )
                            .on_click(move |_, _, cx| {
                                ctrl_theme.update(cx, |c, cx| c.cycle_theme(cx));
                            }),
                    )
                    .child(
                        div()
                            .id("titlebar-refresh-btn")
                            .h(px(28.0))
                            .px(px(10.0))
                            .rounded(px(7.0))
                            .bg(theme.surface)
                            .border_1()
                            .border_color(theme.border)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.surface_hover))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                svg()
                                    .path(icons::REFRESH)
                                    .size(px(12.0))
                                    .text_color(if is_polling {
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
                                    .text_color(theme.text_secondary)
                                    .child(if !auto_on {
                                        L10n::pick(lang, "Пауза", "Paused")
                                    } else if is_polling {
                                        L10n::pick(lang, "Опрос…", "Sync…")
                                    } else {
                                        L10n::pick(lang, "Авто 3с", "Auto 3s")
                                    }),
                            )
                            .on_click(move |ev, _, cx| {
                                if ev.modifiers().shift {
                                    ctrl_refresh.update(cx, |c, cx| c.toggle_auto_refresh(cx));
                                } else {
                                    ctrl_refresh.update(cx, |c, cx| c.refresh_status(cx));
                                }
                            }),
                    )
                    .child(
                        div()
                            .id("titlebar-clean-btn")
                            .h(px(28.0))
                            .px(px(10.0))
                            .rounded(px(7.0))
                            .bg(theme.surface)
                            .border_1()
                            .border_color(theme.border)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.surface_hover))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.text)
                                    .child(L10n::pick(lang, "Очистка", "Clean")),
                            )
                            .when(hygiene > 0, |el| {
                                el.child(
                                    div()
                                        .min_w(px(18.0))
                                        .h(px(18.0))
                                        .px(px(5.0))
                                        .rounded_full()
                                        .bg(theme.amber.bg)
                                        .border_1()
                                        .border_color(theme.amber.border)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .font_family(MONO_FONT)
                                        .text_size(px(10.0))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(theme.amber.fg)
                                        .child(hygiene.to_string()),
                                )
                            })
                            .on_click(move |_, _, cx| {
                                ctrl_clean.update(cx, |c, cx| c.open_clean_modal(cx));
                            }),
                    )
                    .child(
                        div()
                            .id("titlebar-run-btn")
                            .h(px(28.0))
                            .px(px(12.0))
                            .rounded(px(7.0))
                            .bg(theme.primary_btn_bg)
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                svg()
                                    .path(icons::PLUS)
                                    .size(px(11.0))
                                    .text_color(theme.primary_btn_fg),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.primary_btn_fg)
                                    .child(L10n::pick(lang, "Запуск", "Run Task")),
                            )
                            .on_click(move |_, _, cx| {
                                ctrl_run.update(cx, |c, cx| c.open_run_task_modal(None, cx));
                            }),
                    ),
            )
    }

    fn render_sidebar(&self, theme: &FleetTheme, cx: &Context<Self>) -> Div {
        let ctrl = self.controller.read(cx);
        let lang = ctrl.language;
        let hosts = &ctrl.hosts;
        let selected_name = ctrl.selected_host.as_str();
        let stale_n = ctrl.total_stale_containers();
        let mutagen_n = ctrl.total_mutagen_issues();
        let issues_n = ctrl.total_hygiene_issues();
        let ctrl_hygiene = self.controller.clone();
        let ctrl_manage_hosts = self.controller.clone();
        let ctrl_add_host = self.controller.clone();

        div()
            .w(px(276.0))
            .h_full()
            .flex_shrink_0()
            .bg(theme.sidebar_bg)
            .border_r_1()
            .border_color(theme.border)
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            // Header
            .child(
                div()
                    .px(px(2.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(10.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_muted)
                            .child(match lang {
                                Language::Ru => format!("МАШИНЫ · {}", hosts.len()),
                                Language::En => format!("MACHINES · {}", hosts.len()),
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .id("sidebar-manage-hosts-btn")
                                    .h(px(22.0))
                                    .px(px(7.0))
                                    .rounded(px(5.0))
                                    .bg(theme.surface_card)
                                    .border_1()
                                    .border_color(theme.border)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.surface_hover))
                                    .flex()
                                    .items_center()
                                    .font_family(MONO_FONT)
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.text_secondary)
                                    .child(L10n::pick(lang, "Настроить", "Manage"))
                                    .on_click(move |_, _, cx| {
                                        ctrl_manage_hosts.update(cx, |c, cx| {
                                            c.open_hosts_modal(HostsTab::List, cx)
                                        });
                                    }),
                            )
                            .child(
                                div()
                                    .id("sidebar-add-host-btn")
                                    .size(px(22.0))
                                    .rounded(px(5.0))
                                    .bg(theme.surface_card)
                                    .border_1()
                                    .border_color(theme.border)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.surface_hover))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        svg()
                                            .path(icons::PLUS)
                                            .size(px(10.5))
                                            .text_color(theme.text_secondary),
                                    )
                                    .on_click(move |_, _, cx| {
                                        ctrl_add_host.update(cx, |c, cx| {
                                            c.open_hosts_modal(HostsTab::Add, cx)
                                        });
                                    }),
                            ),
                    ),
            )
            // Host cards list
            .child(
                div()
                    .id("sidebar-hosts-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .children(hosts.iter().enumerate().map(|(idx, h)| {
                        self.render_host_card(idx, h, h.name == selected_name, lang, theme)
                    })),
            )
            // Hygiene summary card at bottom
            .child(
                div()
                    .id("sidebar-hygiene-card")
                    .p(px(11.0))
                    .rounded(px(10.0))
                    .bg(theme.surface_card)
                    .border_1()
                    .border_color(theme.border)
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.surface_hover))
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .on_click(move |_, _, cx| {
                        ctrl_hygiene.update(cx, |c, cx| c.open_clean_modal(cx));
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text_muted)
                                    .child(L10n::pick(lang, "ГИГИЕНА", "HYGIENE")),
                            )
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if issues_n > 0 {
                                        theme.amber.fg
                                    } else {
                                        theme.green.fg
                                    })
                                    .child(L10n::issues_count(lang, issues_n)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_secondary)
                                    .child(L10n::pick(
                                        lang,
                                        "Старый Docker (>24ч)",
                                        "Stale Docker (>24h)",
                                    )),
                            )
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child(stale_n.to_string()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_secondary)
                                    .child(L10n::pick(
                                        lang,
                                        "Конфликты Mutagen",
                                        "Mutagen conflicts",
                                    )),
                            )
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if mutagen_n > 0 {
                                        theme.amber.fg
                                    } else {
                                        theme.text
                                    })
                                    .child(mutagen_n.to_string()),
                            ),
                    ),
            )
    }

    fn render_host_card(
        &self,
        idx: usize,
        h: &HostStatus,
        selected: bool,
        lang: Language,
        theme: &FleetTheme,
    ) -> Stateful<Div> {
        let pal = theme.palette_for_state(h.state);
        let cpu_pct = h.display_cpu_pct();
        let cpu_ratio = (cpu_pct.min(100) as f32) / 100.0;
        let tight_disk = h.is_disk_tight();

        let ctrl_click = self.controller.clone();
        let host_name = h.name.clone();

        let mut card = div()
            .id(("host-card", idx))
            .relative()
            .overflow_hidden()
            .rounded(px(10.0))
            .bg(if selected {
                theme.surface_selected
            } else {
                theme.surface_card
            })
            .border_1()
            .border_color(if selected {
                theme.border_strong
            } else {
                theme.border
            })
            .py(px(if selected { 11.0 } else { 10.0 }))
            .px(px(12.0))
            .cursor_pointer()
            .hover(|s| {
                if selected {
                    s
                } else {
                    s.bg(theme.surface_hover)
                }
            })
            .flex()
            .flex_col()
            .gap(px(if selected { 7.0 } else { 6.0 }))
            .on_click(move |_, _, cx| {
                ctrl_click.update(cx, |c, cx| c.select_host(host_name.clone(), cx));
            });

        if selected {
            card = card.child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .bottom_0()
                    .w(px(3.0))
                    .bg(pal.fg),
            );
        }

        // Row 1: Icon + Hostname + Status Badge
        let row1 = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(render_host_icon_box(h, 24.0, 14.0, theme))
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(13.0))
                            .font_weight(if selected {
                                FontWeight::BOLD
                            } else {
                                FontWeight::SEMIBOLD
                            })
                            .text_color(theme.text)
                            .child(h.name.clone()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .when(
                        h.reachable && h.state != fleet_core::HostState::Exclusive,
                        |el| {
                            el.child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.text_muted)
                                    .child(h.slots_label()),
                            )
                        },
                    )
                    .child(render_status_badge(h.state, false, theme)),
            );

        // Row 2: CPU Meter (CPU XX% + load X.XX + 4px matching bar)
        let row2 = div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(11.0))
                            .font_weight(if selected {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(theme.text)
                            .child(if h.reachable {
                                format!("CPU {cpu_pct}%")
                            } else {
                                "CPU —".to_string()
                            }),
                    )
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(10.0))
                            .text_color(theme.text_muted)
                            .child(if h.reachable {
                                format!("load {:.2}", h.load1())
                            } else {
                                L10n::pick(lang, "офлайн", "offline").to_string()
                            }),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .h(px(4.0))
                    .rounded_full()
                    .bg(if selected {
                        theme.track_bg
                    } else {
                        theme.track_subtle
                    })
                    .overflow_hidden()
                    .child(div().h_full().w(relative(cpu_ratio)).bg(pal.bar)),
            );

        // Row 3: RAM + SSD free
        let row3 = div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .font_family(MONO_FONT)
                    .text_size(px(10.5))
                    .text_color(theme.text_secondary)
                    .child(if h.reachable {
                        format!("RAM {:.1}/{:.0}G", h.ram_used_gb, h.ram_total_gb)
                    } else {
                        "RAM —".to_string()
                    }),
            )
            .child(
                div()
                    .font_family(MONO_FONT)
                    .text_size(px(10.5))
                    .font_weight(if tight_disk {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if tight_disk {
                        theme.amber.fg
                    } else {
                        theme.text_secondary
                    })
                    .child(if h.reachable {
                        L10n::ssd_free_short(lang, h.disk_free_gb)
                    } else {
                        "SSD —".to_string()
                    }),
            );

        // Row 4: Active job or idle subtitle
        let row4 = if let Some(job) = h.jobs.first() {
            let caller = if job.caller.is_empty() {
                "user"
            } else {
                job.caller.as_str()
            };
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(MONO_FONT)
                        .text_size(px(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.text)
                        .child(format!("{caller} · {}", job.label)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .font_family(MONO_FONT)
                        .text_size(px(10.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.fg)
                        .child(format_duration_compact(job.elapsed_s)),
                )
                .into_any_element()
        } else if let Some(proc) = h.active_procs.first() {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(MONO_FONT)
                        .text_size(px(11.0))
                        .text_color(theme.text_secondary)
                        .child(format!("proc · {}", proc.comm)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .font_family(MONO_FONT)
                        .text_size(px(10.0))
                        .text_color(pal.fg)
                        .child(format!("{:.0}%", proc.pcpu)),
                )
                .into_any_element()
        } else {
            let sub = if h.reachable {
                L10n::idle_subtitle(lang, &h.docker_mode)
            } else {
                h.error
                    .clone()
                    .unwrap_or_else(|| L10n::pick(lang, "Недоступен", "Unreachable").to_string())
            };
            div()
                .text_size(px(11.0))
                .text_color(theme.text_muted)
                .child(sub)
                .into_any_element()
        };

        card.child(row1).child(row2).child(row3).child(row4)
    }

    fn render_detail_pane(&self, theme: &FleetTheme, cx: &Context<Self>) -> Div {
        let ctrl = self.controller.read(cx);
        let lang = ctrl.language;
        let Some(host) = ctrl.selected_host_data().cloned() else {
            let has_error = ctrl.last_error.is_some();
            let ctrl_empty_add = self.controller.clone();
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
                .when(has_error, |el| {
                    el.child(
                        div()
                            .id("empty-add-host-btn")
                            .px(px(13.0))
                            .py(px(7.0))
                            .rounded(px(7.0))
                            .bg(theme.primary_btn_bg)
                            .cursor_pointer()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.primary_btn_fg)
                            .child(L10n::pick(lang, "+ Добавить машину", "+ Add Machine"))
                            .on_click(move |_, _, cx| {
                                ctrl_empty_add
                                    .update(cx, |c, cx| c.open_hosts_modal(HostsTab::Add, cx));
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
            .child(self.render_host_header(&host, lang, theme))
            .child(self.render_active_job_section(&host, lang, theme))
            .child(self.render_processes_docker_section(&host, lang, theme, cx))
            .child(self.render_bottom_dock(&host, lang, theme, cx))
    }

    fn render_host_header(&self, host: &HostStatus, lang: Language, theme: &FleetTheme) -> Div {
        let pal = theme.palette_for_state(host.state);
        let rex_name = host.rex.clone();
        let ssh_for_rex = host.ssh.clone();
        let ssh_for_term = host.ssh.clone();

        let cpu_pct = host.display_cpu_pct();
        let peak_core = host.peak_core_pct();
        let cpu_bar_w = (cpu_pct.min(100) as f32) / 100.0;
        let ram_bar_w = (host.ram_used_pct() / 100.0).clamp(0.0, 1.0);
        let disk_bar_w = (host.disk_used_pct.min(100) as f32) / 100.0;
        let disk_total = host.effective_disk_total_gb();
        let tight_disk = host.is_disk_tight();

        div()
            .px(px(24.0))
            .py(px(18.0))
            .border_b_1()
            .border_color(theme.border)
            .flex()
            .flex_col()
            .gap(px(16.0))
            // Title Row
            .child(
                div()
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
                            .child(render_host_icon_box(host, 28.0, 16.0, theme))
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(19.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(theme.text)
                                    .child(host.name.clone()),
                            )
                            .child(render_status_badge(host.state, true, theme))
                            .when(host.reachable, |el| {
                                el.child(
                                    div()
                                        .px(px(7.0))
                                        .py(px(2.5))
                                        .rounded(px(5.0))
                                        .bg(theme.surface_card)
                                        .border_1()
                                        .border_color(theme.border)
                                        .flex_shrink_0()
                                        .font_family(MONO_FONT)
                                        .text_size(px(10.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.text_secondary)
                                        .child(format!(
                                            "{} {}",
                                            L10n::pick(lang, "слоты", "slots"),
                                            host.slots_label()
                                        )),
                                )
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.5))
                                    .text_color(theme.text_muted)
                                    .child(host.metadata_line()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .flex_shrink_0()
                            .child(
                                div()
                                    .id("detail-open-rex")
                                    .px(px(11.0))
                                    .py(px(5.0))
                                    .rounded(px(6.0))
                                    .bg(theme.surface_card)
                                    .border_1()
                                    .border_color(theme.border)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.surface_hover))
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.text)
                                    .child(L10n::pick(lang, "Открыть Rex", "Open Rex"))
                                    .on_click(move |_, _, _| {
                                        open_rex_for_host(rex_name.as_deref(), &ssh_for_rex);
                                    }),
                            )
                            .child(
                                div()
                                    .id("detail-open-ssh")
                                    .px(px(11.0))
                                    .py(px(5.0))
                                    .rounded(px(6.0))
                                    .bg(theme.surface_card)
                                    .border_1()
                                    .border_color(theme.border)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.surface_hover))
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.text)
                                    .child("SSH")
                                    .on_click(move |_, _, _| {
                                        open_ssh_in_terminal(&ssh_for_term);
                                    }),
                            ),
                    ),
            )
            // 3-Column Telemetry Strip
            .child(
                div()
                    .flex()
                    .items_stretch()
                    .gap(px(18.0))
                    // Col 1: CPU / LOAD
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .font_family(MONO_FONT)
                                            .text_size(px(10.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.text_muted)
                                            .child("CPU / LOAD"),
                                    )
                                    .child(
                                        div()
                                            .font_family(MONO_FONT)
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(if cpu_pct >= 65 {
                                                theme.orange.fg
                                            } else {
                                                theme.text_secondary
                                            })
                                            .child(L10n::cpu_detail_summary(
                                                lang, cpu_pct, peak_core,
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .gap(px(5.0))
                                    .child(
                                        div()
                                            .font_family(MONO_FONT)
                                            .text_size(px(21.0))
                                            .font_weight(FontWeight::BOLD)
                                            .line_height(px(24.0))
                                            .text_color(theme.text)
                                            .child(format!("{:.2}", host.load1())),
                                    )
                                    .child(
                                        div()
                                            .font_family(MONO_FONT)
                                            .text_size(px(11.5))
                                            .text_color(theme.text_muted)
                                            .child(format!("/ {}c", host.cores)),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(px(4.0))
                                    .rounded_full()
                                    .bg(theme.track_bg)
                                    .overflow_hidden()
                                    .child(div().h_full().w(relative(cpu_bar_w)).bg(pal.bar)),
                            ),
                    )
                    // Col 2: MEMORY
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .pl(px(18.0))
                            .border_l_1()
                            .border_color(theme.border_row)
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .font_family(MONO_FONT)
                                            .text_size(px(10.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.text_muted)
                                            .child(L10n::pick(lang, "ПАМЯТЬ", "MEMORY")),
                                    )
                                    .child(
                                        div()
                                            .font_family(MONO_FONT)
                                            .text_size(px(10.5))
                                            .text_color(theme.text_secondary)
                                            .child(L10n::mem_free(lang, host.ram_avail_gb)),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .gap(px(5.0))
                                    .child(
                                        div()
                                            .font_family(MONO_FONT)
                                            .text_size(px(21.0))
                                            .font_weight(FontWeight::BOLD)
                                            .line_height(px(24.0))
                                            .text_color(theme.text)
                                            .child(format!("{:.1}", host.ram_used_gb)),
                                    )
                                    .child(
                                        div()
                                            .font_family(MONO_FONT)
                                            .text_size(px(11.5))
                                            .text_color(theme.text_muted)
                                            .child(format!("/ {:.0} GB", host.ram_total_gb)),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(px(4.0))
                                    .rounded_full()
                                    .bg(theme.track_bg)
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .h_full()
                                            .w(relative(ram_bar_w))
                                            .bg(theme.text),
                                    ),
                            ),
                    )
                    // Col 3: DISK /
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .pl(px(18.0))
                            .border_l_1()
                            .border_color(theme.border_row)
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .font_family(MONO_FONT)
                                            .text_size(px(10.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.text_muted)
                                            .child(L10n::pick(lang, "ДИСК /", "DISK /")),
                                    )
                                    .child(
                                        div()
                                            .font_family(MONO_FONT)
                                            .text_size(px(10.5))
                                            .font_weight(if tight_disk {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::NORMAL
                                            })
                                            .text_color(if tight_disk {
                                                theme.amber.fg
                                            } else {
                                                theme.text_secondary
                                            })
                                            .child(L10n::disk_used_pct(lang, host.disk_used_pct)),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .gap(px(5.0))
                                    .child(
                                        div()
                                            .font_family(MONO_FONT)
                                            .text_size(px(21.0))
                                            .font_weight(FontWeight::BOLD)
                                            .line_height(px(24.0))
                                            .text_color(if tight_disk {
                                                theme.amber.fg
                                            } else {
                                                theme.text
                                            })
                                            .child(format!("{:.0}", host.disk_free_gb)),
                                    )
                                    .child(
                                        div()
                                            .font_family(MONO_FONT)
                                            .text_size(px(11.5))
                                            .text_color(theme.text_muted)
                                            .child(L10n::disk_total_free_suffix(lang, disk_total)),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(px(4.0))
                                    .rounded_full()
                                    .bg(theme.track_bg)
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .h_full()
                                            .w(relative(disk_bar_w))
                                            .bg(if tight_disk {
                                                theme.amber.bar
                                            } else {
                                                theme.neutral.bar
                                            }),
                                    ),
                            ),
                    ),
            )
    }

    fn render_active_job_section(
        &self,
        host: &HostStatus,
        lang: Language,
        theme: &FleetTheme,
    ) -> Div {
        let Some(job) = host.jobs.first() else {
            let ctrl_run = self.controller.clone();
            let host_name = host.name.clone();
            return div()
                .px(px(24.0))
                .py(px(12.0))
                .bg(theme.active_job_bg)
                .border_b_1()
                .border_color(theme.border)
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .w(px(3.0))
                                .h(px(14.0))
                                .rounded_full()
                                .bg(theme.green.fg),
                        )
                        .child(
                            div()
                                .font_family(MONO_FONT)
                                .text_size(px(10.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.green.fg)
                                .child(L10n::pick(
                                    lang,
                                    "НЕТ АКТИВНОЙ ЗАДАЧИ",
                                    "NO ACTIVE FLEET JOB",
                                )),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(theme.text_muted)
                                .child(L10n::pick(
                                    lang,
                                    "— машина готова принимать задачи через fleet run",
                                    "— ready to accept jobs via fleet run",
                                )),
                        ),
                )
                .child(
                    div()
                        .id("idle-quick-run")
                        .px(px(10.0))
                        .py(px(5.0))
                        .rounded(px(6.0))
                        .bg(theme.surface)
                        .border_1()
                        .border_color(theme.border)
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.surface_hover))
                        .font_family(MONO_FONT)
                        .text_size(px(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.text)
                        .child(match lang {
                            Language::Ru => format!("+ Запустить на {}", host.name),
                            Language::En => format!("+ Run on {}", host.name),
                        })
                        .on_click(move |_, _, cx| {
                            ctrl_run.update(cx, |c, cx| {
                                c.open_run_task_modal(Some(host_name.clone()), cx)
                            });
                        }),
                );
        };

        let is_excl = job.exclusive;
        let caller = if job.caller.is_empty() {
            "user"
        } else {
            job.caller.as_str()
        };
        let title = if job.project.is_empty() {
            job.label.clone()
        } else {
            format!("{} / {}", job.project, job.label)
        };
        let cmd_text = compact_cmd(&job.cmd);
        let cmd_copy = cmd_text.clone();
        let ctrl_copy = self.controller.clone();
        let ctrl_kill = self.controller.clone();
        let host_kill = host.name.clone();
        let id_kill = job.id.clone();
        let rex_name = host.rex.clone();
        let ssh_name = host.ssh.clone();

        div()
            .px(px(24.0))
            .py(px(14.0))
            .bg(theme.active_job_bg)
            .border_b_1()
            .border_color(theme.border)
            .flex()
            .flex_col()
            .gap(px(10.0))
            // Header row
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .w(px(3.0))
                                    .h(px(12.0))
                                    .rounded_full()
                                    .bg(if is_excl {
                                        theme.orange.fg
                                    } else {
                                        theme.blue.fg
                                    }),
                            )
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(if is_excl {
                                        theme.orange.fg
                                    } else {
                                        theme.blue.fg
                                    })
                                    .child(if is_excl {
                                        L10n::pick(
                                            lang,
                                            "АКТИВНАЯ ЗАДАЧА · БЛОКИРОВКА",
                                            "ACTIVE FLEET JOB · LOCKED",
                                        )
                                    } else {
                                        L10n::pick(lang, "АКТИВНАЯ ЗАДАЧА", "ACTIVE FLEET JOB")
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child(format_duration(job.elapsed_s)),
                    ),
            )
            // Job title + actions
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .px(px(7.0))
                                            .py(px(2.0))
                                            .rounded(px(5.0))
                                            .bg(if theme.is_dark {
                                                theme.icon_box_bg
                                            } else {
                                                theme.text
                                            })
                                            .font_family(MONO_FONT)
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(if theme.is_dark {
                                                theme.text
                                            } else {
                                                theme.surface
                                            })
                                            .child(caller.to_string()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(15.0))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(theme.text)
                                            .child(title),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.0))
                                    .when(!job.branch.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .font_family(MONO_FONT)
                                                .text_size(px(11.0))
                                                .text_color(theme.blue.fg)
                                                .child(job.branch.clone()),
                                        )
                                    })
                                    .child(
                                        div()
                                            .font_family(MONO_FONT)
                                            .text_size(px(11.0))
                                            .text_color(theme.text_muted)
                                            .child(format!("id {}", job.id)),
                                    )
                                    .when_some(job.pid, |el, pid| {
                                        el.child(
                                            div()
                                                .font_family(MONO_FONT)
                                                .text_size(px(11.0))
                                                .text_color(theme.text_muted)
                                                .child(format!("· pid {pid}")),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .flex_shrink_0()
                            .child(
                                div()
                                    .id("active-job-rex-btn")
                                    .px(px(11.0))
                                    .py(px(6.0))
                                    .rounded(px(6.0))
                                    .bg(theme.surface)
                                    .border_1()
                                    .border_color(theme.border)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.surface_hover))
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.text)
                                    .child(L10n::pick(lang, "Вкладка Rex", "Rex Tab"))
                                    .on_click(move |_, _, _| {
                                        open_rex_for_host(rex_name.as_deref(), &ssh_name);
                                    }),
                            )
                            .child(
                                div()
                                    .id("active-job-kill-btn")
                                    .px(px(11.0))
                                    .py(px(6.0))
                                    .rounded(px(6.0))
                                    .bg(theme.orange.bg)
                                    .border_1()
                                    .border_color(theme.orange.border)
                                    .cursor_pointer()
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.orange.fg)
                                    .child(L10n::pick(lang, "Стоп", "Kill"))
                                    .on_click(move |_, _, cx| {
                                        ctrl_kill.update(cx, |c, cx| {
                                            c.kill_job(host_kill.clone(), id_kill.clone(), cx)
                                        });
                                    }),
                            ),
                    ),
            )
            // Command box (clickable to copy)
            .child(
                div()
                    .id("active-job-cmd-box")
                    .px(px(11.0))
                    .py(px(7.0))
                    .rounded(px(7.0))
                    .bg(theme.surface_code)
                    .border_1()
                    .border_color(theme.border)
                    .cursor_pointer()
                    .truncate()
                    .font_family(MONO_FONT)
                    .text_size(px(11.0))
                    .text_color(theme.text_secondary)
                    .child(cmd_text)
                    .on_click(move |_, _, cx| {
                        copy_to_clipboard(&cmd_copy);
                        ctrl_copy.update(cx, |c, cx| {
                            let msg = L10n::pick(
                                c.language,
                                "Команда скопирована в буфер",
                                "Command copied to clipboard",
                            );
                            c.set_toast(msg, false, cx)
                        });
                    }),
            )
    }

    fn render_processes_docker_section(
        &self,
        host: &HostStatus,
        lang: Language,
        theme: &FleetTheme,
        cx: &Context<Self>,
    ) -> Div {
        let ctrl = self.controller.read(cx);
        let show_prot = ctrl.show_protected_containers;
        let temp = host.temp_containers();
        let prot = host.protected_containers();
        let stale = &host.stale_containers;
        let procs = &host.active_procs;

        let ctrl_toggle_prot = self.controller.clone();
        let ctrl_clean = self.controller.clone();

        let header_label = L10n::processes_docker_header(lang, host.containers.len(), stale.len());

        let mut rows: Vec<AnyElement> = Vec::new();

        // Active workload processes
        for p in procs.iter().take(4) {
            let mem_gb = (p.pmem / 100.0) * host.ram_total_gb;
            rows.push(
                div()
                    .py(px(7.0))
                    .border_b_1()
                    .border_color(theme.border_row)
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(render_row_tag("PROC", theme.orange))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(MONO_FONT)
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text)
                            .child(format!("{} — {}", p.comm, p.args)),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family(MONO_FONT)
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.orange.fg)
                            .child(format!("{:.1}% · {:.1}G", p.pcpu, mem_gb)),
                    )
                    .child(
                        div()
                            .w(px(62.0))
                            .flex_shrink_0()
                            .text_right()
                            .font_family(MONO_FONT)
                            .text_size(px(10.5))
                            .text_color(theme.text_muted)
                            .child(format!("pid {}", p.pid)),
                    )
                    .into_any_element(),
            );
        }

        // Active temporary Docker containers
        for (idx, c) in temp.iter().take(6).enumerate() {
            let ctrl_stop = self.controller.clone();
            let ssh = host.ssh.clone();
            let cname = c.name.clone();
            rows.push(
                div()
                    .py(px(7.0))
                    .border_b_1()
                    .border_color(theme.border_row)
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(render_row_tag("TEMP", theme.blue))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(MONO_FONT)
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text)
                            .child(c.name.clone()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family(MONO_FONT)
                            .text_size(px(11.0))
                            .text_color(theme.text_muted)
                            .child(c.status.clone()),
                    )
                    .child(
                        div()
                            .id(("stop-temp-container", idx))
                            .w(px(64.0))
                            .flex_shrink_0()
                            .text_right()
                            .cursor_pointer()
                            .font_family(MONO_FONT)
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text)
                            .hover(|s| s.text_color(theme.orange.fg))
                            .child(L10n::pick(lang, "Стоп", "Stop"))
                            .on_click(move |_, _, cx| {
                                ctrl_stop.update(cx, |ctrl, cx| {
                                    ctrl.stop_containers_on_host(
                                        ssh.clone(),
                                        vec![cname.clone()],
                                        cx,
                                    )
                                });
                            }),
                    )
                    .into_any_element(),
            );
        }

        // Stale containers summary row
        if !stale.is_empty() {
            let shown_names: Vec<&str> = stale.iter().take(3).map(|c| c.name.as_str()).collect();
            let extra = stale.len().saturating_sub(3);
            let label = if extra > 0 {
                format!("{} (+{extra})", shown_names.join(" · "))
            } else {
                shown_names.join(" · ")
            };
            rows.push(
                div()
                    .py(px(7.0))
                    .border_b_1()
                    .border_color(theme.border_row)
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(render_row_tag("STALE", theme.amber))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(MONO_FONT)
                            .text_size(px(11.5))
                            .text_color(theme.text_secondary)
                            .child(label),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family(MONO_FONT)
                            .text_size(px(11.0))
                            .text_color(theme.amber.fg)
                            .child(match lang {
                                Language::Ru => format!("{} старых", stale.len()),
                                Language::En => format!("{} stale", stale.len()),
                            }),
                    )
                    .child(
                        div()
                            .id("stale-clean-link")
                            .w(px(64.0))
                            .flex_shrink_0()
                            .text_right()
                            .cursor_pointer()
                            .font_family(MONO_FONT)
                            .text_size(px(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.amber.fg)
                            .child(L10n::pick(lang, "Очистить…", "Clean…"))
                            .on_click(move |_, _, cx| {
                                ctrl_clean.update(cx, |c, cx| c.open_clean_modal(cx));
                            }),
                    )
                    .into_any_element(),
            );
        }

        // Protected containers (when toggled on)
        if show_prot {
            for c in prot.iter() {
                rows.push(
                    div()
                        .py(px(6.0))
                        .border_b_1()
                        .border_color(theme.border_row)
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(render_row_tag("PROT", theme.neutral))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_family(MONO_FONT)
                                .text_size(px(11.5))
                                .text_color(theme.text_secondary)
                                .child(c.name.clone()),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .font_family(MONO_FONT)
                                .text_size(px(10.5))
                                .text_color(theme.text_muted)
                                .child(c.status.clone()),
                        )
                        .into_any_element(),
                );
            }
        }

        div()
            .flex_1()
            .min_h_0()
            .px(px(24.0))
            .py(px(14.0))
            .border_b_1()
            .border_color(theme.border)
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(10.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_muted)
                            .child(header_label),
                    )
                    .when(!prot.is_empty(), |el| {
                        el.child(
                            div()
                                .id("toggle-protected-btn")
                                .cursor_pointer()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.blue.fg)
                                .child(L10n::protected_toggle(lang, show_prot, prot.len()))
                                .on_click(move |_, _, cx| {
                                    ctrl_toggle_prot
                                        .update(cx, |c, cx| c.toggle_protected_containers(cx));
                                }),
                        )
                    }),
            )
            .child(
                div()
                    .id("procs-docker-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .child(if rows.is_empty() {
                        div()
                            .py(px(16.0))
                            .text_size(px(12.0))
                            .text_color(theme.text_muted)
                            .child(L10n::pick(
                                lang,
                                "Тяжёлых процессов и временных контейнеров на этой машине нет.",
                                "No heavy processes or temporary containers on this machine.",
                            ))
                            .into_any_element()
                    } else {
                        div().flex().flex_col().children(rows).into_any_element()
                    }),
            )
    }

    fn render_bottom_dock(
        &self,
        host: &HostStatus,
        lang: Language,
        theme: &FleetTheme,
        cx: &Context<Self>,
    ) -> Div {
        let ctrl = self.controller.read(cx);
        let active_tab = ctrl.dock_tab;
        let history_len = ctrl.history.len();
        let rex_len = host.rex_blocks.len();

        let ctrl_tab_log = self.controller.clone();
        let ctrl_tab_hist = self.controller.clone();
        let ctrl_tab_rex = self.controller.clone();

        let right_hint = match active_tab {
            DockTab::LiveLog => ctrl
                .active_log_key
                .as_ref()
                .map(|(_, id)| format!("~/.local/state/fleet/logs/{id}.log"))
                .unwrap_or_else(|| {
                    L10n::pick(lang, "нет активного лога", "no active log").to_string()
                }),
            DockTab::History => L10n::pick(
                lang,
                "все хосты · последние запуски",
                "all hosts · recent fleet runs",
            )
            .to_string(),
            DockTab::RexTabs => format!(
                "{} · {}",
                host.rex.as_deref().unwrap_or(&host.name),
                L10n::pick(lang, "активные вкладки", "active blocks")
            ),
        };

        let body = match active_tab {
            DockTab::LiveLog => {
                if ctrl.active_log_text.trim().is_empty() {
                    div()
                        .text_size(px(11.5))
                        .font_family(MONO_FONT)
                        .text_color(theme.text_muted)
                        .child(if ctrl.active_log_loading {
                            L10n::pick(lang, "Загрузка лога…", "Loading log…")
                        } else {
                            L10n::pick(
                                lang,
                                "Нет активного лога для выбранного хоста. Выбери задачу во вкладке «История», чтобы посмотреть её лог.",
                                "No active log for this host. Pick a run in History to inspect its log.",
                            )
                        })
                        .into_any_element()
                } else {
                    let lines: Vec<String> = ctrl
                        .active_log_text
                        .lines()
                        .rev()
                        .take(40)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .map(|l| l.to_string())
                        .collect();
                    let total_lines = lines.len();
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(3.0))
                        .children(lines.into_iter().enumerate().map(|(i, line)| {
                            let is_last = i + 1 == total_lines;
                            let low = line.to_lowercase();
                            let color = if low.contains("error") || low.contains("fail") {
                                theme.orange.fg
                            } else if is_last {
                                theme.text
                            } else {
                                theme.text_secondary
                            };
                            div()
                                .font_family(MONO_FONT)
                                .text_size(px(11.0))
                                .line_height(px(16.0))
                                .text_color(color)
                                .child(line)
                        }))
                        .into_any_element()
                }
            }
            DockTab::History => {
                if ctrl.history.is_empty() {
                    div()
                        .font_family(MONO_FONT)
                        .text_size(px(11.5))
                        .text_color(theme.text_muted)
                        .child(L10n::pick(
                            lang,
                            "История запусков fleet пока пуста.",
                            "No fleet job history yet.",
                        ))
                        .into_any_element()
                } else {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .children(ctrl.history.iter().take(20).enumerate().map(|(idx, j)| {
                            let ok = j.exit_code == 0;
                            let ctrl_open = self.controller.clone();
                            let host_c = j.host.clone();
                            let id_c = j.id.clone();
                            let caller = if j.caller.is_empty() {
                                "user"
                            } else {
                                j.caller.as_str()
                            };
                            let title = if j.project.is_empty() {
                                j.label.clone()
                            } else {
                                format!("{} / {}", j.project, j.label)
                            };
                            div()
                                .id(("history-row", idx))
                                .py(px(5.0))
                                .px(px(6.0))
                                .rounded(px(5.0))
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.surface_hover))
                                .flex()
                                .items_center()
                                .gap(px(12.0))
                                .on_click(move |_, _, cx| {
                                    ctrl_open.update(cx, |c, cx| {
                                        c.inspect_job_log(host_c.clone(), id_c.clone(), cx)
                                    });
                                })
                                .child(
                                    div()
                                        .w(px(38.0))
                                        .flex_shrink_0()
                                        .font_family(MONO_FONT)
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if ok {
                                            theme.green.fg
                                        } else {
                                            theme.orange.fg
                                        })
                                        .child(format!("rc={}", j.exit_code)),
                                )
                                .child(
                                    div()
                                        .w(px(56.0))
                                        .flex_shrink_0()
                                        .font_family(MONO_FONT)
                                        .text_size(px(11.0))
                                        .text_color(theme.text_muted)
                                        .child(j.host.clone()),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .font_family(MONO_FONT)
                                        .text_size(px(11.5))
                                        .text_color(theme.text)
                                        .child(format!("[{caller}] {title}")),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .font_family(MONO_FONT)
                                        .text_size(px(11.0))
                                        .text_color(theme.text_muted)
                                        .child(format_duration(j.duration_s)),
                                )
                        }))
                        .into_any_element()
                }
            }
            DockTab::RexTabs => {
                if host.rex_blocks.is_empty() {
                    div()
                        .font_family(MONO_FONT)
                        .text_size(px(11.5))
                        .text_color(theme.text_muted)
                        .child(L10n::pick(
                            lang,
                            "Активных именованных вкладок Rex на этом хосте нет.",
                            "No active named Rex tabs on this host.",
                        ))
                        .into_any_element()
                } else {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .children(host.rex_blocks.iter().map(|b| {
                            div()
                                .py(px(5.0))
                                .flex()
                                .items_center()
                                .gap(px(12.0))
                                .child(
                                    div()
                                        .px(px(6.0))
                                        .py(px(2.0))
                                        .rounded(px(4.0))
                                        .bg(theme.blue.bg)
                                        .font_family(MONO_FONT)
                                        .text_size(px(10.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.blue.fg)
                                        .child(b.session.clone()),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .font_family(MONO_FONT)
                                        .text_size(px(11.5))
                                        .text_color(theme.text)
                                        .child(b.label.clone()),
                                )
                                .child(
                                    div()
                                        .font_family(MONO_FONT)
                                        .text_size(px(10.5))
                                        .text_color(theme.text_muted)
                                        .child(format!("win {} · {}", b.window, b.id)),
                                )
                        }))
                        .into_any_element()
                }
            }
        };

        div()
            .h(px(208.0))
            .flex_shrink_0()
            .bg(theme.surface_dock)
            .flex()
            .flex_col()
            // Tabs header
            .child(
                div()
                    .h(px(38.0))
                    .px(px(24.0))
                    .border_b_1()
                    .border_color(theme.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .h_full()
                            .flex()
                            .items_center()
                            .gap(px(20.0))
                            .child(render_dock_tab(
                                "dock-tab-log",
                                L10n::pick(lang, "Лог", "Live Log"),
                                active_tab == DockTab::LiveLog,
                                true,
                                theme,
                                move |_, _, cx| {
                                    ctrl_tab_log
                                        .update(cx, |c, cx| c.set_dock_tab(DockTab::LiveLog, cx));
                                },
                            ))
                            .child(render_dock_tab(
                                "dock-tab-history",
                                &format!(
                                    "{} ({history_len})",
                                    L10n::pick(lang, "История", "History")
                                ),
                                active_tab == DockTab::History,
                                false,
                                theme,
                                move |_, _, cx| {
                                    ctrl_tab_hist
                                        .update(cx, |c, cx| c.set_dock_tab(DockTab::History, cx));
                                },
                            ))
                            .child(render_dock_tab(
                                "dock-tab-rex",
                                &format!(
                                    "{} ({rex_len})",
                                    L10n::pick(lang, "Вкладки Rex", "Rex Tabs")
                                ),
                                active_tab == DockTab::RexTabs,
                                false,
                                theme,
                                move |_, _, cx| {
                                    ctrl_tab_rex
                                        .update(cx, |c, cx| c.set_dock_tab(DockTab::RexTabs, cx));
                                },
                            )),
                    )
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(10.5))
                            .text_color(theme.text_muted)
                            .child(right_hint),
                    ),
            )
            // Scrollable Dock Body
            .child(
                div()
                    .id("dock-body-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(24.0))
                    .py(px(10.0))
                    .child(body),
            )
    }
}

fn render_row_tag(label: &'static str, pal: crate::theme::StatePalette) -> Div {
    div()
        .w(px(50.0))
        .py(px(2.0))
        .rounded(px(4.0))
        .bg(pal.bg)
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .font_family(MONO_FONT)
        .text_size(px(10.0))
        .font_weight(FontWeight::BOLD)
        .text_color(pal.fg)
        .child(label)
}

fn render_dock_tab(
    id: &'static str,
    label: &str,
    active: bool,
    show_live_dot: bool,
    theme: &FleetTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .h_full()
        .cursor_pointer()
        .border_b(px(2.0))
        .border_color(if active {
            if theme.is_dark {
                theme.orange.fg
            } else {
                theme.text
            }
        } else {
            rgba(0x00000000).into()
        })
        .flex()
        .items_center()
        .gap(px(6.0))
        .on_click(on_click)
        .when(show_live_dot && active, |el| {
            el.child(div().size(px(6.0)).rounded_full().bg(theme.orange.fg))
        })
        .child(
            div()
                .text_size(px(12.0))
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if active {
                    theme.text
                } else {
                    theme.text_muted
                })
                .child(label.to_string()),
        )
}

impl Render for MainWindowView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pref = self.controller.read(cx).theme_preference;
        let theme = FleetTheme::resolve(window, pref);
        let modal = self.controller.read(cx).active_modal;
        let toast = self.controller.read(cx).toast.clone();

        let modal_el = match modal {
            ActiveModal::None => None,
            ActiveModal::Clean => Some(render_clean_sheet(&self.controller, &theme, cx)),
            ActiveModal::RunTask => Some(render_run_task_sheet(
                &self.controller,
                &self.run_form,
                &theme,
                cx,
                RunTaskCallbacks {
                    on_select_host: |this, host, cx| {
                        this.run_form.target_host = host;
                        cx.notify();
                    },
                    on_toggle_bg: |this, cx| {
                        this.run_form.bg_in_rex = !this.run_form.bg_in_rex;
                        cx.notify();
                    },
                    on_toggle_excl: |this, cx| {
                        this.run_form.exclusive = !this.run_form.exclusive;
                        cx.notify();
                    },
                    on_toggle_sync: |this, cx| {
                        this.run_form.sync_before_run = !this.run_form.sync_before_run;
                        cx.notify();
                    },
                    on_submit: Self::submit_run_form,
                },
            )),
            ActiveModal::ManageHosts => Some(render_hosts_sheet(
                &self.controller,
                &self.add_host_form,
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
                    on_toggle_primary: |this, cx| {
                        this.add_host_form.primary = !this.add_host_form.primary;
                        cx.notify();
                    },
                    on_submit: Self::submit_add_host_form,
                },
            )),
        };

        div()
            .id("fleet-main-window")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &RefreshNow, _, cx| {
                this.controller.update(cx, |c, cx| {
                    c.refresh_status(cx);
                    c.refresh_clean_audit(cx);
                });
            }))
            .on_action(cx.listener(|this, _: &OpenCleanSheet, _, cx| {
                this.controller
                    .update(cx, |c, cx| c.open_clean_modal(cx));
            }))
            .on_action(cx.listener(|this, _: &OpenRunTaskSheet, _, cx| {
                this.controller
                    .update(cx, |c, cx| c.open_run_task_modal(None, cx));
            }))
            .on_action(cx.listener(|this, _: &OpenHostsSheet, _, cx| {
                this.controller
                    .update(cx, |c, cx| c.open_hosts_modal(HostsTab::List, cx));
            }))
            .on_action(cx.listener(|this, _: &CloseModal, _, cx| {
                this.controller.update(cx, |c, cx| c.close_modal(cx));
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
            .child(self.render_titlebar(&theme, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .child(self.render_sidebar(&theme, cx))
                    .child(self.render_detail_pane(&theme, cx)),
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
                        .child(t.text),
                )
            })
    }
}
