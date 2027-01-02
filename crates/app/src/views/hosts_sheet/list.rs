use super::RenameFormState;
use crate::assets::icons;
use crate::controller::FleetController;
use crate::theme::FleetTheme;
use crate::views::controls::{movable, render_input_field};
use crate::views::main_window::art::MACHINE_ICONS;
use crate::views::{
    Artwork,
    design::{self, Action},
};
use fleet_core::{L10n, Language};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

pub(super) fn render_hosts_list_tab<V: 'static>(
    controller: &Entity<FleetController>,
    ctrl: &FleetController,
    rename: &RenameFormState,
    theme: &FleetTheme,
    art: &Artwork,
    cx: &Context<V>,
    on_rename: fn(&mut V, &mut Window, &mut Context<V>),
) -> Div {
    let lang = ctrl.language;
    let configs = &ctrl.editor.configs;
    let live_hosts = &ctrl.hosts;
    let confirm_delete = ctrl.editor.confirm_delete.as_deref();
    let can_remove = !ctrl.editor.saving && configs.len() > 1;

    let rows = configs.iter().enumerate().map(|(idx, cfg)| {
        let live = live_hosts
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(&cfg.name));
        let active_jobs = live.map(|h| h.jobs.len()).unwrap_or(0);
        let is_confirming = confirm_delete == Some(cfg.name.as_str());
        let mut meta_parts = Vec::new();
        // A renamed machine keeps its worker name in commands. Always show both.
        if cfg.title() != cfg.name && cfg.ssh != cfg.name {
            meta_parts.push(cfg.name.clone());
        }
        if !cfg.ssh.is_empty() {
            meta_parts.push(cfg.ssh.clone());
        }
        let hw = [cfg.os.as_str(), cfg.arch.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if !hw.is_empty() {
            meta_parts.push(hw);
        }
        meta_parts.push(match lang {
            Language::Ru => format!("Слоты · {}", cfg.max_jobs.max(1)),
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
        let name_remove = cfg.name.clone();

        let editable = !ctrl.editor.saving && confirm_delete.is_none();
        let renaming = ctrl.editor.renaming.as_deref() == Some(cfg.name.as_str());
        let identity = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                design::label(cfg.title().to_owned(), theme)
                    .text_size(px(16.))
                    .truncate(),
            )
            .when(!cfg.short_name.is_empty(), |el| {
                el.child(design::hint(cfg.short_name.clone(), theme).truncate())
            })
            .when(cfg.primary, |el| {
                el.child(
                    design::hint(L10n::pick(lang, "Основная", "Primary"), theme)
                        .bg(theme.amber.bg)
                        .text_color(theme.amber.fg)
                        .px(px(6.))
                        .rounded(px(5.)),
                )
            })
            .when(editable, |el| {
                let owner = controller.clone();
                let name = cfg.name.clone();
                let hint = L10n::pick(lang, "Переименовать", "Rename");
                el.child(
                    div()
                        .id(("host-rename", idx))
                        .size(px(24.))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.surface_hover))
                        .child(
                            svg()
                                .path(icons::EDIT)
                                .size(px(14.))
                                .text_color(theme.text_secondary),
                        )
                        .tooltip(move |window, cx| Tooltip::new(hint).build(window, cx))
                        .on_click(move |_, _, cx| {
                            owner.update(cx, |c, cx| c.toggle_rename(&name, cx))
                        }),
                )
            });
        let mut details = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(5.))
            .child(identity)
            .child(design::hint(meta_line, theme))
            .child(crate::views::groups::membership(
                controller, ctrl, idx, theme,
            ))
            .when(!cfg.role.is_empty(), |el| {
                el.child(design::hint(cfg.role.clone(), theme))
            });
        if let Some(h) = live {
            let (status, ink) = if h.reachable {
                (
                    format!(
                        "{}  ·  {} {}",
                        L10n::pick(lang, "В сети", "Online"),
                        L10n::pick(lang, "Активных задач", "Running jobs"),
                        active_jobs
                    ),
                    theme.green.fg,
                )
            } else {
                (
                    L10n::pick(lang, "Нет связи", "Offline").into(),
                    theme.text_muted,
                )
            };
            details = details.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(div().size(px(6.)).rounded_full().bg(ink))
                    .child(design::hint(status, theme).text_color(ink)),
            );
        }
        let icon = MachineIcon {
            name: &cfg.name,
            linux: cfg.os.eq_ignore_ascii_case("linux"),
            model: live.map_or("", |h| h.cpu_model.as_str()),
            primary: cfg.primary,
            current: ctrl
                .machine_icons
                .get(&cfg.name)
                .map(String::as_str)
                .filter(|value| MACHINE_ICONS.iter().any(|(id, _, _)| id == value))
                .unwrap_or("auto"),
            lang,
        };
        let open = editable && ctrl.icon_picker.as_deref() == Some(cfg.name.as_str());
        let step = |id: &'static str, path: &'static str, target: Option<usize>| {
            let target = target.filter(|_| editable).and_then(|i| configs.get(i));
            design::full_click(div().id((id, idx)), target.is_some())
                .debug_selector(move || format!("{id}-{idx}"))
                .flex()
                .items_center()
                .justify_center()
                .size(px(24.))
                .rounded(px(6.))
                .child(
                    svg()
                        .path(path)
                        .size(px(12.))
                        .text_color(if target.is_some() {
                            theme.text_secondary
                        } else {
                            theme.border
                        }),
                )
                .when_some(target, |el, target| {
                    let owner = controller.clone();
                    let (name, target) = (cfg.name.clone(), target.name.clone());
                    el.cursor_pointer()
                        .hover(|s| s.bg(theme.surface_hover))
                        .on_click(move |_, _, cx| {
                            owner.update(cx, |c, cx| c.move_host(&name, &target, cx))
                        })
                })
        };
        let row = div()
            .flex()
            .items_center()
            .gap(px(9.))
            .when(configs.len() > 1, |el| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_shrink_0()
                        .gap(px(6.))
                        .ml(px(-6.))
                        .child(step("host-up", icons::UP, idx.checked_sub(1)))
                        .child(step("host-down", icons::DOWN, Some(idx + 1))),
                )
            })
            .child(icon.button(controller, theme, art, idx, editable, open))
            .child(details)
            .when(
                (!ctrl.client.is_demo() || cfg!(feature = "screenshots"))
                    && !is_confirming
                    && !ctrl.editor.saving,
                |row| {
                    let owner = controller.clone();
                    let name = cfg.name.clone();
                    let host = name.clone();
                    let settings = controller.clone();
                    row.child(
                        design::button(("rules", idx), Action::Secondary, theme)
                            .h(px(32.))
                            .px(px(11.))
                            .child(L10n::pick(lang, "Управление", "Manage"))
                            .on_click(move |_, _, cx| {
                                settings.update(cx, |c, cx| c.load_rules(host.clone(), cx))
                            }),
                    )
                    .child(
                        design::button(("diagnose", idx), Action::Secondary, theme)
                            .debug_selector(move || format!("diagnose-{idx}"))
                            .h(px(32.))
                            .px(px(11.))
                            .child(L10n::pick(lang, "Диагностика", "Diagnose"))
                            .on_click(move |_, _, cx| {
                                owner.update(cx, |c, cx| c.diagnose(name.clone(), false, cx))
                            }),
                    )
                },
            )
            .when(!can_remove, |el| {
                el.child(design::hint(
                    if ctrl.editor.saving {
                        L10n::pick(lang, "Сохранение…", "Saving…")
                    } else {
                        L10n::pick(lang, "Последняя машина", "Last machine")
                    },
                    theme,
                ))
            })
            .when(can_remove && !is_confirming, |el| {
                let hint = match lang {
                    Language::Ru => format!("Удалить «{}» из каталога", cfg.name),
                    Language::En => format!("Remove “{}” from the catalog", cfg.name),
                };
                el.child(
                    div()
                        .id(("host-del-btn", idx))
                        .debug_selector(move || format!("host-del-btn-{idx}"))
                        .size(px(32.))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(8.))
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.orange.bg))
                        .child(
                            svg()
                                .path(icons::CLEAN)
                                .size(px(16.))
                                .text_color(theme.text_secondary),
                        )
                        .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
                        .on_click(move |_, _, cx| {
                            ctrl_remove
                                .update(cx, |c, cx| c.request_remove_host(name_remove.clone(), cx))
                        }),
                )
            });
        design::panel(theme)
            // The list can load again with another order during a click. The buttons inherit this ID.
            .id(format!("host-row-{}", cfg.name))
            .when(is_confirming, |el| el.border_color(theme.orange.border))
            .when(editable && !open && !renaming, |el| {
                movable(el, controller, &cfg.name, cfg.title(), theme)
            })
            .child(row)
            .when(open, |el| {
                el.child(design::enter(
                    ("icon-grid", idx),
                    icon.grid(controller, theme, art).relative(),
                ))
            })
            .when(is_confirming && can_remove, |el| {
                el.child(design::enter(
                    ("remove-details", idx),
                    removal_prompt(controller, &cfg.name, lang, theme).relative(),
                ))
            })
            .when(renaming, |el| {
                el.child(design::enter(
                    ("rename-fields", idx),
                    rename_form(controller, ctrl, &cfg.name, rename, theme, cx, on_rename)
                        .relative(),
                ))
            })
    });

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
                        "В каталоге пока нет машин. Нажмите «Добавить машину».",
                        "No machines yet. Click “Add machine”.",
                    )),
            )
        })
        .children(rows)
        .child(design::hint(L10n::pick(lang,"Порядок машин общий для списка, схемы, меню и команд. Чтобы изменить его, нажмите стрелки или перетащите машину.",
        "The list, the map, the menu and commands share one order. Use the arrows or drag a machine to change it."),theme))
}

fn removal_prompt(
    controller: &Entity<FleetController>,
    name: &str,
    lang: Language,
    theme: &FleetTheme,
) -> Div {
    let cancel = controller.clone();
    let remove = controller.clone();
    let title = match lang {
        Language::Ru => format!("Удалить «{name}» из каталога?"),
        Language::En => format!("Remove “{name}” from the catalog?"),
    };
    let name = name.to_owned();
    let impact = L10n::pick(
        lang,
        "Fleet удалит запись из hosts.json и сбросит иконку на этом Mac. Задачи и файлы останутся на машине.",
        "Fleet will remove the hosts.json entry and reset the icon on this Mac. Jobs and files stay on the machine.",
    );
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .pt(px(12.))
        .border_t_1()
        .border_color(theme.orange.border)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(design::label(title, theme))
                .child(design::hint(impact, theme)),
        )
        .child(
            design::button("host-cancel-del", Action::Secondary, theme)
                .child(L10n::pick(lang, "Отмена", "Cancel"))
                .on_click(move |_, _, cx| cancel.update(cx, |c, cx| c.cancel_remove_host(cx))),
        )
        .child(
            design::button("host-confirm-del", Action::ConfirmDanger, theme)
                .debug_selector(|| "host-confirm-del".into())
                .child(L10n::pick(lang, "Удалить", "Remove"))
                .on_click(move |_, _, cx| {
                    remove.update(cx, |c, cx| c.confirm_remove_host(name.clone(), cx))
                }),
        )
}

fn rename_form<V: 'static>(
    controller: &Entity<FleetController>,
    ctrl: &FleetController,
    name: &str,
    form: &RenameFormState,
    theme: &FleetTheme,
    cx: &Context<V>,
    on_rename: fn(&mut V, &mut Window, &mut Context<V>),
) -> Div {
    let lang = ctrl.language;
    let saving = ctrl.editor.saving;
    let owner = controller.clone();
    let row_name = name.to_owned();
    div()
        .flex()
        .flex_col()
        .gap(px(9.))
        .pt(px(12.))
        .border_t_1()
        .border_color(theme.border)
        .child(
            div()
                .flex()
                .items_end()
                .gap(px(10.))
                .child(render_input_field(
                    L10n::pick(lang, "Имя", "Name"),
                    &form.label_input,
                    theme,
                ))
                .child(
                    div()
                        .w(px(112.))
                        .flex_shrink_0()
                        .child(render_input_field(
                            L10n::pick(lang, "Код в меню", "Menu code"),
                            &form.code_input,
                            theme,
                        )),
                )
                .child(
                    design::button("rename-cancel", Action::Secondary, theme)
                        .child(L10n::pick(lang, "Отмена", "Cancel"))
                        .on_click(move |_, _, cx| {
                            owner.update(cx, |c, cx| c.toggle_rename(&row_name, cx))
                        }),
                )
                .child(
                    design::button(
                        "rename-save",
                        if saving {
                            Action::Disabled
                        } else {
                            Action::Primary
                        },
                        theme,
                    )
                    .child(L10n::pick(lang, "Сохранить", "Save"))
                    .when(!saving, |el| {
                        el.on_click(cx.listener(move |this, _, w, cx| on_rename(this, w, cx)))
                    }),
                ),
        )
        .when_some(ctrl.editor.error.clone(), |el, error| {
            el.child(design::hint(error, theme).text_color(theme.orange.fg))
        })
        .child(design::hint(
            match lang {
                Language::Ru => format!(
                    "Команды по-прежнему понимают {name}. Задачи и история сохранятся. Чтобы вернуть исходное имя, очистите поле."
                ),
                Language::En => format!(
                    "Commands still accept {name}. Jobs and history stay. Clear the field to restore the original name."
                ),
            },
            theme,
        ))
}

struct MachineIcon<'a> {
    name: &'a str,
    linux: bool,
    model: &'a str,
    primary: bool,
    current: &'a str,
    lang: Language,
}

impl MachineIcon<'_> {
    fn button(
        &self,
        controller: &Entity<FleetController>,
        theme: &FleetTheme,
        art: &Artwork,
        index: usize,
        editable: bool,
        open: bool,
    ) -> Stateful<Div> {
        div()
            .id(("host-icon", index))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .w(px(76.))
            .h(px(74.))
            .gap(px(2.))
            .rounded(px(9.))
            .border_1()
            .border_color(if open {
                theme.amber.border
            } else {
                theme.border
            })
            .bg(if open {
                theme.amber.bg
            } else {
                theme.surface_subtle
            })
            .child(art.device_icon(self.current, self.linux, self.model, self.primary, 44.))
            .child(
                design::label(L10n::pick(self.lang, "Иконка", "Icon"), theme)
                    .text_size(px(12.))
                    .text_color(if editable {
                        theme.blue.fg
                    } else {
                        theme.text_muted
                    }),
            )
            .when(editable, |el| {
                let owner = controller.clone();
                let name = self.name.to_owned();
                el.cursor_pointer()
                    .hover(|s| s.bg(theme.surface_hover).border_color(theme.border_strong))
                    .on_click(move |_, _, cx| {
                        owner.update(cx, |c, cx| c.toggle_icon_picker(&name, cx))
                    })
            })
    }

    fn grid(&self, controller: &Entity<FleetController>, theme: &FleetTheme, art: &Artwork) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .pt(px(10.))
            .border_t_1()
            .border_color(theme.border)
            .child(design::hint(
                L10n::pick(
                    self.lang,
                    "Выбор действует только на этом Mac. В режиме «Авто» Fleet учитывает ОС и модель машины.",
                    "Your choice applies only on this Mac. Auto uses the worker’s OS and model.",
                ),
                theme,
            ))
            .children(MACHINE_ICONS.chunks(5).enumerate().map(|(row, choices)| {
                div().flex().gap(px(8.)).children(choices.iter().enumerate().map(|(col, &(id, ru, en))| {
                    let owner = controller.clone();
                    let name = self.name.to_owned();
                    let selected = id == self.current;
                    div()
                        .id(("host-icon-option", row * 5 + col))
                        .relative()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .flex_1()
                        .min_w_0()
                        .h(px(78.))
                        .gap(px(3.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(if selected { theme.amber.border } else { theme.border })
                        .bg(if selected { theme.amber.bg } else { theme.surface })
                        .cursor_pointer()
                        .when(!selected, |el| el.hover(|s| s.bg(theme.surface_hover).border_color(theme.border_strong)))
                        .when(selected, |el| el.child(svg()
                            .absolute()
                            .top(px(6.))
                            .right(px(6.))
                            .path(icons::CHECK)
                            .size(px(15.))
                            .text_color(theme.amber.fg)))
                        .child(art.device_icon(id, self.linux, self.model, selected, 44.))
                        .child(design::label(L10n::pick(self.lang, ru, en), theme)
                            .text_size(px(12.))
                            .text_color(if selected { theme.amber.fg } else { theme.text }))
                        .on_click(move |_, _, cx| owner.update(cx, |c, cx| c.choose_machine_icon(&name, id, cx)))
                }))
            }))
    }
}
