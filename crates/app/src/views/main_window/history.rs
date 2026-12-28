//! Filter the current snapshot in this window only. Other consumers (logs, map,
//! repeat requests and notifications) always see the full history.
use super::{MainWindowView, overview::caller};
use crate::controller::FleetController;
use crate::theme::FleetTheme;
use crate::views::design;
use fleet_core::{HistoryJob, L10n, Language, cli::JobIssue};
use gpui_kit::component::{
    Sizable,
    button::Button,
    menu::{DropdownMenu, PopupMenuItem},
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Outcome {
    Success,
    Failed,
    TimedOut,
    Stopped,
}

impl Outcome {
    fn of(job: &HistoryJob) -> Self {
        match job.issue() {
            None => Self::Success,
            Some(JobIssue::Stopped) => Self::Stopped,
            Some(JobIssue::JobTimeout) => Self::TimedOut,
            Some(_) => Self::Failed,
        }
    }

    fn label(self, lang: Language) -> &'static str {
        match self {
            Self::Success => L10n::pick(lang, "Успешные", "Succeeded"),
            Self::Failed => L10n::pick(lang, "С ошибкой", "Failed"),
            Self::TimedOut => L10n::pick(lang, "По тайм-ауту", "Timed out"),
            Self::Stopped => L10n::pick(lang, "Остановленные", "Stopped"),
        }
    }
}

#[derive(Default, Eq, PartialEq)]
pub(super) struct Filters {
    project: Option<String>,
    host: Option<String>,
    agent: Option<String>,
    outcome: Option<Outcome>,
}

impl Filters {
    pub(super) fn active(&self) -> bool {
        self != &Self::default()
    }

    pub(super) fn matches(&self, job: &HistoryJob) -> bool {
        self.project.as_ref().is_none_or(|p| p == &job.project)
            && self.host.as_ref().is_none_or(|h| h == &job.host)
            && self
                .agent
                .as_deref()
                .is_none_or(|a| a == caller(&job.caller))
            && self.outcome.is_none_or(|o| o == Outcome::of(job))
    }
}

fn distinct(history: &[HistoryJob], key: fn(&HistoryJob) -> &str) -> Vec<String> {
    history
        .iter()
        .map(key)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(str::to_owned)
        .collect()
}

struct Toolbar<'a> {
    ctrl: &'a FleetController,
    theme: &'a FleetTheme,
    owner: WeakEntity<MainWindowView>,
}

impl Toolbar<'_> {
    fn menu<T: Clone + Eq + 'static>(
        &self,
        id: &'static str,
        name: &'static str,
        selected: Option<&T>,
        options: fn(&[HistoryJob]) -> Vec<T>,
        label: fn(&T, &FleetController) -> String,
        apply: fn(&mut Filters, Option<T>),
    ) -> Div {
        let t = self.theme;
        let text = selected
            .map(|v| label(v, self.ctrl))
            .unwrap_or_else(|| name.into());
        let hint = if selected.is_some() {
            format!("{name} · {text}")
        } else {
            text.clone()
        };
        let owner = self.owner.clone();
        let selected = selected.cloned();
        let button = Button::new(id)
            .small()
            .w_full()
            .h(px(28.))
            .label(text)
            .dropdown_caret(true)
            .accessibility_label(hint.clone())
            .tooltip(hint)
            .bg(t.surface)
            .border_color(t.border_strong)
            .text_color(t.text_secondary)
            .when(selected.is_some(), |b| {
                b.bg(t.amber.bg)
                    .border_color(t.amber.border)
                    .text_color(t.amber.fg)
            })
            .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _, cx| {
                // Build choices only when opened, from all rows, even if the
                // current combination has no matches after a status refresh.
                let Some(view) = owner.upgrade() else {
                    return menu;
                };
                let ctrl = view.read(cx).controller.read(cx);
                let mut menu = menu.scrollable(true).max_h(px(260.)).label(name);
                let all = L10n::pick(ctrl.language, "Все", "All");
                for value in
                    std::iter::once(None).chain(options(&ctrl.history).into_iter().map(Some))
                {
                    let text = value
                        .as_ref()
                        .map(|v| label(v, ctrl))
                        .unwrap_or_else(|| all.into());
                    let owner = owner.clone();
                    menu = menu.item(
                        PopupMenuItem::new(text)
                            .checked(selected == value)
                            .on_click(move |_, _, cx| {
                                let _ = owner.update(cx, |view, cx| {
                                    apply(&mut view.history_filters, value.clone());
                                    view.history_scroll.set_offset(Point::default());
                                    cx.notify();
                                });
                            }),
                    );
                }
                menu
            });
        div()
            .flex_1()
            .min_w_0()
            .debug_selector(move || id.into())
            .child(button)
    }
}

impl MainWindowView {
    #[cfg(feature = "screenshots")]
    pub(crate) fn show_history_filters_example(&mut self) {
        self.dock_height = Some(px(228.));
        self.history_filters.project = Some("catalog".into());
        self.history_filters.agent = Some("codex".into());
    }

    pub(super) fn history_toolbar(&self, theme: &FleetTheme, cx: &Context<Self>) -> Div {
        let ctrl = self.controller.read(cx);
        let lang = ctrl.language;
        let bar = Toolbar {
            ctrl,
            theme,
            owner: cx.weak_entity(),
        };
        let f = &self.history_filters;
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .px(px(16.))
            .pt(px(8.))
            .gap(px(8.))
            .child(bar.menu(
                "history-project",
                L10n::pick(lang, "Проект", "Project"),
                f.project.as_ref(),
                |rows| distinct(rows, |j| &j.project),
                |project, ctrl| {
                    if project.is_empty() {
                        L10n::pick(ctrl.language, "Без проекта", "No project").into()
                    } else {
                        project.clone()
                    }
                },
                |filters, value| filters.project = value,
            ))
            .child(bar.menu(
                "history-host",
                L10n::pick(lang, "Машина", "Machine"),
                f.host.as_ref(),
                |rows| distinct(rows, |j| &j.host),
                |host, ctrl| {
                    let title = ctrl.title(host);
                    if title == host {
                        host.clone()
                    } else {
                        format!("{title} · {host}")
                    }
                },
                |filters, value| filters.host = value,
            ))
            .child(bar.menu(
                "history-agent",
                L10n::pick(lang, "Агент", "Agent"),
                f.agent.as_ref(),
                |rows| distinct(rows, |j| caller(&j.caller)),
                |agent, _| agent.clone(),
                |filters, value| filters.agent = value,
            ))
            .child(bar.menu(
                "history-result",
                L10n::pick(lang, "Результат", "Result"),
                f.outcome.as_ref(),
                |_| {
                    vec![
                        Outcome::Success,
                        Outcome::Failed,
                        Outcome::TimedOut,
                        Outcome::Stopped,
                    ]
                },
                |result, ctrl| result.label(ctrl.language).into(),
                |filters, value| filters.outcome = value,
            ))
            .when(f.active(), |bar| {
                bar.child(
                    design::button("history-reset", design::Action::Secondary, theme)
                        .debug_selector(|| "history-reset".into())
                        .h(px(28.))
                        .px(px(10.))
                        .text_size(px(12.))
                        .child(L10n::pick(lang, "Сбросить", "Reset"))
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.history_filters = Filters::default();
                            view.history_scroll.set_offset(Point::default());
                            cx.notify();
                        })),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{Filters, HistoryJob, Outcome, caller, distinct};

    #[test]
    fn results_match_the_reason_shown_on_the_history_row() {
        let mut job = HistoryJob::default();
        assert_eq!(Outcome::of(&job), Outcome::Success);
        job.stopped = Some(true);
        assert_eq!(Outcome::of(&job), Outcome::Stopped);
        job.stopped = None;
        job.exit_code = 124;
        assert_eq!(Outcome::of(&job), Outcome::Failed);
        job.duration_s = 60;
        job.timeout_s = Some(60);
        assert_eq!(Outcome::of(&job), Outcome::TimedOut);
        job.timed_out = Some(false);
        assert_eq!(Outcome::of(&job), Outcome::Failed);
        job.timed_out = Some(true);
        assert_eq!(Outcome::of(&job), Outcome::TimedOut);
        job.stopped = Some(true);
        assert_eq!(Outcome::of(&job), Outcome::Stopped);
    }

    #[test]
    fn empty_project_is_a_choice_and_missing_caller_matches_user() {
        let job = HistoryJob {
            host: "studio".into(),
            ..Default::default()
        };
        let rows = [
            job.clone(),
            HistoryJob {
                caller: "user".into(),
                ..job.clone()
            },
            HistoryJob {
                caller: "codex".into(),
                ..job.clone()
            },
            HistoryJob {
                project: "api".into(),
                ..job.clone()
            },
            HistoryJob {
                host: "mini".into(),
                ..job.clone()
            },
            HistoryJob {
                exit_code: 1,
                ..job
            },
        ];
        assert_eq!(distinct(&rows, |j| caller(&j.caller)), ["codex", "user"]);
        assert_eq!(distinct(&rows, |j| &j.project), ["", "api"]);
        assert!(rows.iter().all(|job| Filters::default().matches(job)));
        let selected = Filters {
            host: Some("studio".into()),
            project: Some(String::new()),
            agent: Some("user".into()),
            outcome: Some(Outcome::Success),
        };
        assert_eq!(
            rows.each_ref().map(|j| selected.matches(j)),
            [true, true, false, false, false, false]
        );
    }
}
