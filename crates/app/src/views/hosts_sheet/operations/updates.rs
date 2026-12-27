use super::*;
use crate::views::controls::render_toggle_row;
use fleet_core::cli::UpdatePlan;

fn versions(ctrl: &FleetController, t: &FleetTheme, plan: &UpdatePlan) -> Div {
    let l = ctrl.language;
    let daemon = ctrl
        .daemon
        .status
        .as_ref()
        .map(|s| s.version.as_str())
        .unwrap_or("—");
    let title = if plan.available {
        L10n::pick(l, "Доступна версия", "Available version")
    } else {
        L10n::pick(l, "Последний выпуск", "Latest release")
    };
    let versions = format!(
        "Fleet {}   ·   CLI {}   ·   {} {}",
        env!("CARGO_PKG_VERSION"),
        plan.current,
        L10n::pick(l, "Демон", "Daemon"),
        daemon
    );
    card(t)
        .child(
            row()
                .justify_between()
                .child(heading(t, format!("{title}  {}", plan.latest)))
                .child(note(t, versions)),
        )
        .children(plan.agents.iter().map(|a| {
            let mut line = row()
                .font_family(MONO_FONT)
                .text_size(px(11.))
                .child(
                    div()
                        .w(px(100.))
                        .truncate()
                        .text_color(t.text)
                        .child(ctrl.title(&a.name).to_owned()),
                )
                .child(div().flex_1().min_w_0().truncate().child(a.target.clone()));
            if let Some(e) = &a.error {
                line = line.child(
                    div()
                        .max_w(px(365.))
                        .text_color(t.orange.fg)
                        .child(e.clone()),
                );
            } else if let Some(v) = &a.installed {
                line = line
                    .child(note(
                        t,
                        if a.running {
                            L10n::pick(l, "Работает", "Running")
                        } else {
                            L10n::pick(l, "Остановлен", "Stopped")
                        },
                    ))
                    .child(
                        div()
                            .w(px(132.))
                            .text_right()
                            .text_color(if a.upgrade {
                                t.blue.fg
                            } else {
                                t.text_secondary
                            })
                            .child(if a.upgrade {
                                format!("{v} → {}", plan.latest)
                            } else {
                                v.clone()
                            }),
                    );
            } else {
                line = line.child(note(
                    t,
                    L10n::pick(l, "Агент не установлен", "Agent not installed"),
                ));
            }
            line
        }))
}

fn install(owner: &Owner, ctrl: &FleetController, t: &FleetTheme, plan: &UpdatePlan) -> Div {
    let l = ctrl.language;
    let u = &ctrl.updates;
    let agents = plan
        .agents
        .iter()
        .filter(|a| a.upgrade)
        .map(|a| ctrl.title(&a.name))
        .collect::<Vec<_>>();
    let include = u.include_agents || !plan.available;
    let targets = if include && !agents.is_empty() {
        format!(
            "{} {}",
            L10n::pick(l, "Агенты", "Agents"),
            agents.join(", ")
        )
    } else {
        String::new()
    };
    let mut body = panel(t);
    if plan.available && !agents.is_empty() && !u.confirm {
        let update = owner.clone();
        body = body.child(render_toggle_row(
            "update-agents",
            L10n::pick(l, "Обновить и агентов", "Also update agents"),
            &agents.join(", "),
            include,
            t,
            move |_, _, cx| {
                update.update(cx, |c, cx| {
                    c.updates.include_agents = !c.updates.include_agents;
                    cx.notify();
                })
            },
        ));
    }
    if ctrl.agent.busy || ctrl.health.busy || ctrl.daemon.changing || ctrl.editor.saving {
        return body.child(note(
            t,
            L10n::pick(
                l,
                "Дождитесь завершения операции с машиной.",
                "Wait for the current worker operation to finish.",
            ),
        ));
    }
    if !u.confirm {
        let label = if plan.available {
            L10n::pick(l, "Обновить Fleet…", "Update Fleet…")
        } else {
            L10n::pick(l, "Обновить агентов…", "Update agents…")
        };
        return body.child(
            row()
                .child(action(owner, t, "update-review", label, true, |c, cx| {
                    c.updates.confirm = true;
                    cx.notify();
                }))
                .child(note(
                    t,
                    L10n::pick(
                        l,
                        "Проверьте список компонентов перед установкой.",
                        "Review the components before installing.",
                    ),
                )),
        );
    }
    let effect = if plan.available {
        L10n::pick(
            l,
            "Fleet обновит приложение и CLI. Приложение откроется заново.",
            "Fleet will update the app and CLI, then reopen the app.",
        )
    } else {
        L10n::pick(
            l,
            "Приложение и CLI останутся без изменений.",
            "The app and CLI will stay on their current versions.",
        )
    };
    let verify = L10n::pick(
        l,
        "Fleet проверит SHA-256 по данным GitHub. Apple не подтверждает издателя этой сборки.",
        "Fleet checks SHA-256 against GitHub. The local app signature does not verify the publisher with Apple.",
    );
    let version = plan.latest.clone();
    body.child(
        card(t)
            .child(heading(
                t,
                format!(
                    "{} {version}?",
                    L10n::pick(l, "Установить версию", "Install version")
                ),
            ))
            .child(effect)
            .when(!targets.is_empty(), |r| r.child(targets))
            .child(note(t, verify))
            .child(
                row()
                    .child(action(
                        owner,
                        t,
                        "update-confirm",
                        L10n::pick(l, "Установить", "Install"),
                        true,
                        FleetController::apply_update,
                    ))
                    .child(action(
                        owner,
                        t,
                        "update-cancel",
                        L10n::pick(l, "Отмена", "Cancel"),
                        false,
                        |c, cx| {
                            c.updates.confirm = false;
                            cx.notify();
                        },
                    )),
            ),
    )
}

fn background(owner: &Owner, ctrl: &FleetController, t: &FleetTheme, plan: &UpdatePlan) -> Div {
    let l = ctrl.language;
    let u = &ctrl.updates;
    let allowed = !u.scope.is_empty();
    let mut body = panel(t);
    if u.confirm_scope {
        let targets = plan
            .agents
            .iter()
            .filter(|a| a.installed.is_some())
            .map(|a| ctrl.title(&a.name))
            .collect::<Vec<_>>()
            .join(", ");
        let info = L10n::pick(
            l,
            "Fleet сможет устанавливать будущие выпуски GitHub без запроса. Apple не подтверждает издателя. Fleet сверит SHA-256 с GitHub.",
            "Allow future GitHub releases without prompting. Apple does not verify the publisher. Fleet checks SHA-256 against GitHub.",
        );
        let notice = L10n::pick(
            l,
            "Fleet перезапустит приложение, работающий демон и обновлённые активные агенты.",
            "Fleet will restart the app, the running daemon and any active agents it upgrades.",
        );
        return body.child(
            card(t)
                .child(heading(
                    t,
                    L10n::pick(
                        l,
                        "Разрешить установку в фоне?",
                        "Allow automatic installation?",
                    ),
                ))
                .child(info)
                .child(note(t, notice))
                .child(format!(
                    "Fleet + CLI   ·   {}",
                    if targets.is_empty() {
                        L10n::pick(l, "без агентов", "no agents").into()
                    } else {
                        targets
                    }
                ))
                .child(
                    row()
                        .child(action(
                            owner,
                            t,
                            "background-approve",
                            L10n::pick(l, "Разрешить", "Allow"),
                            true,
                            |c, cx| c.set_install_scope(true, cx),
                        ))
                        .child(action(
                            owner,
                            t,
                            "background-cancel",
                            L10n::pick(l, "Отмена", "Cancel"),
                            false,
                            |c, cx| {
                                c.updates.confirm_scope = false;
                                cx.notify();
                            },
                        )),
                ),
        );
    }
    if allowed || !plan.scope.is_empty() {
        let toggle = owner.clone();
        let hint = L10n::pick(
            l,
            "Fleet обновит приложение, CLI и агенты, когда главное окно закрыто и все машины свободны.",
            "Update the app, CLI and agents when the main window is closed and all workers are idle.",
        );
        body = body.child(render_toggle_row(
            "update-background",
            L10n::pick(
                l,
                "Устанавливать обновления в фоне",
                "Install updates in the background",
            ),
            hint,
            allowed,
            t,
            move |_, _, cx| {
                toggle.update(cx, |c, cx| {
                    if !c.updates.scope.is_empty() {
                        c.set_install_scope(false, cx);
                    } else if !c.client.is_demo() {
                        c.updates.confirm_scope = true;
                        cx.notify();
                    }
                })
            },
        ));
    }
    body
}

pub(in crate::views::hosts_sheet) fn updates(
    owner: &Owner,
    ctrl: &FleetController,
    t: &FleetTheme,
) -> Div {
    let l = ctrl.language;
    let u = &ctrl.updates;
    if ctrl.client.is_demo() && u.plan.is_none() {
        return panel(t).child(L10n::pick(
            l,
            "Обновления доступны в Fleet Next Live.",
            "Updates are available in Fleet Next Live.",
        ));
    }
    let toggle = owner.clone();
    let subtitle = L10n::pick(
        l,
        "Fleet проверяет выпуски на GitHub при запуске и раз в сутки.",
        "Check GitHub releases at startup and once a day.",
    );
    let mut body = panel(t).child(render_toggle_row(
        "update-auto",
        L10n::pick(
            l,
            "Проверять обновления автоматически",
            "Automatically check for updates",
        ),
        subtitle,
        u.auto,
        t,
        move |_, _, cx| toggle.update(cx, FleetController::toggle_checks),
    ));
    if u.applying {
        return body.child(heading(
            t,
            L10n::pick(
                l,
                "Проверяем файлы и устанавливаем обновление…",
                "Verifying files and installing update…",
            ),
        ));
    }
    let top = row()
        .justify_between()
        .child(heading(
            t,
            L10n::pick(l, "Приложение, CLI и агенты", "App, CLI and agents"),
        ))
        .when(!u.busy && !u.confirm && !u.confirm_scope, |r| {
            r.child(action(
                owner,
                t,
                "update-check",
                L10n::pick(l, "Проверить ещё раз", "Check again"),
                false,
                |c, cx| {
                    c.check_daemon(cx);
                    c.check_updates(true, cx);
                },
            ))
        });
    body = body.child(top);
    if u.busy {
        body = body.child(note(
            t,
            L10n::pick(
                l,
                "Проверяем выпуск и версии компонентов…",
                "Checking release and installed versions…",
            ),
        ));
    }
    for text in u.notice.iter().chain(&u.error) {
        body = body.child(warning(t, text));
    }
    if let Some(plan) = &u.plan
        && u.detailed
        && !u.busy
    {
        body = body.child(versions(ctrl, t, plan));
        if u.auto && !u.confirm {
            body = body.child(background(owner, ctrl, t, plan));
            if u.confirm_scope {
                return body;
            }
        }
        if plan.available || plan.agents.iter().any(|a| a.upgrade) {
            body = body.child(install(owner, ctrl, t, plan));
        } else if plan.agents.iter().any(|a| a.error.is_some()) {
            body = body.child(note(
                t,
                L10n::pick(
                    l,
                    "Часть машин недоступна. Повторите проверку позже.",
                    "Some workers could not be checked. Try again later.",
                ),
            ));
        } else {
            body = body.child(note(
                t,
                L10n::pick(
                    l,
                    "Для установленных компонентов нет обновлений.",
                    "No updates for installed components.",
                ),
            ));
        }
    }
    if let Some(result) = &u.result {
        let text = format!(
            "{}  ·  Fleet {}  ·  {} {}",
            L10n::pick(l, "Последняя установка", "Last installation"),
            result.version,
            L10n::pick(l, "Обновлено агентов", "Agents updated"),
            result.updated.len()
        );
        body = body.child(note(t, text));
        for failure in &result.failed {
            body = body.child(warning(t, failure));
        }
    }
    body
}
