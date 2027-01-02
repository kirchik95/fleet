//! Catalog membership and per-task group preferences. Only a deliberate choice enables fallback.
use super::{MainWindowView, design, run_task_sheet::RunTaskFormState};
use crate::{controller::FleetController, theme::FleetTheme};
use fleet_core::{L10n, Language, monitor::worker_groups};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::collections::BTreeSet;

fn title(lang: Language, group: &str) -> String {
    match group {
        "home" => L10n::pick(lang, "Дом", "Home").into(),
        "office" => L10n::pick(lang, "Офис", "Office").into(),
        name => name.to_owned(),
    }
}

pub(super) fn membership(
    controller: &Entity<FleetController>,
    ctrl: &FleetController,
    idx: usize,
    theme: &FleetTheme,
) -> Div {
    let cfg = &ctrl.editor.configs[idx];
    let editable = !ctrl.editor.saving
        && ctrl.editor.renaming.is_none()
        && ctrl.editor.confirm_delete.is_none();
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(10.))
        .child(design::hint(
            L10n::pick(ctrl.language, "Группы", "Groups"),
            theme,
        ))
        .children(["home", "office"].into_iter().map(|group| {
            let checked = worker_groups(&cfg.capabilities).any(|g| g == group);
            // If the group changes during a click, the click must not change it back.
            let id = format!("{group}-{idx}-{checked}");
            design::full_click(div().id(id), editable)
                .debug_selector(move || format!("{group}-{idx}"))
                .flex()
                .items_center()
                .gap(px(5.))
                .child(design::switch(checked, theme))
                .child(design::label(title(ctrl.language, group), theme))
                .when(editable, |el| {
                    let owner = controller.clone();
                    let host = cfg.name.clone();
                    el.cursor_pointer().on_click(move |_, _, cx| {
                        owner.update(cx, |c, cx| c.set_worker_group(&host, group, !checked, cx))
                    })
                })
        }))
        .children(
            worker_groups(&cfg.capabilities)
                .filter(|g| !matches!(*g, "home" | "office"))
                .map(|g| design::label(g.to_owned(), theme).truncate()),
        )
}

pub(super) fn selector(
    form: &RunTaskFormState,
    ctrl: &FleetController,
    theme: &FleetTheme,
    cx: &Context<MainWindowView>,
) -> Option<Div> {
    // Keep an existing restriction visible even when its last worker leaves the catalog.
    let names = ctrl
        .hosts
        .iter()
        .flat_map(|h| worker_groups(&h.capabilities))
        .chain(form.groups.iter().map(String::as_str))
        .collect::<BTreeSet<_>>();
    if names.is_empty() {
        return None;
    }
    let lang = ctrl.language;
    let row = |index: usize, label: &'static str, empty: &'static str| {
        let selected = form
            .groups
            .get(index)
            .map(String::as_str)
            .unwrap_or_default();
        let choices =
            std::iter::once("").chain(names.iter().copied().filter(|name| {
                index == 0 || Some(*name) != form.groups.first().map(String::as_str)
            }));
        let id = if index == 0 {
            "run-group"
        } else {
            "run-fallback-group"
        };
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(design::label(label, theme).w(px(144.)))
            .children(choices.enumerate().map(|(i, name)| {
                let caption = if name.is_empty() {
                    empty.to_owned()
                } else {
                    title(lang, name)
                };
                let choice = name.to_owned();
                design::choice((id, i), name == selected, theme)
                    .child(div().max_w(px(250.)).truncate().child(caption))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let groups = &mut this.run_form.groups;
                        groups.truncate(index);
                        if !choice.is_empty() {
                            groups.push(choice.clone());
                        }
                        cx.notify();
                    }))
            }))
    };
    Some(
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(7.))
            .child(row(
                0,
                L10n::pick(lang, "Группа", "Group"),
                L10n::pick(lang, "Все машины", "All workers"),
            ))
            .when(!form.groups.is_empty() && names.len() > 1, |el| {
                el.child(row(
                    1,
                    L10n::pick(lang, "Запасная группа", "Fallback group"),
                    L10n::pick(lang, "Нет", "None"),
                ))
            }),
    )
}
