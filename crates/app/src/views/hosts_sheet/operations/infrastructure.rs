use super::*;
use fleet_core::{
    Language,
    cli::infrastructure::DiskAction,
    policy::{Mode, Settings, cleanup_below_gb},
};

fn change(
    owner: &Owner,
    t: &FleetTheme,
    id: impl Into<ElementId>,
    label: impl Into<String>,
    selected: bool,
    edit: impl Fn(&mut Settings, &mut Option<u32>) + 'static,
) -> Stateful<Div> {
    action(owner, t, id, label, selected, move |c, cx| {
        let p = &mut c.infra;
        if !p.busy
            && let Some(data) = &mut p.draft
        {
            edit(data, &mut p.minutes);
            p.saved = false;
            p.confirm = None;
            cx.notify()
        }
    })
}

fn step(
    owner: &Owner,
    t: &FleetTheme,
    ids: (&'static str, &'static str),
    label: &'static str,
    value: String,
    apply: impl Fn(&mut Settings, i32) + Copy + 'static,
) -> Div {
    row().justify_between().child(label).child(
        row()
            .child(change(owner, t, ids.0, "−", false, move |s, _| {
                apply(s, -1)
            }))
            .child(
                div()
                    .w(px(70.))
                    .flex()
                    .justify_center()
                    .font_family(MONO_FONT)
                    .child(value),
            )
            .child(change(owner, t, ids.1, "+", false, move |s, _| apply(s, 1))),
    )
}

fn availability(owner: &Owner, t: &FleetTheme, ctrl: &FleetController, s: &Settings) -> Div {
    let l = ctrl.language;
    let mode = s.policy.current_mode();
    let modes = [
        ("allow", "Активна", "Active", Mode::Active),
        ("drain", "Завершить текущие", "Drain", Mode::Drain),
        ("service", "Обслуживание", "Maintenance", Mode::Maintenance),
        ("off", "Отключена", "Off", Mode::Off),
    ];
    let hint = match mode {
        Mode::Active => L10n::pick(
            l,
            "Принимает задачи в рабочее время при наличии ресурсов.",
            "Accepts jobs during working hours when resources allow.",
        ),
        Mode::Drain => L10n::pick(
            l,
            "Текущие задачи завершатся. Новые запуски приостановлены.",
            "Running jobs can finish. New launches are paused.",
        ),
        Mode::Maintenance => L10n::pick(
            l,
            "Мониторинг продолжается. Fleet не запускает новые задачи.",
            "Monitoring stays on. Fleet blocks new launches.",
        ),
        Mode::Off => L10n::pick(
            l,
            "Фоновый опрос и новые запуски отключены. Запущенные задачи продолжат работу.",
            "Pause polling and new launches. Running jobs continue.",
        ),
    };
    let mut group = card(t)
        .child(heading(t, L10n::pick(l, "Доступность", "Availability")))
        .child(row().children(modes.into_iter().map(|(id, ru, en, value)| {
            change(
                owner,
                t,
                id,
                L10n::pick(l, ru, en),
                mode == value,
                move |s, m| {
                    s.policy.mode = value;
                    s.policy.until = None;
                    *m = None
                },
            )
        })))
        .child(note(t, hint));
    if mode != Mode::Active {
        let pending = ctrl.infra.minutes;
        let mut line = row()
            .child(L10n::pick(l, "Возобновить", "Resume"))
            .child(change(
                owner,
                t,
                "resume-manually",
                L10n::pick(l, "Вручную", "Manually"),
                pending.is_none() && s.policy.until.is_none(),
                |s, m| {
                    s.policy.until = None;
                    *m = None
                },
            ));
        for (id, n) in [("resume-30", 30), ("resume-60", 60), ("resume-240", 240)] {
            line = line.child(change(
                owner,
                t,
                id,
                format!("{n} {}", L10n::pick(l, "мин", "min")),
                pending == Some(n),
                move |s, m| {
                    s.policy.until = None;
                    *m = Some(n)
                },
            ))
        }
        if let Some(end) = s.policy.until {
            line = line.child(note(
                t,
                format!(
                    "{} {} {}",
                    L10n::pick(l, "осталось", "left"),
                    (end - fleet_core::monitor::timestamp() + 59).max(0) / 60,
                    L10n::pick(l, "мин", "min")
                ),
            ));
        }
        group = group.child(line);
    }
    let schedule = s.policy.hours.as_deref();
    group = group.child(
        row()
            .justify_between()
            .child(L10n::pick(
                l,
                "Расписание по времени клиента",
                "Daily schedule in client time",
            ))
            .child(change(
                owner,
                t,
                "schedule",
                if schedule.is_some() {
                    L10n::pick(l, "Снять ограничение", "Remove schedule")
                } else {
                    L10n::pick(l, "Задать часы", "Set hours")
                },
                false,
                |s, _| {
                    s.policy.hours = if s.policy.hours.is_none() {
                        Some("09:00-20:00".into())
                    } else {
                        None
                    }
                },
            )),
    );
    if let Some((from, to)) = schedule.and_then(|v| v.split_once('-')) {
        for (label, ids, time, start) in [
            (
                L10n::pick(l, "Начало", "Start"),
                ("from-dec", "from-inc"),
                from,
                true,
            ),
            (
                L10n::pick(l, "Окончание", "End"),
                ("to-dec", "to-inc"),
                to,
                false,
            ),
        ] {
            group = group.child(step(owner, t, ids, label, time.into(), move |s, d| {
                if let Some((a, b)) = s.policy.hours.as_deref().and_then(|v| v.split_once('-')) {
                    let active = if start { a } else { b };
                    let Some((hh, mm)) = active.split_once(':') else {
                        return;
                    };
                    let n = (hh.parse::<i32>().unwrap_or(0) * 60
                        + mm.parse::<i32>().unwrap_or(0)
                        + d * 30)
                        .rem_euclid(1440);
                    let h = format!("{:02}:{:02}", n / 60, n % 60);
                    s.policy.hours = Some(if start {
                        format!("{h}-{b}")
                    } else {
                        format!("{a}-{h}")
                    });
                }
            }))
        }
    }
    group
}

fn limits(owner: &Owner, t: &FleetTheme, l: Language, s: &Settings) -> Div {
    let unit = L10n::pick(l, "ГБ", "GB");
    card(t)
        .child(heading(
            t,
            L10n::pick(l, "Условия запуска", "Launch requirements"),
        ))
        .child(step(
            owner,
            t,
            ("slots-", "slots+"),
            L10n::pick(l, "Параллельных задач", "Concurrent jobs"),
            s.max_jobs.to_string(),
            |s, d| s.max_jobs = s.max_jobs.saturating_add_signed(d).clamp(1, 256),
        ))
        .child(step(
            owner,
            t,
            ("cpu-", "cpu+"),
            L10n::pick(l, "Пауза при загрузке CPU от", "Pause from CPU usage of"),
            s.policy
                .cpu_limit
                .map_or_else(|| "—".into(), |n| format!("{n}%")),
            |s, d| {
                let n = match s.policy.cpu_limit {
                    None => 85,
                    Some(v) => i32::from(v) + 5 * d,
                };
                s.policy.cpu_limit = (1..=100).contains(&n).then_some(n as u8)
            },
        ))
        .child(step(
            owner,
            t,
            ("ram-", "ram+"),
            L10n::pick(l, "Свободная память", "Free RAM"),
            format!("{} {unit}", s.min_free_ram_gb),
            |s, d| {
                s.min_free_ram_gb = (s.min_free_ram_gb + 0.5 * f64::from(d)).clamp(0.0, 1e6);
                s.policy.enforce_limits = true;
            },
        ))
        .child(step(
            owner,
            t,
            ("disk-", "disk+"),
            L10n::pick(l, "Свободное место", "Free disk"),
            format!("{} {unit}", s.min_free_disk_gb),
            |s, d| {
                s.min_free_disk_gb = (s.min_free_disk_gb + f64::from(d)).clamp(1.0, 1e6);
                s.policy.enforce_limits = true;
            },
        ))
        .child(
            row()
                .justify_between()
                .child(L10n::pick(
                    l,
                    "Требовать запас RAM и диска при каждом запуске",
                    "Require free RAM and disk on every launch",
                ))
                .child(change(
                    owner,
                    t,
                    "strict",
                    if s.policy.enforce_limits {
                        L10n::pick(l, "Да", "Yes")
                    } else {
                        L10n::pick(l, "Нет", "No")
                    },
                    s.policy.enforce_limits,
                    |s, _| s.policy.enforce_limits = !s.policy.enforce_limits,
                )),
        )
}

fn projects(owner: &Owner, t: &FleetTheme, l: Language, s: &Settings) -> Div {
    use gpui_kit::component::tooltip::Tooltip;
    let restricted = s.allowed_projects.is_some();
    let area = card(t)
        .child(heading(
            t,
            L10n::pick(l, "Передача проектов", "Project sync"),
        ))
        .child(
            row()
                .child(change(
                    owner,
                    t,
                    "projects-all",
                    L10n::pick(l, "Все папки", "All folders"),
                    !restricted,
                    |s, _| s.allowed_projects = None,
                ))
                .child(change(
                    owner,
                    t,
                    "projects-selected",
                    L10n::pick(l, "Только выбранные", "Selected only"),
                    restricted,
                    |s, _| {
                        s.allowed_projects.get_or_insert_default();
                    },
                )),
        );
    let Some(paths) = &s.allowed_projects else {
        return area.child(note(
            t,
            L10n::pick(
                l,
                "Fleet может отправить на эту машину любой проект с этого Mac.",
                "Fleet can sync any project from this Mac to this worker.",
            ),
        ));
    };
    let help = if paths.is_empty() {
        L10n::pick(
            l,
            "Список пуст. Fleet не отправит на эту машину ни один проект.",
            "The list is empty. Fleet will block all project syncs to this worker.",
        )
    } else {
        L10n::pick(
            l,
            "Fleet сверяет полный путь к папке на этом Mac. Для отдельной передачи вложенной папки добавьте её в список.",
            "Fleet checks the full path on this Mac. To sync a subfolder separately, add it to the list.",
        )
    };
    area.child(note(t, help))
        .children(paths.iter().enumerate().map(|(i, path)| {
            let path = path.clone();
            let title = path.display().to_string();
            row()
                .child(
                    div()
                        .id(("project-dir", i))
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(t.text)
                        .child(title.clone())
                        .tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx)),
                )
                .child(change(
                    owner,
                    t,
                    ("project-remove", i),
                    L10n::pick(l, "Убрать", "Remove"),
                    false,
                    move |s, _| {
                        if let Some(paths) = &mut s.allowed_projects {
                            paths.retain(|p| p != &path);
                        }
                    },
                ))
        }))
        .child(row().child(action(
            owner,
            t,
            "project-add",
            L10n::pick(l, "Добавить папку…", "Add folder…"),
            false,
            |c, cx| c.choose_projects(cx),
        )))
}

fn space(owner: &Owner, t: &FleetTheme, ctrl: &FleetController, s: &Settings) -> Div {
    let l = ctrl.language;
    let p = &ctrl.infra;
    let mut area = card(t)
        .child(heading(t, L10n::pick(l, "Хранилище", "Storage")))
        .child(note(
            t,
            L10n::pick(
                l,
                "Автоочистка удаляет на свободной машине неизменённые копии неудачных задач. Журналы и результаты остаются. Кеши очищайте вручную.",
                "Automatic cleanup removes unchanged copies of failed jobs from an idle worker. Logs and results stay. Clear caches manually.",
            ),
        ))
        .child(note(
            t,
            format!(
                "{} {} {}.",
                L10n::pick(
                    l,
                    "Самые старые копии удаляются раньше срока, если на диске свободно меньше",
                    "The oldest copies go before the end of the period if free disk space is below",
                ),
                cleanup_below_gb(s.min_free_disk_gb),
                L10n::pick(l, "ГБ", "GB"),
            ),
        ));
    let mut options = row().child(L10n::pick(l, "Автоочистка", "Automatic cleanup"));
    for (id, n) in [("no-gc", 0), ("gc-7", 7), ("gc-14", 14), ("gc-30", 30)] {
        let label = if n == 0 {
            L10n::pick(l, "Выкл.", "Off").to_string()
        } else {
            format!("{n} {}", L10n::pick(l, "дн.", "days"))
        };
        options = options.child(change(
            owner,
            t,
            id,
            label,
            s.policy.cleanup_days.unwrap_or(0) == n,
            move |s, _| {
                s.policy.cleanup_days = (n != 0).then_some(n);
                s.policy.cleanup_target = (n != 0).then(|| s.ssh.clone())
            },
        ));
    }
    area = area.child(options);
    if s.policy.cleanup_days.is_some() && s.policy.cleanup_target.as_ref() != Some(&s.ssh) {
        area = area.child(warning(
            t,
            L10n::pick(
                l,
                "Адрес изменился. Заново выберите срок хранения.",
                "Worker changed. Select the retention period again.",
            ),
        ));
    }
    if p.dirty() {
        return area;
    }
    if let Some(action_pending) = &p.confirm {
        let message = match action_pending {
            DiskAction::Clear(c) => format!(
                "{} {}?",
                L10n::pick(l, "Удалить кеш Cargo проекта", "Remove Cargo cache for"),
                c.name
            ),
            _ => L10n::pick(
                l,
                "Удалить подходящие одноразовые копии?",
                "Remove eligible disposable copies?",
            )
            .into(),
        };
        return area.child(warning(t, message)).child(
            row()
                .child(action(
                    owner,
                    t,
                    "cancel-storage",
                    L10n::pick(l, "Отмена", "Cancel"),
                    false,
                    |c, cx| {
                        c.infra.confirm = None;
                        cx.notify()
                    },
                ))
                .child(action(
                    owner,
                    t,
                    "confirm-storage",
                    L10n::pick(l, "Удалить", "Remove"),
                    true,
                    |c, cx| c.check_disk(true, cx),
                )),
        );
    }
    area = area.child(row().child(action(
        owner,
        t,
        "inspect-storage",
        L10n::pick(l, "Проверить место и кеши", "Inspect disk and caches"),
        false,
        |c, cx| c.check_disk(false, cx),
    )));
    let Some(report) = &p.storage else {
        return area;
    };
    let size = |n: u64| format!("{:.1} {}", n as f64 / 1048576., L10n::pick(l, "МБ", "MB"));
    let days = report.days;
    area = area.child(
        row()
            .justify_between()
            .child(format!(
                "{} · {} {} · {}",
                L10n::pick(l, "Копии старше", "Copies older than"),
                days,
                L10n::pick(l, "дн.", "days"),
                report.copies
            ))
            .child(size(report.bytes))
            .when(report.idle && report.copies > 0, |r| {
                r.child(action(
                    owner,
                    t,
                    "sweep",
                    L10n::pick(l, "Очистить…", "Clean up…"),
                    false,
                    move |c, cx| {
                        c.infra.confirm = Some(DiskAction::Sweep(days));
                        cx.notify()
                    },
                ))
            }),
    );
    if !report.idle {
        area = area.child(note(
            t,
            L10n::pick(
                l,
                "Машина занята. Повторите проверку позже.",
                "Worker busy. Check again later.",
            ),
        ));
    }
    for (i, cache) in report.caches.iter().enumerate() {
        let target = cache.clone();
        let owner = owner.clone();
        area = area.child(
            row()
                .justify_between()
                .child(format!("Cargo · {}", cache.name))
                .child(size(cache.bytes))
                .when(report.idle, |r| {
                    r.child(
                        div()
                            .id(("cache", i))
                            .cursor_pointer()
                            .text_color(t.blue.fg)
                            .child(L10n::pick(l, "Очистить…", "Clear…"))
                            .on_click(move |_, _, cx| {
                                owner.update(cx, |c, cx| {
                                    c.infra.confirm = Some(DiskAction::Clear(target.clone()));
                                    cx.notify()
                                })
                            }),
                    )
                }),
        );
    }
    area
}

pub(in crate::views::hosts_sheet) fn infrastructure(
    owner: &Owner,
    ctrl: &FleetController,
    t: &FleetTheme,
) -> Div {
    let l = ctrl.language;
    let p = &ctrl.infra;
    let mut body = panel(t);
    if p.busy {
        return body.child(note(t, L10n::pick(l, "Обновляем данные…", "Updating…")));
    }
    if let Some(e) = &p.error {
        body = body.child(warning(t, e.clone()))
    }
    let Some(s) = &p.draft else { return body };
    if p.dirty() {
        body = body.child(
            row()
                .child(note(t, s.ssh.clone()))
                .child(div().flex_1())
                .child(action(
                    owner,
                    t,
                    "discard",
                    L10n::pick(l, "Сбросить", "Reset"),
                    false,
                    |c, cx| c.request_rules(false, cx),
                ))
                .child(action(
                    owner,
                    t,
                    "save-policy",
                    L10n::pick(l, "Сохранить", "Save"),
                    true,
                    |c, cx| c.request_rules(true, cx),
                )),
        );
    } else if p.saved {
        body = body.child(note(
            t,
            L10n::pick(l, "Настройки сохранены", "Settings saved"),
        ))
    }
    use crate::controller::WorkerSection;
    let tabs = [
        (
            "hours-tab",
            "Режим и часы",
            "Mode and hours",
            WorkerSection::Hours,
        ),
        ("limits-tab", "Лимиты", "Limits", WorkerSection::Limits),
        (
            "projects-tab",
            "Проекты",
            "Projects",
            WorkerSection::Projects,
        ),
        ("disk-tab", "Хранилище", "Storage", WorkerSection::Disk),
    ];
    body.child(
        row().children(tabs.into_iter().map(|(id, ru, en, section)| {
            action(
                owner,
                t,
                id,
                L10n::pick(l, ru, en),
                p.section == section,
                move |c, cx| {
                    c.infra.section = section;
                    c.infra.confirm = None;
                    cx.notify()
                },
            )
        })),
    )
    .child(match p.section {
        WorkerSection::Hours => availability(owner, t, ctrl, s),
        WorkerSection::Limits => limits(owner, t, l, s),
        WorkerSection::Projects => projects(owner, t, l, s),
        WorkerSection::Disk => space(owner, t, ctrl, s),
    })
}
