use crate::controller::{AgentIntent, FleetController};
use crate::theme::{FleetTheme, MONO_FONT};
use crate::views::controls::render_toggle_row;
use crate::views::{
    Artwork, decimal,
    design::{self, Action, FullClick},
    gib, mib,
};
use fleet_core::L10n;
use fleet_core::{Language, cli::AgentAction, monitor::daemon::WorkerStatus};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

pub(super) fn render(
    controller: &Entity<FleetController>,
    ctrl: &FleetController,
    theme: &FleetTheme,
    art: &Artwork,
) -> Div {
    let lang = ctrl.language;
    let state = &ctrl.daemon;
    let mut panel = super::operations::panel(theme);
    if !state.known {
        if let Some(error) = &state.error {
            return panel.child(div().text_color(theme.orange.fg).child(error.clone()));
        }
        return panel.child(if ctrl.client.is_demo() {
            L10n::pick(
                lang,
                "Мониторинг по SSH доступен в Fleet Next Live.",
                "SSH monitoring is available in Fleet Next Live.",
            )
        } else {
            L10n::pick(
                lang,
                "Проверяем состояние демона…",
                "Checking daemon status…",
            )
        });
    }
    let owner = controller.clone();
    let running = state.status.is_some();
    let hint = if state.changing {
        L10n::pick(lang, "Обновляем состояние…", "Updating…")
    } else {
        L10n::pick(
            lang,
            "Приложение и CLI используют одно соединение SSH с каждой машиной.",
            "The app and CLI share one SSH monitoring connection per worker.",
        )
    };
    panel = panel.child(render_toggle_row(
        "settings-daemon",
        L10n::pick(lang, "Фоновый мониторинг", "Background monitoring"),
        hint,
        running,
        theme,
        move |_, _, cx| owner.update(cx, |c, cx| c.toggle_daemon(!running, cx)),
    ));
    if let Some(enabled) = ctrl.login.enabled {
        let owner = controller.clone();
        panel = panel.child(render_toggle_row(
            "settings-login",
            L10n::pick(
                lang,
                "Запускать демон при входе в macOS",
                "Start daemon at login",
            ),
            L10n::pick(
                lang,
                "Действует со следующего входа. Приложение открывать не нужно.",
                "Takes effect at next login. The app can stay closed.",
            ),
            enabled,
            theme,
            move |_, _, cx| owner.update(cx, |c, cx| c.login_item(Some(!enabled), cx)),
        ));
    }
    if let Some(e) = &ctrl.login.error {
        panel = panel.child(div().text_color(theme.orange.fg).child(e.clone()));
    }
    if let Some(error) = state
        .status
        .as_ref()
        .and_then(|s| s.catalog_error.as_ref())
        .or(ctrl.editor.error.as_ref())
    {
        return panel.child(div().text_color(theme.orange.fg).child(error.clone()));
    }
    let streams = state
        .status
        .as_ref()
        .map(|s| s.workers.as_slice())
        .unwrap_or_default();
    let connected = ctrl
        .editor
        .configs
        .iter()
        .filter(|cfg| streams.iter().any(|w| w.connected && w.name == cfg.name))
        .count();
    let total = ctrl.editor.configs.len();
    let summary = if running {
        match lang {
            Language::Ru => format!("Подключено {connected} из {total}"),
            Language::En => format!("{connected} of {total} connected"),
        }
    } else {
        L10n::pick(lang, "Прямой опрос SSH", "Direct SSH polling").to_owned()
    };
    panel = panel.child(
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text)
                    .child(L10n::pick(lang, "Агенты на машинах", "Worker agents")),
            )
            .child(summary),
    );
    for (idx, cfg) in ctrl.editor.configs.iter().enumerate() {
        let w = streams.iter().find(|w| w.name == cfg.name);
        let row = WorkerRow {
            art,
            controller,
            ctrl,
            theme,
            name: &cfg.name,
            idx,
        };
        panel = panel.child(row.render(w, cfg.os.eq_ignore_ascii_case("linux")));
    }
    if running {
        if ctrl.agent.host.is_some() {
            panel = panel.child(L10n::pick(
                lang,
                "Счётчики учитывают только данные, которые проходят через демон.",
                "Counters cover only traffic through the daemon.",
            ));
        }
    } else {
        panel = panel.child(L10n::pick(
            lang,
            "Fleet опрашивает машины через SSH. Задачи продолжают работать.",
            "Fleet polls workers over SSH. Existing jobs keep running.",
        ));
    }
    panel
}

fn bytes(lang: Language, n: u64) -> String {
    if n < 1024 {
        return format!("{n} {}", L10n::pick(lang, "Б", "B"));
    }
    let mut value = n as f64 / 1024.;
    let mut unit = L10n::pick(lang, "КиБ", "KiB");
    for next in [mib(lang), gib(lang), L10n::pick(lang, "ТиБ", "TiB")] {
        if value < 1024. {
            break;
        }
        value /= 1024.;
        unit = next;
    }
    format!("{} {unit}", decimal(lang, value))
}

fn action_label(lang: Language, action: &AgentAction) -> &'static str {
    match action {
        AgentAction::Status => L10n::pick(lang, "Проверить", "Check"),
        AgentAction::Install(_) => L10n::pick(lang, "Установить", "Install"),
        AgentAction::Start => L10n::pick(lang, "Запустить", "Start"),
        AgentAction::Stop => L10n::pick(lang, "Остановить", "Stop"),
        AgentAction::Restart => L10n::pick(lang, "Перезапустить", "Restart"),
    }
}

struct WorkerRow<'a> {
    art: &'a Artwork,
    controller: &'a Entity<FleetController>,
    ctrl: &'a FleetController,
    theme: &'a FleetTheme,
    name: &'a str,
    idx: usize,
}

impl WorkerRow<'_> {
    fn button(&self, id: &'static str, text: &'static str, intent: AgentIntent) -> FullClick {
        let owner = self.controller.clone();
        let name = self.name.to_owned();
        let theme = self.theme;
        let kind = if self.ctrl.agent.busy {
            Action::Disabled
        } else if matches!(intent, AgentIntent::Confirm) {
            if matches!(self.ctrl.agent.pending, Some(AgentAction::Stop)) {
                Action::Danger
            } else {
                Action::Primary
            }
        } else {
            Action::Secondary
        };
        design::button((id, self.idx), kind, theme)
            .h(px(30.))
            .px(px(11.))
            .text_size(px(12.))
            .child(text)
            .when(!self.ctrl.agent.busy, |el| {
                el.on_click(move |_, _, cx| {
                    owner.update(cx, |c, cx| c.agent_intent(&name, intent.clone(), cx))
                })
            })
    }

    fn render(&self, worker: Option<&WorkerStatus>, linux: bool) -> Div {
        let theme = self.theme;
        let lang = self.ctrl.language;
        let open = self.ctrl.agent.host.as_deref() == Some(self.name);
        let mode = mode(lang, worker);
        let ink = match worker {
            Some(w) if w.connected && w.rpc => theme.green.fg,
            Some(w) if w.connected => theme.blue.fg,
            Some(w) if connecting(w) => theme.text_muted,
            _ => theme.amber.fg,
        };
        let version = worker
            .filter(|w| w.connected)
            .and_then(|w| w.agent_version.as_deref())
            .map(|v| format!("v{v}"))
            .unwrap_or_default();
        let age = worker.map(|w| age(lang, w)).unwrap_or_default();
        let header = div()
            .flex()
            .items_center()
            .gap(px(9.))
            .child(
                self.art.device_icon(
                    self.ctrl
                        .machine_icons
                        .get(self.name)
                        .map_or("auto", String::as_str),
                    linux,
                    self.ctrl
                        .hosts
                        .iter()
                        .find(|h| h.name == self.name)
                        .map_or("", |h| h.cpu_model.as_str()),
                    open,
                    36.,
                ),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(16.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme.text)
                    .child(self.ctrl.title(self.name).to_owned()),
            )
            .child(div().text_color(theme.text_muted).child(version))
            .child(div().flex_1())
            .child(div().text_color(ink).child(mode))
            .child(div().text_color(theme.text_muted).child(age))
            .child(if open {
                self.button(
                    "agent-close",
                    L10n::pick(lang, "Свернуть", "Collapse"),
                    AgentIntent::Close,
                )
            } else {
                self.button(
                    "agent-open",
                    L10n::pick(lang, "Управление", "Manage"),
                    AgentIntent::Inspect,
                )
            });
        let mut row = design::panel(theme)
            .gap(px(8.))
            .py(px(10.))
            .when(open, |el| {
                el.border_color(theme.amber.border)
                    .bg(theme.amber.bg.opacity(0.35))
            })
            .child(header);
        if let Some(w) = worker {
            if open {
                let bytes = |n| bytes(lang, n);
                let stats = match lang {
                    Language::Ru => format!(
                        "Запросы {}   ·   Принято {}   ·   Отправлено {}   ·   Сэкономлено {}",
                        w.rpc_requests,
                        bytes(w.rx_bytes),
                        bytes(w.tx_bytes),
                        bytes(w.saved_bytes)
                    ),
                    Language::En => format!(
                        "Requests {}   ·   Received {}   ·   Sent {}   ·   Saved {}",
                        w.rpc_requests,
                        bytes(w.rx_bytes),
                        bytes(w.tx_bytes),
                        bytes(w.saved_bytes)
                    ),
                };
                row = row.child(design::hint(stats, theme));
            }
            if let Some(error) = &w.error {
                row = row.child(div().text_color(theme.amber.fg).child(error.clone()));
            }
        }
        if open {
            row = row.child(design::enter(
                ("worker-details", self.idx),
                self.details().relative(),
            ));
        }
        row
    }

    fn details(&self) -> Div {
        let lang = self.ctrl.language;
        let agent = &self.ctrl.agent;
        let mut area = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .pt(px(9.))
            .border_t_1()
            .border_color(self.theme.border);
        if agent.busy {
            return area.child(L10n::pick(
                lang,
                "Ждём ответ машины…",
                "Waiting for worker…",
            ));
        }
        if let Some(action) = &agent.pending {
            let message = match action {
                AgentAction::Install(plan) => {
                    let version = env!("CARGO_PKG_VERSION");
                    let target = plan.target();
                    let platform = plan.platform();
                    area = area.child(
                        div()
                            .font_family(MONO_FONT)
                            .text_color(self.theme.text)
                            .child(format!("{target}  ·  {platform}  ·  v{version}")),
                    );
                    L10n::pick(
                        lang,
                        "Fleet установит агент по SSH. Мониторинг можно включить отдельно.",
                        "Fleet will install the agent over SSH. You can start monitoring separately.",
                    )
                }
                AgentAction::Stop => L10n::pick(
                    lang,
                    "Мониторинг отключится для всех клиентов этой учётной записи. Задачи продолжат работу.",
                    "Monitoring will stop for all clients of this account. Jobs will keep running.",
                ),
                AgentAction::Restart => L10n::pick(
                    lang,
                    "Все клиенты этой учётной записи подключатся заново. Задачи продолжат работу.",
                    "All clients of this account will reconnect. Jobs will keep running.",
                ),
                _ => L10n::pick(
                    lang,
                    "Агент запустится и будет включаться при подключении клиентов.",
                    "The agent will start now and when clients connect.",
                ),
            };
            return area
                .child(format!("{} · {message}", self.ctrl.title(self.name)))
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(self.button(
                            "agent-cancel",
                            L10n::pick(lang, "Отмена", "Cancel"),
                            AgentIntent::Cancel,
                        ))
                        .child(self.button(
                            "agent-confirm",
                            action_label(lang, action),
                            AgentIntent::Confirm,
                        )),
                );
        }
        let mut buttons = div().flex().items_center().gap(px(6.)).child(self.button(
            "agent-refresh",
            action_label(lang, &AgentAction::Status),
            AgentIntent::Inspect,
        ));
        if let Some(error) = &agent.error {
            area = area.child(div().text_color(self.theme.orange.fg).child(error.clone()));
        }
        if let Some(status) = &agent.status {
            if !status.installed {
                let message = if let Some(plan) = &status.installer {
                    let action = AgentAction::Install(plan.clone());
                    buttons = buttons.child(self.button(
                        "agent-install",
                        action_label(lang, &action),
                        AgentIntent::Request(action),
                    ));
                    L10n::pick(
                        lang,
                        "Агент не установлен. Машина уже может выполнять задачи по SSH.",
                        "No agent installed. This worker can already run jobs over SSH.",
                    )
                } else if matches!(
                    status.platform.as_deref(),
                    Some("linux-x86_64" | "macos-arm64")
                ) {
                    L10n::pick(
                        lang,
                        "В этой сборке нет нужного агента. Установите полную сборку Fleet или используйте SSH.",
                        "This build lacks the required agent. Install the full Fleet package or use SSH.",
                    )
                } else {
                    L10n::pick(
                        lang,
                        "Fleet устанавливает агент на Linux x86_64 и Mac с Apple Silicon. Для этой машины доступен SSH.",
                        "Agent installation supports Linux x86_64 and Apple Silicon Macs. SSH is still available.",
                    )
                };
                return area.child(message).child(buttons);
            }
            let state = if status.running {
                L10n::pick(lang, "Работает", "Running")
            } else if status.enabled {
                L10n::pick(lang, "Ждёт подключения", "Waiting for connection")
            } else {
                L10n::pick(lang, "Остановлен", "Stopped")
            };
            let installed = status.installed_version.as_deref().unwrap_or("—");
            let mut details = format!(
                "{} · {} {}",
                state,
                L10n::pick(lang, "Установлен", "Installed"),
                installed
            );
            if let Some(version) = status.version.as_deref().filter(|v| *v != installed) {
                details.push_str(&format!(
                    " · {} {version}",
                    L10n::pick(lang, "Активная версия", "Running version")
                ));
            }
            if let Some(pid) = status.pid {
                details.push_str(&format!(" · PID {pid}"));
            }
            if let Some(count) = status.subscribers {
                details.push_str(&format!(
                    " · {} {count}",
                    L10n::pick(lang, "Подключения", "Connections")
                ));
            }
            area = area.child(details);
            let operation = if status.running {
                AgentAction::Restart
            } else {
                AgentAction::Start
            };
            buttons = buttons.child(self.button(
                "agent-start",
                action_label(lang, &operation),
                AgentIntent::Request(operation),
            ));
            if status.enabled || status.running {
                buttons = buttons.child(self.button(
                    "agent-stop",
                    action_label(lang, &AgentAction::Stop),
                    AgentIntent::Request(AgentAction::Stop),
                ));
            }
        }
        area.child(buttons)
    }
}

fn mode(lang: Language, worker: Option<&WorkerStatus>) -> &'static str {
    match worker {
        Some(w) if w.connected && w.rpc => L10n::pick(lang, "Общий канал", "Shared channel"),
        Some(w) if w.connected => L10n::pick(lang, "Только опрос", "Monitoring only"),
        Some(w) if connecting(w) => L10n::pick(lang, "Подключение…", "Connecting…"),
        Some(w) if w.last_try_ms.is_some() => L10n::pick(lang, "Нет связи", "Offline"),
        _ => L10n::pick(lang, "Прямой SSH", "Direct SSH"),
    }
}

fn connecting(w: &WorkerStatus) -> bool {
    w.retries == 0 && w.age_ms.is_none() && w.last_try_ms.is_none()
}

/// The time since the last reading, or since the last attempt to reach the worker.
fn age(lang: Language, w: &WorkerStatus) -> String {
    let (ms, tried) = match (w.age_ms, w.last_try_ms) {
        (Some(ms), _) if w.connected => (ms, ""),
        (_, Some(ms)) => (ms, L10n::pick(lang, "попытка ", "tried ")),
        _ => return String::new(),
    };
    let seconds = decimal(lang, ms as f64 / 1000.);
    format!("{tried}{seconds} {}", L10n::pick(lang, "с назад", "s ago"))
}

#[cfg(test)]
mod tests {
    use super::{Language, WorkerStatus, age, mode};

    #[test]
    fn an_unreachable_worker_shows_its_last_attempt() {
        let mut row = serde_json::json!({"name":"w1","connected":false,"updates":1,"retries":2,
            "age_ms":null,"agent_version":null,"error":"no answer","last_try_ms":1500});
        let w: WorkerStatus = serde_json::from_value(row.clone()).unwrap();
        for (lang, text, tried) in [
            (Language::Ru, "Нет связи", "попытка 1,5 с назад"),
            (Language::En, "Offline", "tried 1.5 s ago"),
        ] {
            assert_eq!(
                (mode(lang, Some(&w)), age(lang, &w).as_str()),
                (text, tried)
            );
        }
        // The first stream can go silent after the greeting of the agent.
        row["retries"] = 0.into();
        let w: WorkerStatus = serde_json::from_value(row.clone()).unwrap();
        assert_eq!(mode(Language::En, Some(&w)), "Offline");
        row["last_try_ms"] = serde_json::Value::Null;
        for (retries, text) in [(0, "Connecting…"), (2, "Direct SSH")] {
            row["retries"] = retries.into();
            let w: WorkerStatus = serde_json::from_value(row.clone()).unwrap();
            assert_eq!(mode(Language::En, Some(&w)), text);
            assert_eq!(age(Language::En, &w), "");
        }
    }
}
