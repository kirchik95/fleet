use super::MainWindowView;
use super::overview::{caller, title};
use crate::controller::FleetController;
use crate::theme::{FleetTheme, MONO_FONT};
use crate::views::controls::{can_stop_job, stop_job_if_current};
use crate::views::design::{self, Action};
use crate::views::job_progress::JobProgress;
use crate::views::reservation;
use fleet_core::{HostStatus, L10n, Language, compact_cmd};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

fn progress_row(progress: JobProgress, lang: Language, theme: &FleetTheme) -> Div {
    let (state, ink) = if progress.current {
        (L10n::pick(lang, "В работе", "Running"), theme.amber.fg)
    } else {
        (
            L10n::pick(lang, "Последний опрос", "Last poll"),
            theme.text_secondary,
        )
    };
    div()
        .flex()
        .flex_col()
        .gap(px(5.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(design::label(state, theme).text_color(ink).flex_shrink_0())
                .child(design::hint(progress.elapsed, theme).flex_shrink_0())
                .child(
                    design::label(progress.outlook, theme)
                        .flex_1()
                        .min_w_0()
                        .truncate(),
                )
                .children(
                    progress
                        .reference
                        .map(|text| design::hint(text, theme).min_w_0().truncate()),
                ),
        )
        .children(progress.time_fraction.map(|fraction| {
            div()
                .id("job-time-bar")
                .debug_selector(|| "job-time-bar".into())
                .h(px(4.))
                .w_full()
                .rounded_full()
                .overflow_hidden()
                .bg(theme.track_bg)
                .child(design::meter_fill("job-time", fraction, theme.amber.bar))
        }))
}

impl MainWindowView {
    pub(super) fn render_active_job_section(
        &self,
        host: &HostStatus,
        lang: Language,
        theme: &FleetTheme,
        ctrl: &FleetController,
    ) -> Div {
        let Some(job) = ctrl.active_job(host) else {
            let ready = ctrl.last_error.is_none()
                && super::sidebar::free_slots(host) > 0
                && host.starting_jobs == 0;
            let subtitle = if let Some(reason) = L10n::admission_hint(lang, host) {
                reason
            } else if ctrl.last_error.is_some() || !host.reachable {
                L10n::pick(lang, "Машина недоступна", "Machine unavailable")
            } else if host.starting_jobs > 0 {
                L10n::pick(lang, "Ожидаем данные от машины", "Waiting for job details")
            } else if reservation::exclusive(host) {
                reservation::label(lang)
            } else if !ctrl.client.is_demo() {
                L10n::pick(
                    lang,
                    "Можно запустить задачу по SSH",
                    "Ready for a remote job",
                )
            } else {
                L10n::pick(
                    lang,
                    "Можно запустить тестовую задачу",
                    "Ready for a demo job",
                )
            };
            let ctrl_run = self.controller.clone();
            let host_name = host.name.clone();
            return div()
                .px(px(26.))
                .py(px(15.))
                .flex()
                .items_center()
                .gap(px(12.))
                .child(div().size(px(8.)).rounded_full().bg(if ready {
                    theme.green.fg
                } else {
                    theme.text_muted
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            design::label(
                                if !host.reachable || ctrl.last_error.is_some() {
                                    L10n::pick(lang, "Нет данных", "No readings")
                                } else if host.starting_jobs > 0 {
                                    L10n::pick(lang, "Задача запускается…", "A job is starting…")
                                } else {
                                    L10n::pick(lang, "Нет активных задач", "No active tasks")
                                },
                                theme,
                            )
                            .text_size(px(16.)),
                        )
                        .child(design::hint(subtitle, theme)),
                )
                .child(
                    design::button(
                        "idle-quick-run",
                        if ready {
                            Action::Primary
                        } else {
                            Action::Disabled
                        },
                        theme,
                    )
                    .child(L10n::pick(lang, "＋ Новая задача", "＋ New task"))
                    .when(ready, |el| {
                        el.on_click(move |_, _, cx| {
                            ctrl_run.update(cx, |c, cx| {
                                c.open_run_task_modal(Some(host_name.clone()), cx)
                            })
                        })
                    }),
                );
        };

        let is_excl = reservation::owns_lock(host, job);
        let cmd_text = compact_cmd(&job.cmd);
        let cmd_copy = job.cmd.clone();
        let ctrl_copy = self.controller.clone();
        let ctrl_kill = self.controller.clone();
        let host_kill = host.name.clone();
        let id_kill = job.id.clone();
        let ctrl_log = self.controller.clone();
        let log_host = host.name.clone();
        let log_id = job.id.clone();
        let can_stop = can_stop_job(ctrl, host, &job.id);
        let progress = JobProgress::new(host, job, lang, ctrl.job_readings_current());
        let heading = if !job.label.trim().is_empty() {
            title(&job.project, &job.label)
        } else if !job.project.trim().is_empty() {
            job.project.clone()
        } else if !cmd_text.is_empty() {
            cmd_text.clone()
        } else {
            job.id.clone()
        };

        let mut details = format!(
            "{}{}  ·  {}",
            caller(&job.caller),
            job.session_tag(),
            job.id
        );
        if is_excl {
            details.push_str("  ·  --exclusive");
        }
        if !job.branch.is_empty() {
            details.push_str(&format!("  ·  {}", job.branch));
        }
        if let Some(pid) = job.pid {
            details.push_str(&format!("  ·  PID {pid}"));
        }
        div()
            .px(px(26.))
            .pt(px(13.))
            .pb(px(6.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .id(format!("active-job-{}/{}", host.name, job.id))
                    .flex()
                    .gap(px(10.))
                    .items_center()
                    .child(div().size(px(9.)).flex_shrink_0().rounded_full().bg(
                        if progress.current {
                            theme.amber.bar
                        } else {
                            theme.text_muted
                        },
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .text_size(px(19.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .child(heading),
                            )
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.))
                                    .text_color(theme.text_secondary)
                                    .truncate()
                                    .child(details),
                            )
                            .children(reservation::resources("active-resources", job, lang, theme)),
                    )
                    .child(
                        design::button("active-job-log-btn", Action::Secondary, theme)
                            .h(px(32.))
                            .px(px(10.))
                            .child(L10n::pick(lang, "Журнал", "View log"))
                            .on_click(move |_, _, cx| {
                                ctrl_log.update(cx, |c, cx| {
                                    c.inspect_job_log(log_host.clone(), log_id.clone(), cx)
                                })
                            }),
                    )
                    .child(
                        design::button(
                            "active-job-kill-btn",
                            if can_stop {
                                Action::Danger
                            } else {
                                Action::Disabled
                            },
                            theme,
                        )
                        .debug_selector(|| "active-job-kill-btn".into())
                        .h(px(32.))
                        .child(div().size(px(9.)).bg(if can_stop {
                            theme.orange.fg
                        } else {
                            theme.text_muted
                        }))
                        .child(L10n::pick(lang, "Остановить", "Stop"))
                        .when(can_stop, |el| {
                            el.on_click(move |_, _, cx| {
                                ctrl_kill.update(cx, |c, cx| {
                                    stop_job_if_current(c, &host_kill, &id_kill, cx)
                                })
                            })
                        }),
                    ),
            )
            .child(
                progress_row(progress, lang, theme)
                    .id(format!("job-progress-{}-{}", host.name, job.id))
                    .debug_selector(|| "job-progress".into()),
            )
            .when(!cmd_text.is_empty(), |el| {
                el.child(
                    div()
                        .id(format!("active-job-cmd-box-{}/{}", host.name, job.id))
                        .px(px(11.0))
                        .py(px(7.0))
                        .rounded(px(7.0))
                        .bg(theme.surface_code)
                        .border_1()
                        .border_color(theme.border)
                        .cursor_pointer()
                        .truncate()
                        .font_family(MONO_FONT)
                        .text_size(px(13.0))
                        .text_color(theme.text)
                        .child(format!("›_  {cmd_text}"))
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(cmd_copy.clone()));
                            ctrl_copy.update(cx, |c, cx| {
                                let msg = L10n::pick(
                                    c.language,
                                    "Команда скопирована в буфер",
                                    "Command copied to clipboard",
                                );
                                c.set_toast(msg, false, cx)
                            });
                        }),
                )
            })
    }
}
