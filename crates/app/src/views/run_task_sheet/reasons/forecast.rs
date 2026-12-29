use super::*;
use crate::views::duration;
use fleet_core::{cli::Forecast, monitor::daemon::statistics::ForecastConfidence};

impl RunTaskFormState {
    // Both views read the same checked request. The map never caches a second
    // recommendation or starts another dry run.
    pub(in crate::views) fn forecast_for_map(
        &self,
        ctrl: &FleetController,
        cx: &App,
    ) -> Option<MapForecast<'_>> {
        let panel = self.reasons.as_ref()?;
        if !panel.current(self, ctrl, cx) {
            return None;
        }
        let State::Checked(preview, _) = &panel.state else {
            return None;
        };
        let forecast = preview.forecast.as_ref()?;
        let auto = preview.host.as_deref()?;
        let recommended = forecast.recommended.as_deref()?;
        let total = |name| {
            forecast
                .workers
                .iter()
                .find(|row| row.host == name)?
                .estimate
                .as_ref()
                .map(|e| e.total_ms)
        };
        Some(MapForecast {
            auto,
            auto_ms: total(auto)?,
            recommended,
            recommended_ms: total(recommended)?,
            savings_ms: forecast.savings_ms?,
        })
    }
}

impl Panel {
    // Recheck the live form and admission constraints on click as well as on
    // render. A poll can fill a slot between the dry run and the user's choice.
    fn current(&self, form: &RunTaskFormState, ctrl: &FleetController, cx: &App) -> bool {
        let State::Checked(preview, _) = &self.state else {
            return false;
        };
        let (Some(forecast), Some(details)) = (&preview.forecast, &preview.details) else {
            return false;
        };
        if self.expired() || form.target_host != "auto" || !form.ready(ctrl, cx) {
            return false;
        }
        let req = form.requirements(cx);
        forecast.workers.iter().all(|row| {
            let Some(host) = ctrl.hosts.iter().find(|h| h.name == row.host) else {
                return false;
            };
            let compared = forecast.recommended.as_ref().is_some_and(|recommended| {
                recommended == &row.host || preview.host.as_ref() == Some(&row.host)
            });
            (!compared || free_for_forecast(host))
                && unavailable(host, ctrl.language, &req, &form.project).is_none()
                && req.evaluate(host).is_ok()
                && details.candidates.iter().any(|candidate| {
                    candidate.host == row.host
                        && matches!(candidate.outcome, PickOutcome::Eligible { group, .. }
                            if req.group_priority(&host.capabilities) == Some(group))
                })
        })
    }

    pub(super) fn forecast_panel(
        &self,
        form: &RunTaskFormState,
        ctrl: &FleetController,
        t: &FleetTheme,
        cx: &Context<MainWindowView>,
    ) -> Option<Div> {
        let State::Checked(preview, _) = &self.state else {
            return None;
        };
        let forecast = preview.forecast.as_ref()?;
        let l = ctrl.language;
        let text = |ru, en| L10n::pick(l, ru, en);
        let has_estimates = forecast.workers.iter().any(|row| row.estimate.is_some());
        if forecast
            .workers
            .iter()
            .all(|row| row.statistics_unavailable)
        {
            return Some(
                design::hint(
                    text(
                        "Fleet не смог прочитать локальную статистику. Повторите проверку.",
                        "Fleet could not read local statistics. Check again.",
                    ),
                    t,
                )
                .text_color(t.amber.fg)
                .debug_selector(|| "forecast-unavailable".into()),
            );
        }
        if !has_estimates
            && !forecast.workers.iter().any(|w| w.cache_state.is_some())
            && !forecast
                .workers
                .iter()
                .any(|row| row.statistics_unavailable)
        {
            return Some(
                design::hint(
                    text(
                        "Для прогноза нужны хотя бы три похожих успешных запуска на машине.",
                        "A forecast needs at least three similar successful runs on a worker.",
                    ),
                    t,
                )
                .debug_selector(|| "forecast-empty".into()),
            );
        }
        if !self.current(form, ctrl, cx) {
            return Some(
                design::hint(
                    text(
                        "Условия изменились. Проверьте выбор машины ещё раз.",
                        "Conditions changed. Check the worker selection again.",
                    ),
                    t,
                )
                .text_color(t.amber.fg)
                .debug_selector(|| "forecast-stale".into()),
            );
        }

        let advice = forecast.recommended.as_ref().zip(forecast.savings_ms);
        let heading = if let Some((name, savings)) = advice {
            let host = ctrl.title(name);
            let delta = duration(savings, l);
            match l {
                Language::Ru => format!("Рекомендуем {host} · на {delta} быстрее"),
                Language::En => format!("Recommended · {host} · {delta} faster"),
            }
        } else if !has_estimates
            && forecast
                .workers
                .iter()
                .any(|w| w.cache_state.is_some_and(|s| !s.known()))
        {
            text("Прогноз пока недоступен", "Forecast unavailable").into()
        } else if !has_estimates {
            text(
                "Для прогноза нужны три похожих успешных запуска",
                "A forecast needs three similar successful runs",
            )
            .into()
        } else {
            text("Прогноз до завершения", "Estimated time to completion").into()
        };
        let mut header = row().child(
            design::label(heading, t)
                .flex_1()
                .min_w_0()
                .when(advice.is_some(), |title| title.text_color(t.green.fg)),
        );
        if let Some((name, _)) = advice
            && !self.request.prefer_measured
        {
            let label = format!("{} {}", text("Выбрать", "Choose"), ctrl.title(name));
            let key = self.request.clone();
            header = header.child(
                design::button("forecast-choose", Action::Secondary, t)
                    .debug_selector(|| "forecast-choose".into())
                    .h(px(28.))
                    .px(px(10.))
                    .text_size(px(12.))
                    .child(div().max_w(px(210.)).truncate().child(label))
                    .on_click(cx.listener(move |view, event: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        if event.click_count() == 1 {
                            view.choose_forecast(&key, l, cx);
                        }
                    })),
            );
        }
        let selected = preview.host.as_deref()?;
        let key = self.request.clone();
        let panel = div()
            .flex().flex_col().gap(px(5.))
            .bg(t.surface_subtle).rounded(px(8.)).p(px(10.))
            .child(header)
            .when(advice.is_some() && self.request.prefer_measured, |panel| {
                panel.child(design::hint(text(
                    "Настройка «Учитывать время прошлых запусков» работает только в режиме «Авто». Fleet создаст отдельную копию проекта.",
                    "Use past run times requires Auto mode. Fleet will use an isolated copy of the project.",
                ), t).debug_selector(|| "forecast-auto-only".into()))
            })
            .when(has_estimates, |panel| panel.child(row().text_color(t.text_secondary)
                .child(name_cell(text("Машина", "Worker")))
                .child(cell(88., text("Прогноз", "Estimate")))
                .child(cell(164., text("Диапазон", "Range")))
                .child(cell(66., text("Запуски", "Runs")))
                .child(cell(94., text("Надёжность", "Confidence")))))
            .children(forecast.workers.iter().enumerate().map(|(index, worker)| {
                let name = ctrl.title(&worker.host);
                let label = if worker.host == selected {
                    format!("{name} · {}", text("Авто", "Auto"))
                } else {
                    name.to_owned()
                };
                let line = row()
                    .when(Some(&worker.host) == forecast.recommended.as_ref(), |r| r.text_color(t.green.fg))
                    .child(name_cell(label));
                let with_cache = |line: Div| {
                    if let Some(hint) = worker.cache_hint(l) {
                        div().flex().flex_col().child(line).child(
                            design::hint(hint, t).text_size(px(11.))
                                .debug_selector(move || format!("forecast-cache-{index}"))
                        )
                    } else {
                        line
                    }
                };
                let Some(e) = &worker.estimate else {
                    if worker.statistics_unavailable {
                        return with_cache(line.child(design::hint(text(
                            "Локальная статистика недоступна", "Local statistics unavailable",
                        ), t).text_color(t.amber.fg).w(px(430.))
                            .debug_selector(move || format!("forecast-unavailable-{index}"))));
                    }
                    let reason = if worker.cache_state.is_some_and(|s| !s.known()) {
                        text("Нет прогноза", "No forecast")
                    } else {
                        text("Мало данных", "Too few runs")
                    };
                    return with_cache(line.child(design::hint(reason, t).w(px(430.))));
                };
                let confidence = e.confidence();
                let ink = match confidence {
                    ForecastConfidence::High => t.green.fg,
                    ForecastConfidence::Medium => t.text,
                    ForecastConfidence::Low => t.amber.fg,
                };
                with_cache(line.child(cell(88., duration(e.total_ms, l)).font_weight(FontWeight::SEMIBOLD))
                    .child(cell(164., format!("{} – {}", duration(e.low_ms, l), duration(e.high_ms, l))))
                    .child(cell(66., e.samples.to_string()))
                    .child(cell(94., confidence_label(confidence, l))
                        .text_color(ink)
                        .debug_selector(move || format!("forecast-confidence-{index}"))))
            }))
            .when(has_estimates, |panel| panel.child(design::hint(text(
                "Средняя — от 5 запусков, высокая — от 8. Большой разброс снижает оценку. Шаг замера на машине — 1 с.",
                "Medium requires 5 runs or more and high requires 8. A wider range lowers confidence. Worker times use whole seconds.",
            ), t).text_size(px(11.)).debug_selector(|| "forecast-confidence-note".into())))
            .when(has_estimates, |panel| panel.child(row().justify_between().child(
                design::hint(if self.show_stages {
                    text("Скрыть этапы", "Hide stages")
                } else {
                    text("Сравнить этапы", "Compare stages")
                }, t)
                .id("forecast-toggle")
                .debug_selector(|| "forecast-toggle".into())
                .cursor_pointer().text_color(t.blue.fg)
                .on_click(cx.listener(move |view, _, _, cx| {
                    if let Some(panel) = &mut view.run_form.reasons
                        && Rc::ptr_eq(&panel.request, &key) {
                        panel.show_stages = !panel.show_stages;
                        cx.notify();
                    }
                })),
            ).when(advice.is_some(), |row| {
                let key = self.request.clone();
                let label = text("На схеме", "Show on map");
                row.child(div()
                    .id("forecast-map")
                    .debug_selector(|| "forecast-map".into())
                    .role(Role::Button)
                    .aria_label(label)
                    .aria_keyshortcuts("Meta+Shift+M")
                    .flex().items_center().gap(px(6.))
                    .cursor_pointer()
                    .child(design::hint(label, t).text_color(t.blue.fg))
                    .child(design::hint("⌘⇧M", t).text_size(px(11.)))
                    .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        if event.click_count() == 1
                            && view.run_form.reasons.as_ref().is_some_and(|p| Rc::ptr_eq(&p.request, &key))
                            && view.controller.read(cx).language == l
                        {
                            view.open_forecast_map(window, cx);
                        }
                    })))
            })))
            .when(has_estimates && self.show_stages, |panel| panel.child(stages(forecast, ctrl, t)));
        Some(panel)
    }
}

impl MainWindowView {
    fn choose_forecast(
        &mut self,
        key: &Rc<RunTaskRequest>,
        language: Language,
        cx: &mut Context<Self>,
    ) {
        let ctrl = self.controller.read(cx);
        let form = &mut self.run_form;
        form.discard_stale_reasons(ctrl, cx);
        if let Some(panel) = &form.reasons
            && form.forecast_map.is_none()
            && Rc::ptr_eq(&panel.request, key)
            && ctrl.language == language
            && !key.prefer_measured
            && panel.current(form, ctrl, cx)
            && let State::Checked(preview, _) = &panel.state
            && let Some(host) = preview
                .forecast
                .as_ref()
                .and_then(|f| f.recommended.clone())
        {
            form.set_target(host, Some(key.clone()));
            form.prefer_measured = false;
            form.clear_reasons();
        }
        cx.notify();
    }
}

fn row() -> Div {
    div()
        .flex()
        .gap(px(6.))
        .items_center()
        .text_size(px(12.))
        .line_height(px(16.))
}

fn confidence_label(confidence: ForecastConfidence, lang: Language) -> &'static str {
    match confidence {
        ForecastConfidence::Low => L10n::pick(lang, "Низкая", "Low"),
        ForecastConfidence::Medium => L10n::pick(lang, "Средняя", "Medium"),
        ForecastConfidence::High => L10n::pick(lang, "Высокая", "High"),
    }
}

fn name_cell(label: impl Into<SharedString>) -> Div {
    div().flex_1().min_w_0().truncate().child(label.into())
}

fn cell(width: f32, label: impl Into<SharedString>) -> Div {
    div()
        .w(px(width))
        .flex_shrink_0()
        .truncate()
        .child(label.into())
}

fn stages(forecast: &Forecast, ctrl: &FleetController, t: &FleetTheme) -> Div {
    let l = ctrl.language;
    let text = |ru, en| L10n::pick(l, ru, en);
    let value = |ms: Option<u64>| ms.map_or_else(|| "—".into(), |ms| duration(ms, l));
    let has_setup = forecast
        .workers
        .iter()
        .any(|w| w.estimate.as_ref().is_some_and(|e| e.setup_ms.is_some()));
    div().flex().flex_col().gap(px(4.)).border_t_1().border_color(t.border).pt(px(6.))
        .debug_selector(|| "forecast-stages".into())
        .child(row().text_color(t.text_secondary)
            .child(name_cell(text("Машина", "Worker")))
            .child(cell(66., text("Выбор", "Selection")))
            .child(cell(72., text("Ожидание", "Wait")))
            .child(cell(88., text("Копирование", "Sync")))
            .child(cell(68., text("Отправка", "Submit")))
            .child(cell(82., text("На машине", "Execution")))
            .when(has_setup, |r| r.child(cell(80., text("Подготовка", "Setup")))))
        .children(forecast.workers.iter().filter_map(|worker| {
            let e = worker.estimate.as_ref()?;
            Some(row()
                .child(name_cell(ctrl.title(&worker.host).to_owned()))
                .child(cell(66., duration(e.select_ms, l)))
                .child(cell(72., duration(e.wait_ms, l)))
                .child(cell(88., value(e.sync_ms)))
                .child(cell(68., duration(e.submit_ms, l)))
                .child(cell(82., duration(e.worker_ms, l)))
                .when(has_setup, |r| r.child(cell(80., value(e.setup_ms)))))
        }))
        .child(design::hint(text(
            "Подготовка входит во время на машине. Сумма медиан этапов может отличаться от прогноза.",
            "Execution includes setup. Stage medians may not add up to the forecast.",
        ), t).text_size(px(11.)))
}

#[cfg(feature = "screenshots")]
pub(super) fn example() -> Forecast {
    use fleet_core::{
        cli::WorkerForecast,
        monitor::daemon::statistics::{CacheSignal, CacheState, TimeEstimate},
    };
    let worker = |host: &str, samples, seconds: u64, low, high| WorkerForecast {
        host: host.into(),
        cache_state: Some(CacheState {
            cargo: if host == "mini" {
                CacheSignal::Missing
            } else {
                CacheSignal::Present
            },
            images: CacheSignal::NotApplicable,
        }),
        statistics_unavailable: false,
        estimate: Some(TimeEstimate {
            samples,
            total_ms: seconds * 1000,
            low_ms: low,
            high_ms: high,
            select_ms: 400,
            wait_ms: 0,
            sync_ms: Some(1600),
            submit_ms: 1000,
            worker_ms: (seconds - 3) * 1000,
            setup_ms: None,
        }),
    };
    Forecast {
        workers: vec![
            worker("mini", 6, 75, 71_000, 80_000),
            worker("forge", 8, 50, 46_000, 54_000),
        ],
        recommended: Some("forge".into()),
        savings_ms: Some(25_000),
    }
}

#[cfg(test)]
mod tests {
    use super::{ForecastConfidence, Language, confidence_label};

    #[test]
    fn confidence_labels_are_qualitative_in_both_languages() {
        for (level, ru, en) in [
            (ForecastConfidence::Low, "Низкая", "Low"),
            (ForecastConfidence::Medium, "Средняя", "Medium"),
            (ForecastConfidence::High, "Высокая", "High"),
        ] {
            assert_eq!(confidence_label(level, Language::Ru), ru);
            assert_eq!(confidence_label(level, Language::En), en);
        }
    }
}
