use super::{AddHostFormState, HostsSheetCallbacks};
use crate::assets::icons;
use crate::controller::FleetController;
use crate::theme::{FleetTheme, MONO_FONT};
use crate::views::controls::{render_input_field, render_toggle_row};
use crate::views::design::{self, Action};
use fleet_core::L10n;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

pub(super) fn render_add_host_tab<V: 'static>(
    controller: &Entity<FleetController>,
    form: &AddHostFormState,
    ctrl: &FleetController,
    theme: &FleetTheme,
    cx: &Context<V>,
    cb: HostsSheetCallbacks<V>,
) -> Div {
    let lang = ctrl.language;
    let ssh_aliases = &ctrl.editor.aliases;
    let probing = ctrl.editor.probing;
    let probe_result = ctrl.editor.probe_result.as_ref();
    let on_pick_alias = cb.on_pick_alias;
    let on_probe = cb.on_probe;
    let on_toggle_advanced = cb.on_toggle_advanced;
    let on_adjust_slots = cb.on_adjust_slots;

    let current_ssh = form.ssh_input.read(cx).value().trim().to_string();
    let owner = controller.clone();

    div()
        .flex()
        .flex_col()
        .gap(px(9.0))
        .when(!ssh_aliases.is_empty(), |el| {
            el.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(13.)).font_weight(FontWeight::MEDIUM).text_color(theme.text)
                            .child(if ctrl.client.is_demo() { L10n::pick(
                                lang,
                                "Тестовые имена SSH",
                                "Demo SSH aliases",
                            ) } else { L10n::pick(lang, "Псевдонимы SSH", "SSH aliases") }),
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
                                    design::choice(("ssh-alias-chip",idx),selected,theme).child(alias.clone())
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            on_pick_alias(this, alias_click.clone(), window, cx);
                                        }))
                                },
                            )),
                    ),
            )
        })
        .child(
            div()
                .flex()
                .items_end()
                .gap(px(10.0))
                .child(render_input_field(
                    L10n::pick(
                        lang,
                        "SSH · псевдоним или user@host",
                        "SSH alias or user@host",
                    ),
                    &form.ssh_input,
                    theme,
                ))
                .child(
                    design::button("hosts-probe-btn",if probing{Action::Disabled}else{Action::Secondary},theme).child(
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
                                    if ctrl.client.is_demo() { L10n::pick(lang, "Проверить в демо", "Demo probe") }
                                    else { L10n::pick(lang, "Проверить по SSH", "Probe via SSH") }
                                }),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !probing {
                                on_probe(this, cx);
                            }
                        })),
                ),
        )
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
        .when(!ctrl.client.is_demo() || ctrl.editor.setup_agent, |el| {
            el.child(render_toggle_row(
                "host-setup-agent",
                L10n::pick(lang, "Настроить агент после добавления", "Set up the agent after adding this worker"),
                L10n::pick(lang,
                    "Fleet проверит машину по SSH и запросит подтверждение перед установкой.",
                    "Fleet checks the worker over SSH and asks before installing anything."),
                ctrl.editor.setup_agent,
                theme,
                move |_, _, cx| owner.update(cx, |c, cx| {
                    if !c.editor.saving {
                        c.editor.setup_agent = !c.editor.setup_agent;
                        cx.notify();
                    }
                }),
            ))
        })
        .child(
            div()
                .flex()
                .items_end()
                .gap(px(10.0))
                .child(render_input_field(
                    L10n::pick(lang, "Имя в Fleet", "Machine name"),
                    &form.name_input,
                    theme,
                ))
                .child(
                    div().w(px(104.0)).flex_shrink_0().child(render_input_field(
                        L10n::pick(lang, "Краткое имя", "Short name"),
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
                                .text_size(px(13.)).font_weight(FontWeight::MEDIUM).text_color(theme.text)
                                .child(L10n::pick(lang, "Слоты", "Slots")),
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
        .child(
            div()
                .id("host-advanced")
                .debug_selector(|| "host-advanced".into())
                .mt(px(6.))
                .h(px(46.))
                .px(px(12.))
                .flex()
                .items_center()
                .gap(px(10.))
                .rounded(px(9.))
                .bg(theme.surface_subtle)
                .cursor_pointer()
                .hover(|s| s.bg(theme.surface_hover))
                .child(svg().path(if form.advanced { icons::UP } else { icons::DOWN })
                    .size(px(14.)).text_color(theme.text_secondary))
                .child(design::label(L10n::pick(lang, "Дополнительно", "Advanced"), theme)
                    .font_weight(FontWeight::SEMIBOLD))
                .child(div().flex_1())
                .child(design::hint(advanced_summary(form, lang), theme).truncate())
                .on_click(cx.listener(move |this, _, _, cx| on_toggle_advanced(this, cx))),
        )
        .when(form.advanced, |el| {
            el.child(design::enter(
                "host-advanced-fields",
                advanced_fields(form, lang, theme, cx, cb).relative(),
            ))
        })
}

fn advanced_summary(form: &AddHostFormState, lang: fleet_core::Language) -> String {
    let os = if form.os == "macos" {
        "macOS"
    } else if form.os == "linux" {
        "Linux"
    } else {
        &form.os
    };
    let docker = if form.docker.is_empty() {
        L10n::pick(lang, "без Docker", "no Docker").to_owned()
    } else {
        format!("Docker · {}", form.docker)
    };
    let mut summary = format!("{os} {}  ·  {docker}", form.arch);
    if form.primary {
        summary.push_str(L10n::pick(lang, "  ·  Основная", "  ·  Primary"));
    }
    summary
}

fn advanced_fields<V: 'static>(
    form: &AddHostFormState,
    lang: fleet_core::Language,
    theme: &FleetTheme,
    cx: &Context<V>,
    cb: HostsSheetCallbacks<V>,
) -> Div {
    let on_set_os = cb.on_set_os;
    let on_set_arch = cb.on_set_arch;
    let on_set_docker = cb.on_set_docker;
    let on_toggle_primary = cb.on_toggle_primary;
    div().flex().flex_col().gap(px(12.)).flex_shrink_0()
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
                                .text_size(px(13.)).font_weight(FontWeight::MEDIUM).text_color(theme.text)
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
                                .text_size(px(13.)).font_weight(FontWeight::MEDIUM).text_color(theme.text)
                                .child(L10n::pick(lang, "Архитектура", "Architecture")),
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
                                .text_size(px(13.)).font_weight(FontWeight::MEDIUM).text_color(theme.text)
                                .child("Docker"),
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
        .child(
            div()
                .flex()
                .gap(px(10.0))
                .child(render_input_field(
                    L10n::pick(lang, "Возможности через запятую", "Capabilities (comma-separated)"),
                    &form.caps_input,
                    theme,
                ))
                .child(
                    div().w(px(184.)).flex_shrink_0().child(render_input_field(
                        L10n::pick(lang, "Роль (необязательно)", "Role (optional)"),
                        &form.role_input,
                        theme,
                    )),
                )
                .child(
                    div().w(px(164.)).flex_shrink_0().child(render_input_field(
                        L10n::pick(lang, "Rex (необязательно)", "Rex host (optional)"),
                        &form.rex_input,
                        theme,
                    )),
                ),
        )
        .child(render_toggle_row(
            "host-toggle-primary",
            L10n::pick(lang, "Основная машина", "Primary machine"),
            L10n::pick(
                lang,
                "Fleet отдаст этой машине приоритет при автовыборе. У остальных машин этот параметр отключится.",
                "Prefer by default for --host auto (clears primary flag on other hosts)",
            ),
            form.primary,
            theme,
            cx.listener(move |this, _, _, cx| on_toggle_primary(this, cx)),
        ))
}

fn render_choice_chip(
    id: &'static str,
    label: &str,
    selected: bool,
    theme: &FleetTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    design::choice(id, selected, theme)
        .px(px(8.))
        .text_size(px(12.))
        .child(label.to_owned())
        .on_click(on_click)
}
