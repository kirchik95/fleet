use crate::controller::FleetController;
use crate::theme::FleetTheme;
use crate::views::controls::{can_stop_job, modal_backdrop, modal_card};
use crate::views::design::{self, Action};
use fleet_core::{L10n, Language};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

pub(super) fn render(
    controller: &Entity<FleetController>,
    host: &str,
    job_id: &str,
    theme: &FleetTheme,
    cx: &App,
) -> AnyElement {
    let ctrl = controller.read(cx);
    let lang = ctrl.language;
    let machine = ctrl.hosts.iter().find(|h| h.name == host);
    let job = machine.and_then(|h| h.jobs.iter().find(|j| j.id == job_id));
    let enabled = job.is_some() && machine.is_some_and(|h| can_stop_job(ctrl, h, job_id));
    let shown = ctrl.title(host);
    let title = match lang {
        Language::Ru => format!("Остановить задачу на {shown}?"),
        Language::En => format!("Stop job on {shown}?"),
    };
    let detail = if ctrl.last_error.is_some() || !machine.is_some_and(|h| h.reachable) {
        L10n::pick(lang, "Нет связи с машиной", "Machine unavailable").to_string()
    } else if let Some(job) = job {
        let label = [&job.project, &job.label]
            .into_iter()
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" / ");
        let (m, s) = (job.elapsed_s / 60, job.elapsed_s % 60);
        let label = if label.is_empty() { job_id } else { &label };
        match lang {
            Language::Ru => format!("{label}  ·  В работе {m} мин {s} с"),
            Language::En => format!("{label}  ·  Running for {m}m {s}s"),
        }
    } else {
        L10n::pick(
            lang,
            "Задачи уже нет в списке запущенных",
            "Job is no longer running",
        )
        .to_string()
    };
    let cancel = controller.clone();
    let confirm = controller.clone();
    // The menu bar can replace this dialog with the one for another job.
    let confirm_id = format!("confirm-stop-{host}/{job_id}");
    let (host, job_id) = (host.to_owned(), job_id.to_owned());
    modal_backdrop("stop-backdrop", controller, theme)
        .child(
            modal_card("stop-dialog", 694., 320., theme)
                .child(
                    div()
                        .p(px(design::GUTTER))
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(design::title(title, theme).truncate())
                        .child(design::label(detail, theme).truncate()),
                )
                .child(
                    design::footer(theme)
                        .child(design::hint(job_id.clone(), theme).min_w_0().truncate())
                        .child(
                            div()
                                .flex()
                                .flex_shrink_0()
                                .gap(px(10.))
                                .child(
                                    design::button("cancel-stop", Action::Secondary, theme)
                                        .child(L10n::pick(lang, "Отмена", "Cancel"))
                                        .on_click(move |_, _, cx| {
                                            cancel.update(cx, |c, cx| c.close_modal(cx))
                                        }),
                                )
                                .child(
                                    design::button(
                                        confirm_id,
                                        if enabled {
                                            Action::ConfirmDanger
                                        } else {
                                            Action::Disabled
                                        },
                                        theme,
                                    )
                                    .debug_selector(|| "confirm-stop".into())
                                    .child(L10n::pick(lang, "Остановить задачу", "Stop job"))
                                    .when(enabled, |el| {
                                        el.on_click(move |_, _, cx| {
                                            confirm.update(cx, |c, cx| {
                                                c.confirm_stop_job(&host, &job_id, cx)
                                            })
                                        })
                                    }),
                                ),
                        ),
                ),
        )
        .into_any_element()
}
