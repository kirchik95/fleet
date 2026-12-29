//! A check is explicit, short-lived and advisory. Only the user can change the target.
mod forecast;
use super::*;
use crate::views::number;
use fleet_core::{
    cli::{MeasuredPick, PickCandidate, PickOutcome, PickPreview},
    monitor::PickRejection,
};
use std::{
    rc::Rc,
    time::{Duration, Instant},
};

pub(super) struct Panel {
    request: Rc<RunTaskRequest>,
    workers: Vec<(String, String, bool)>,
    state: State,
    show_stages: bool,
    expiry: Option<Task<()>>,
}

const CHECK_TTL: Duration = Duration::from_secs(60);

enum State {
    Estimate,
    Pending {
        _delivery: Task<()>,
        process: tokio::task::AbortHandle,
    },
    Failed(Option<anyhow::Error>),
    Checked(PickPreview, Instant),
}

impl Drop for Panel {
    fn drop(&mut self) {
        if let State::Pending { process, .. } = &self.state {
            process.abort();
        }
    }
}

impl RunTaskFormState {
    pub(in crate::views) fn clear_reasons(&mut self) {
        self.reasons = None;
    }

    pub(in crate::views) fn discard_stale_reasons(&mut self, ctrl: &FleetController, cx: &App) {
        if self.forecast_choice.is_some() && !self.build_request(cx).forecast_choice {
            self.clear_forecast_choice();
        }
        if ctrl.active_modal != ActiveModal::RunTask {
            self.forecast_map = None;
            self.scroll.set_offset(Point::default());
        }
        if let Some(panel) = &self.reasons
            && (ctrl.active_modal != ActiveModal::RunTask
                || self.templates.open
                || ctrl.busy_action
                || ctrl.last_error.is_some()
                || self.project.error(ctrl.language).is_some()
                || *panel.request != self.build_request(cx)
                || !panel
                    .workers
                    .iter()
                    .map(|(name, ssh, denied)| (name, ssh, *denied))
                    .eq(ctrl
                        .hosts
                        .iter()
                        .map(|h| (&h.name, &h.ssh, self.project.denied(h))))
                || panel.expired()
                || (self.forecast_map.is_some() && self.forecast_for_map(ctrl, cx).is_none()))
        {
            self.clear_reasons();
        }
    }

    pub(in crate::views) fn checked_host(&self, request: &RunTaskRequest) -> Option<&str> {
        let panel = self.reasons.as_ref()?;
        if let State::Checked(preview, _) = &panel.state
            && !panel.expired()
            && *panel.request == *request
        {
            return preview.host.as_deref();
        }
        None
    }

    #[cfg(all(test, feature = "screenshots"))]
    pub(in crate::views) fn expire_forecast(&mut self) {
        if let Some(panel) = &mut self.reasons
            && let State::Checked(_, at) = &mut panel.state
        {
            *at = Instant::now() - CHECK_TTL;
        }
    }
}

impl MainWindowView {
    pub(super) fn check_worker_choice(&mut self, cx: &mut Context<Self>) {
        let ctrl = self.controller.read(cx);
        let form = &self.run_form;
        if ctrl.active_modal != ActiveModal::RunTask
            || form.forecast_map.is_some()
            || form.templates.open
            || form.target_host != "auto"
            || ctrl.busy_action
            || !preview_available(ctrl, &form.requirements(cx), &form.project)
        {
            return;
        }
        let request = Rc::new(form.build_request(cx));
        let mut panel = Panel::new(request.clone(), State::Estimate, &ctrl.hosts, &form.project);
        // Explicit sync destinations use a separate picker before fleet run.
        if !request.cmd.trim().is_empty()
            && (!form.sync_before_run
                || (request.sync_local_dir.is_some() && request.cwd.trim().is_empty()))
        {
            let work = ctrl.check_worker_choice((*request).clone());
            let process = work.abort_handle();
            let key = request;
            let delivery = cx.spawn(async move |this, cx| {
                let result = work.await.ok();
                let _ = this.update(cx, |view, cx| {
                    view.run_form
                        .discard_stale_reasons(view.controller.read(cx), cx);
                    if let Some(panel) = &mut view.run_form.reasons
                        && Rc::ptr_eq(&panel.request, &key)
                    {
                        panel.state = match result {
                            Some(Ok(data)) if panel.known_workers(&data) => {
                                // Even when polling is paused, retire the checked choice.
                                panel.expiry = Some(cx.spawn(async move |this, cx| {
                                    cx.background_executor().timer(CHECK_TTL).await;
                                    let _ = this.update(cx, |_, cx| cx.notify());
                                }));
                                State::Checked(data, Instant::now())
                            }
                            Some(Err(error)) => State::Failed(Some(error)),
                            _ => State::Failed(None),
                        };
                        cx.notify();
                    }
                });
            });
            panel.state = State::Pending {
                _delivery: delivery,
                process,
            };
        }
        self.run_form.reasons = Some(panel);
        cx.notify();
    }

    #[cfg(feature = "screenshots")]
    pub(crate) fn fill_choice_example(
        &mut self,
        forecast: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.fill_example(window, cx);
        let form = &mut self.run_form;
        for input in [&form.cwd_input, &form.locks_input] {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
        let req = form.requirements(cx);
        let hosts = &self.controller.read(cx).hosts;
        let preview = PickPreview {
            host: req.pick(hosts).ok().map(|h| h.name.clone()),
            details: Some(fleet_core::cli::PickDetails {
                candidates: hosts
                    .iter()
                    .map(|h| PickCandidate::evaluate(&req, h))
                    .collect(),
                measured: None,
            }),
            forecast: forecast.then(forecast::example),
        };
        let mut panel = Panel::new(
            Rc::new(form.build_request(cx)),
            State::Checked(preview, Instant::now()),
            hosts,
            &form.project,
        );
        panel.show_stages = forecast;
        form.reasons = Some(panel);
    }
}

impl Panel {
    fn new(
        request: Rc<RunTaskRequest>,
        state: State,
        hosts: &[HostStatus],
        project: &ProjectAccess,
    ) -> Self {
        let workers = hosts
            .iter()
            .map(|h| (h.name.clone(), h.ssh.clone(), project.denied(h)))
            .collect();
        Self {
            request,
            state,
            workers,
            show_stages: false,
            expiry: None,
        }
    }

    fn expired(&self) -> bool {
        matches!(&self.state, State::Checked(_, at) if at.elapsed() >= CHECK_TTL)
    }

    // A worker name may have been removed or replaced since the last dashboard poll.
    // Never use an unknown name from the CLI as a label or a navigation target.
    fn known_workers(&self, preview: &PickPreview) -> bool {
        let known = |name: &String| self.workers.iter().any(|(worker, ..)| worker == name);
        preview.host.as_ref().is_none_or(known)
            && preview
                .details
                .as_ref()
                .is_none_or(|details| details.candidates.iter().all(|row| known(&row.host)))
    }

    pub(super) fn hint(&self, ctrl: &FleetController) -> Option<String> {
        let lang = ctrl.language;
        Some(match &self.state {
            State::Estimate => return None,
            State::Pending { .. } => L10n::pick(lang, "Проверка…", "Checking…").into(),
            State::Failed(_) => L10n::pick(lang, "Проверка не удалась", "Check failed").into(),
            State::Checked(preview, _) => match &preview.host {
                Some(name) => format!(
                    "{} → {}",
                    L10n::pick(lang, "Проверка", "Checked"),
                    ctrl.title(name)
                ),
                None => L10n::pick(lang, "Нет подходящих машин", "No eligible workers").into(),
            },
        })
    }

    pub(super) fn render(
        &self,
        form: &RunTaskFormState,
        ctrl: &FleetController,
        theme: &FleetTheme,
        cx: &Context<MainWindowView>,
    ) -> Option<Div> {
        let lang = ctrl.language;
        let panel = design::panel(theme).gap(px(7.));
        let (title, preview) = match &self.state {
            State::Estimate => return None,
            State::Pending { .. } => {
                return Some(panel.child(design::hint(
                    L10n::pick(
                        lang,
                        "Fleet проверяет машины без запуска задачи…",
                        "Checking workers without starting a job…",
                    ),
                    theme,
                )));
            }
            State::Failed(Some(error)) if error.is::<fleet_core::cli::MeasuredUnavailable>() => (
                L10n::pick(
                    lang,
                    "Чтобы учитывать время прошлых запусков, обновите Fleet CLI до версии 0.29.0 или новее.",
                    "Update Fleet CLI to 0.29.0 or later to use past run times.",
                )
                .to_owned(),
                None,
            ),
            State::Failed(error) => (
                if error.as_ref().is_some_and(|e| e.is::<std::io::Error>()) {
                    L10n::pick(
                        lang,
                        "Не удалось вызвать Fleet CLI.",
                        "Could not run Fleet CLI.",
                    )
                } else {
                    L10n::pick(
                        lang,
                        "Fleet не смог проверить выбор машины.",
                        "Fleet could not check the worker choice.",
                    )
                }
                .to_owned(),
                None,
            ),
            State::Checked(data, _) => {
                let title = match &data.host {
                    Some(name) => format!(
                        "{} · {}",
                        L10n::pick(lang, "Предварительный выбор", "Provisional choice"),
                        ctrl.title(name)
                    ),
                    None => L10n::pick(
                        lang,
                        "Сейчас ни одна машина не подходит",
                        "No worker qualifies right now",
                    )
                    .to_owned(),
                };
                (title, Some(data))
            }
        };
        let panel = panel.child(
            div()
                .flex()
                .gap(px(10.))
                .items_center()
                .child(design::label(title, theme).flex_1().min_w_0().truncate())
                .child(
                    design::hint(L10n::pick(lang, "Проверить ещё раз", "Check again"), theme)
                        .id("check-worker-again")
                        .debug_selector(|| "check-worker-again".into())
                        .flex_shrink_0()
                        .text_color(theme.blue.fg)
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| this.check_worker_choice(cx))),
                ),
        );
        let Some(preview) = preview else {
            return Some(panel);
        };
        let Some(details) = &preview.details else {
            return Some(panel.child(design::hint(
                L10n::pick(
                    lang,
                    "CLI не сообщил причины. При запуске Fleet проверит машины заново.",
                    "The CLI returned no details. Fleet will check workers again at launch.",
                ),
                theme,
            )));
        };
        let winner = details
            .candidates
            .iter()
            .find(|row| Some(&row.host) == preview.host.as_ref());
        let alternatives = details
            .candidates
            .iter()
            .filter(|row| Some(&row.host) != preview.host.as_ref());
        let note = if preview.host.is_none() {
            L10n::pick(
                lang,
                "При запуске Fleet проверит машины заново.",
                "Fleet will check workers again at launch.",
            )
        } else if matches!(details.measured, Some(MeasuredPick::Faster { .. })) {
            L10n::pick(
                lang,
                "При запуске Fleet проверит машины и историю заново.",
                "Fleet will check workers and run history again at launch.",
            )
        } else {
            L10n::pick(
                lang,
                "В одной группе Fleet выбирает меньшую оценку. При запуске Fleet проверит машины заново.",
                "Within each group, lower scores win. Fleet will check workers again at launch.",
            )
        };
        Some(
            panel
                .children(self.forecast_panel(form, ctrl, theme, cx))
                .children(winner.into_iter().chain(alternatives).map(|row| {
                    let selected = Some(&row.host) == preview.host.as_ref();
                    let name = row.host.clone();
                    let reason = describe(lang, row, winner, details.measured.as_ref());
                    div()
                        .id(format!("run-inspect-{name}"))
                        .flex()
                        .gap(px(10.))
                        .py(px(3.))
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.surface_hover))
                        .child(
                            design::hint(format!("{} ↗", ctrl.title(&name)), theme)
                                .w(px(120.))
                                .flex_shrink_0()
                                .truncate()
                                .text_color(theme.blue.fg),
                        )
                        .child(
                            design::hint(reason, theme)
                                .flex_1()
                                .min_w_0()
                                .when(selected, |el| el.text_color(theme.green.fg)),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.inspect_candidate(&name, window, cx)
                        }))
                }))
                .children(
                    details
                        .measured
                        .as_ref()
                        .map(|m| design::hint(m.message(lang), theme)),
                )
                .child(design::hint(note, theme)),
        )
    }
}

fn describe(
    lang: Language,
    row: &PickCandidate,
    winner: Option<&PickCandidate>,
    measured: Option<&MeasuredPick>,
) -> String {
    use PickOutcome::*;
    let text = |ru, en| L10n::pick(lang, ru, en);
    match &row.outcome {
        Ambiguous => text(
            "Имя совпадает с псевдонимом другой машины",
            "Ambiguous worker name",
        )
        .into(),
        MissingRequirements | Rejected(PickRejection::Missing(_)) => text(
            "Не выполнены требования проекта",
            "Missing project requirements",
        )
        .into(),
        ResourceBusy | Rejected(PickRejection::Resource(_)) => {
            text("Ресурс занят", "Resource in use").into()
        }
        Rejected(reason) => crate::selection::rejection(lang, reason),
        Eligible {
            score,
            group,
            used,
            max,
            load,
            cores,
            affinity,
            images_ready,
        } => {
            let selected = winner.is_some_and(|other| other.host == row.host);
            let rank = match winner.map(|w| &w.outcome) {
                _ if selected => text("Оценка", "Score"),
                Some(Eligible {
                    group: priority, ..
                }) if group > priority => text("Запасная группа", "Fallback group"),
                _ if matches!(measured, Some(MeasuredPick::Faster { standard_host, .. }) if standard_host == &row.host) => {
                    text("Обычный выбор", "Standard choice")
                }
                _ if matches!(measured, Some(MeasuredPick::Faster { .. })) => {
                    text("Подходит", "Eligible")
                }
                Some(Eligible { score: best, .. }) if score == best => {
                    text("Равные оценки, ниже в списке", "Tied, later in catalog")
                }
                _ => text("Оценка выше", "Higher score"),
            };
            let score = number(lang, format_args!("{score:.2}"));
            let separator = if selected { " " } else { " · " };
            let mut line = format!(
                "{rank}{separator}{score} · {} {used}/{max}",
                text("занято", "slots used")
            );
            if selected {
                let load = number(lang, format_args!("{load:.2}"));
                line.push_str(&format!(" · {} {load}/{cores}", text("нагрузка", "load")));
            }
            if *affinity {
                line.push_str(text(" · есть копия проекта", " · project copy present"));
            }
            if *images_ready {
                line.push_str(text(" · образы готовы", " · images ready"));
            }
            line
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Language, MeasuredPick, PickCandidate, PickOutcome, PickRejection, describe};

    #[test]
    fn lower_score_does_not_override_priority_or_historical_evidence() {
        let candidate = |name: &str, score, group| PickCandidate {
            host: name.into(),
            outcome: PickOutcome::Eligible {
                score,
                group,
                used: 0,
                max: 2,
                load: 0.5,
                cores: 4,
                affinity: false,
                images_ready: false,
            },
        };
        let selected = candidate("a", 1.25, 0);
        let fallback = candidate("b", 0.5, 1);
        let ordinary = candidate("c", 1., 0);
        let measured = MeasuredPick::Faster {
            standard_host: "c".into(),
            standard_s: 48,
            selected_s: 21,
        };
        for (lang, score, second, base) in [
            (Language::En, "1.25", "Fallback group", "Standard choice"),
            (Language::Ru, "1,25", "Запасная группа", "Обычный выбор"),
        ] {
            let label = |row| describe(lang, row, Some(&selected), Some(&measured));
            assert!(label(&selected).contains(score));
            assert!(label(&fallback).contains(second));
            assert!(label(&ordinary).contains(base));
            assert!(measured.message(lang).contains("21"));
            let private = PickCandidate {
                host: "d".into(),
                outcome: PickOutcome::Rejected(PickRejection::Resource("private".into())),
            };
            assert!(!label(&private).contains("private"));
        }
    }
}
