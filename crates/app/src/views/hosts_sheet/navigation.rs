use crate::assets::icons;
use crate::controller::{FleetController, HostsTab};
use crate::theme::FleetTheme;
use crate::views::design;
use fleet_core::{L10n, Language};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

const ROW: f32 = 40.;
const GROUP: f32 = 42.;

fn section(tab: HostsTab) -> HostsTab {
    match tab {
        HostsTab::Add | HostsTab::Infrastructure | HostsTab::Diagnostics => HostsTab::List,
        _ => tab,
    }
}

fn label(tab: HostsTab, lang: Language) -> &'static str {
    match tab {
        HostsTab::List => L10n::pick(lang, "Машины", "Machines"),
        HostsTab::Add => L10n::pick(lang, "Добавить машину", "Add machine"),
        HostsTab::Diagnostics => L10n::pick(lang, "Диагностика", "Diagnostics"),
        HostsTab::Infrastructure => L10n::pick(lang, "Управление", "Manage"),
        HostsTab::Monitoring => L10n::pick(lang, "Мониторинг", "Monitoring"),
        HostsTab::Statistics => L10n::pick(lang, "Статистика", "Statistics"),
        HostsTab::Appearance => L10n::pick(lang, "Интерфейс", "Appearance"),
        HostsTab::Notifications => L10n::pick(lang, "Уведомления", "Notifications"),
        HostsTab::Integrations => L10n::pick(lang, "Интеграции", "Integrations"),
        HostsTab::Updates => L10n::pick(lang, "Обновления", "Updates"),
    }
}

pub(super) fn sidebar(
    controller: &Entity<FleetController>,
    ctrl: &FleetController,
    t: &FleetTheme,
) -> Div {
    let lang = ctrl.language;
    let current = section(ctrl.editor.tab);
    let update = ctrl
        .updates
        .plan
        .as_ref()
        .is_some_and(|p| p.available || p.agents.iter().any(|a| a.upgrade));
    let groups: [(&str, &[(HostsTab, &str)]); 2] = [
        (
            L10n::pick(lang, "Рабочая среда", "Workspace"),
            &[
                (HostsTab::List, icons::MACHINES),
                (HostsTab::Monitoring, icons::PULSE),
                (HostsTab::Statistics, icons::CHART),
            ],
        ),
        (
            L10n::pick(lang, "Приложение", "Application"),
            &[
                (HostsTab::Appearance, icons::THEME_SUN),
                (HostsTab::Notifications, icons::BELL),
                (HostsTab::Integrations, icons::PLUG),
                (HostsTab::Updates, icons::REFRESH),
            ],
        ),
    ];
    let mut list = div().flex().flex_col();
    let mut selected_top = 0.;
    let mut y = 0.;
    for (title, items) in groups {
        list = list.child(
            design::hint(title, t)
                .font_weight(FontWeight::SEMIBOLD)
                .h(px(GROUP))
                .flex()
                .items_end()
                .pb(px(7.))
                .pl(px(12.)),
        );
        y += GROUP;
        for &(tab, icon) in items {
            let selected = current == tab;
            if selected {
                selected_top = y + 1.;
            }
            let owner = controller.clone();
            list = list.child(
                div()
                    .id(("settings-section", tab as usize))
                    .h(px(ROW))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .rounded(px(9.))
                    .text_size(px(13.))
                    .text_color(t.text)
                    .font_weight(if selected {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .when(!selected, |el| el.hover(|s| s.bg(t.surface_hover)))
                    .child(svg().path(icon).size(px(17.)).text_color(if selected {
                        t.amber.fg
                    } else {
                        t.text_secondary
                    }))
                    .child(div().flex_1().child(label(tab, lang)))
                    .when(tab == HostsTab::List, |el| {
                        el.child(
                            design::hint(ctrl.editor.configs.len().to_string(), t).text_color(
                                if selected {
                                    t.amber.fg
                                } else {
                                    t.text_secondary
                                },
                            ),
                        )
                    })
                    .when(tab == HostsTab::Updates && update, |el| {
                        el.child(div().size(px(7.)).bg(t.amber.bar).rounded_full())
                    })
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        owner.update(cx, |c, cx| c.set_hosts_modal_tab(tab, cx))
                    }),
            );
            y += ROW;
        }
    }
    div()
        .w(px(202.))
        .flex_shrink_0()
        .bg(t.sidebar_bg)
        .rounded_l(px(15.))
        .border_r_1()
        .border_color(t.border)
        .flex()
        .flex_col()
        .px(px(12.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .pl(px(12.))
                .pt(px(27.))
                .child(design::brand(t, 9.))
                .child(
                    design::title(L10n::pick(lang, "Настройки", "Settings"), t).text_size(px(18.)),
                ),
        )
        .child(
            div()
                .relative()
                .child(
                    div()
                        .absolute()
                        .w_full()
                        .h(px(ROW - 2.))
                        .rounded(px(9.))
                        .bg(t.amber.bg)
                        .border_1()
                        .border_color(t.amber.border)
                        .with_spring(
                            "settings-selection",
                            SpringAnimation::new(SpringConfig::new(720., 54., 1.))
                                .to(px(selected_top))
                                .with_epsilon(0.1),
                            |el, top| el.top(top),
                        ),
                )
                .child(list),
        )
}

pub(super) fn header(
    controller: &Entity<FleetController>,
    ctrl: &FleetController,
    t: &FleetTheme,
) -> Div {
    let lang = ctrl.language;
    let tab = ctrl.editor.tab;
    let detail = match tab {
        HostsTab::List | HostsTab::Add => {
            super::compact_home_path(&ctrl.client.catalog().display().to_string())
        }
        HostsTab::Diagnostics => ctrl.title(&ctrl.health.name).to_owned(),
        HostsTab::Infrastructure => ctrl.title(&ctrl.infra.name).to_owned(),
        HostsTab::Monitoring => L10n::pick(
            lang,
            "Соединения и агенты на машинах",
            "Connections and worker agents",
        )
        .into(),
        HostsTab::Statistics => L10n::pick(
            lang,
            "Нагрузка машин и история задач",
            "Machine load and job history",
        )
        .into(),
        HostsTab::Appearance => L10n::pick(lang, "Тема и язык Fleet", "Theme and language").into(),
        HostsTab::Notifications => {
            L10n::pick(lang, "Уведомления на этом Mac", "Notifications on this Mac").into()
        }
        HostsTab::Integrations => L10n::pick(lang, "Внешние приложения", "External apps").into(),
        HostsTab::Updates => {
            L10n::pick(lang, "Версии Fleet и агентов", "Fleet and agent versions").into()
        }
    };
    design::header(t)
        .when(section(tab) != tab, |row| {
            let owner = controller.clone();
            row.child(
                design::button("settings-back", design::Action::Secondary, t)
                    .w(px(32.))
                    .h(px(32.))
                    .px(px(0.))
                    .child(svg().path(icons::BACK).size(px(16.)).text_color(t.text))
                    .on_click(move |_, _, cx| {
                        owner.update(cx, |c, cx| c.set_hosts_modal_tab(HostsTab::List, cx))
                    }),
            )
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(design::title(label(tab, lang), t))
                .child(design::hint(detail, t).truncate()),
        )
        .when(tab == HostsTab::List, |row| {
            let owner = controller.clone();
            row.child(
                design::button("hosts-go-add-btn", design::Action::Primary, t)
                    .child(
                        svg()
                            .path(icons::PLUS)
                            .size(px(14.))
                            .text_color(t.primary_btn_fg),
                    )
                    .child(label(HostsTab::Add, lang))
                    .on_click(move |_, _, cx| {
                        owner.update(cx, |c, cx| c.set_hosts_modal_tab(HostsTab::Add, cx))
                    }),
            )
        })
        .when(tab == HostsTab::Diagnostics && !ctrl.health.busy, |row| {
            let owner = controller.clone();
            let name = ctrl.health.name.clone();
            row.child(
                design::button("diagnose-refresh", design::Action::Secondary, t)
                    .child(L10n::pick(lang, "Проверить ещё раз", "Check again"))
                    .on_click(move |_, _, cx| {
                        owner.update(cx, |c, cx| c.diagnose(name.clone(), false, cx))
                    }),
            )
        })
        .child(super::close_button("hosts-close-btn", controller, t))
}
