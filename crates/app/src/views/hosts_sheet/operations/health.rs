use super::*;
use fleet_core::cli::Diagnostics;

fn check(t: &FleetTheme, title: &str, value: impl Into<String>, ok: Option<bool>) -> Div {
    let color = match ok {
        Some(true) => t.green.fg,
        Some(false) => t.orange.fg,
        None => t.text_muted,
    };
    row()
        .child(div().size(px(7.)).rounded_full().bg(color))
        .child(
            div()
                .w(px(136.))
                .flex_shrink_0()
                .text_color(t.text)
                .child(title.to_owned()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(if ok == Some(false) {
                    color
                } else {
                    t.text_secondary
                })
                .child(value.into()),
        )
}

fn checks(ctrl: &FleetController, t: &FleetTheme, d: &Diagnostics) -> Div {
    let l = ctrl.language;
    let absent = L10n::pick(l, "Не установлен", "Not installed");
    let off = L10n::pick(l, "Остановлен", "Stopped");
    let running = L10n::pick(l, "Работает", "Running");
    let mut list = card(t);
    if let Some(ms) = d.ssh_ms {
        list = list.child(check(
            t,
            "SSH",
            format!(
                "{}  ·  {ms} {}  ·  {}",
                d.ssh,
                L10n::pick(l, "мс", "ms"),
                d.platform.as_deref().unwrap_or("—")
            ),
            Some(true),
        ));
    } else {
        list = list.child(check(
            t,
            "SSH",
            d.ssh_error.as_deref().unwrap_or("—"),
            Some(false),
        ));
    }
    let stream = if d.connected {
        L10n::pick(l, "Данные поступают", "Receiving data")
    } else {
        L10n::pick(l, "Нет потока данных", "No stream")
    };
    let daemon = d
        .daemon
        .as_ref()
        .map(|v| format!("v{v}  ·  {stream}"))
        .unwrap_or_else(|| {
            L10n::pick(
                l,
                "Выключен. Fleet может подключаться напрямую.",
                "Off. Fleet can connect directly.",
            )
            .to_owned()
        });
    list = list.child(check(
        t,
        L10n::pick(l, "Локальный демон", "Local daemon"),
        daemon,
        d.daemon.as_ref().map(|_| d.connected),
    ));
    if let Some(msg) = &d.channel_error {
        list = list.child(warning(t, msg));
    }
    let rsync = |found| {
        if found {
            L10n::pick(l, "Доступен", "Available")
        } else {
            absent
        }
    };
    list = list.child(check(
        t,
        L10n::pick(l, "rsync на Mac", "Local rsync"),
        rsync(d.local_rsync),
        Some(d.local_rsync),
    ));
    if d.ssh_ms.is_none() {
        return list.child(note(
            t,
            L10n::pick(
                l,
                "Проверьте адрес машины, сеть и доступ по SSH. Затем повторите проверку.",
                "Check the worker address, network and SSH access, then try again.",
            ),
        ));
    }
    let agent = d
        .agent
        .as_ref()
        .map(|v| format!("v{v}  ·  {}", if d.agent_running { running } else { off }))
        .unwrap_or_else(|| d.agent_error.as_deref().unwrap_or(absent).into());
    list = list.child(check(
        t,
        L10n::pick(l, "Агент", "Agent"),
        agent,
        d.agent
            .as_ref()
            .map(|_| d.agent_running)
            .or(d.agent_error.as_ref().map(|_| false)),
    ));
    if let Some(same) = d.compatible {
        let version = if same {
            L10n::pick(l, "Версии совпадают", "Versions match")
        } else {
            L10n::pick(
                l,
                "Версии отличаются. Проверьте обновления.",
                "Versions differ. Check updates.",
            )
        };
        list = list.child(check(
            t,
            L10n::pick(l, "Версии", "Versions"),
            format!("CLI v{}  ·  {version}", d.expected),
            Some(same),
        ));
    }
    let space = d.free_gb.map_or_else(
        || "—".into(),
        |free| {
            format!(
                "{free:.1} {}  ·  {} {:.1} {}",
                L10n::pick(l, "ГиБ", "GiB"),
                L10n::pick(l, "минимум", "minimum"),
                d.threshold_gb,
                L10n::pick(l, "ГиБ", "GiB")
            )
        },
    );
    list = list
        .child(check(
            t,
            L10n::pick(l, "Свободное место", "Free space"),
            space,
            d.free_gb.map(|x| x >= d.threshold_gb),
        ))
        .child(check(
            t,
            L10n::pick(l, "rsync на машине", "Remote rsync"),
            rsync(d.remote_rsync),
            Some(d.remote_rsync),
        ));
    let (label, ok) = match d.docker.as_deref() {
        Some("running") => (running, Some(true)),
        Some("unavailable") => (
            L10n::pick(
                l,
                "Сервис не отвечает. Проверьте запуск и права доступа.",
                "Service unavailable. Check startup and permissions.",
            ),
            Some(false),
        ),
        Some("missing") => (absent, Some(false)),
        None => (L10n::pick(l, "Не настроен", "Not configured"), None),
        _ => (L10n::pick(l, "Нет ответа", "No response"), Some(false)),
    };
    list.child(check(t, "Docker", label, ok))
}

pub(in crate::views::hosts_sheet) fn diagnostics(
    owner: &Owner,
    ctrl: &FleetController,
    t: &FleetTheme,
) -> Div {
    let l = ctrl.language;
    let state = &ctrl.health;
    let name = state.name.clone();
    let top = row()
        .child(action(
            owner,
            t,
            "diagnose-back",
            L10n::pick(l, "‹ Машины", "‹ Machines"),
            false,
            |c, cx| c.set_hosts_modal_tab(HostsTab::List, cx),
        ))
        .child(heading(
            t,
            format!(
                "{}  /  {}",
                L10n::pick(l, "Диагностика", "Diagnostics"),
                ctrl.title(&name)
            ),
        ))
        .child(div().flex_1())
        .when(!state.busy, |r| {
            r.child(action(
                owner,
                t,
                "diagnose-refresh",
                L10n::pick(l, "Проверить ещё раз", "Check again"),
                false,
                move |c, cx| c.diagnose(name.clone(), false, cx),
            ))
        });
    let mut page = panel(t).child(top);
    if state.busy {
        return page.child(L10n::pick(
            l,
            "Проверяем подключение и службы…",
            "Checking connection and services…",
        ));
    }
    if let Some(msg) = &state.error {
        page = page.child(warning(t, msg));
    }
    let Some(d) = &state.data else { return page };
    page = page.child(checks(ctrl, t, d));
    if state.confirm && d.can_start_docker {
        let name = d.host.clone();
        let info = format!(
            "{} {}?",
            L10n::pick(l, "Запустить Docker на", "Start Docker on"),
            d.ssh
        );
        return page.child(
            card(t).child(heading(t, info)).child(
                row()
                    .child(action(
                        owner,
                        t,
                        "docker-confirm",
                        L10n::pick(l, "Запустить", "Start"),
                        true,
                        move |c, cx| c.diagnose(name.clone(), true, cx),
                    ))
                    .child(action(
                        owner,
                        t,
                        "docker-cancel",
                        L10n::pick(l, "Отмена", "Cancel"),
                        false,
                        |c, cx| {
                            c.health.confirm = false;
                            cx.notify();
                        },
                    )),
            ),
        );
    }
    page.child(
        row()
            .child(action(
                owner,
                t,
                "diagnose-manage",
                L10n::pick(l, "Мониторинг и агент", "Monitoring and agent"),
                false,
                FleetController::manage_diagnosed,
            ))
            .when(d.compatible == Some(false), |r| {
                r.child(action(
                    owner,
                    t,
                    "diagnose-update",
                    L10n::pick(l, "Обновления", "Updates"),
                    false,
                    |c, cx| c.set_hosts_modal_tab(HostsTab::Updates, cx),
                ))
            })
            .when(d.can_start_docker, |r| {
                r.child(action(
                    owner,
                    t,
                    "docker-request",
                    L10n::pick(l, "Запустить Docker…", "Start Docker…"),
                    true,
                    |c, cx| {
                        c.health.confirm = true;
                        cx.notify();
                    },
                ))
            }),
    )
}
