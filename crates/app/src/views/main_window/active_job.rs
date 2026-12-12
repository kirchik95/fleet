use super::MainWindowView;
use crate::controller::FleetController;
use crate::theme::{FleetTheme, MONO_FONT};
use crate::views::controls::{can_stop_job, stop_job_if_current};
use fleet_core::{HostStatus, L10n, Language, compact_cmd, format_duration};
use fleet_macos::copy_to_clipboard;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

impl MainWindowView {
    pub(super) fn render_active_job_section(
        &self,
        host: &HostStatus,
        lang: Language,
        theme: &FleetTheme,
        ctrl: &FleetController,
    ) -> Div {
        let selected = ctrl
            .log
            .key
            .as_ref()
            .filter(|(name, _)| name == &host.name)
            .and_then(|(_, id)| host.jobs.iter().find(|job| &job.id == id));
        let Some(job) = selected.or_else(|| host.jobs.first()) else {
            let ready = ctrl.last_error.is_none() && host.reachable && host.starting_jobs == 0;
            let subtitle = if ctrl.last_error.is_some() || !host.reachable {
                L10n::pick(lang, "Машина недоступна", "Machine unavailable")
            } else if host.starting_jobs > 0 {
                L10n::pick(lang, "Задача запускается…", "A job is starting…")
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
                .px(px(24.0))
                .py(px(12.0))
                .bg(theme.active_job_bg)
                .border_b_1()
                .border_color(theme.border)
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(div().w(px(3.0)).h(px(14.0)).rounded_full().bg(if ready {
                            theme.green.fg
                        } else {
                            theme.text_muted
                        }))
                        .child(
                            div()
                                .font_family(MONO_FONT)
                                .text_size(px(10.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if ready {
                                    theme.green.fg
                                } else {
                                    theme.text_muted
                                })
                                .child(L10n::pick(
                                    lang,
                                    "НЕТ АКТИВНОЙ ЗАДАЧИ",
                                    "NO ACTIVE FLEET JOB",
                                )),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(theme.text_muted)
                                .child(subtitle),
                        ),
                )
                .child(
                    div()
                        .id("idle-quick-run")
                        .px(px(10.0))
                        .py(px(5.0))
                        .rounded(px(6.0))
                        .bg(theme.surface)
                        .border_1()
                        .border_color(theme.border)
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.surface_hover))
                        .font_family(MONO_FONT)
                        .text_size(px(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.text)
                        .child(match lang {
                            Language::Ru => format!("+ Запустить на {}", host.name),
                            Language::En => format!("+ Run on {}", host.name),
                        })
                        .on_click(move |_, _, cx| {
                            ctrl_run.update(cx, |c, cx| {
                                c.open_run_task_modal(Some(host_name.clone()), cx)
                            });
                        }),
                );
        };

        let is_excl = job.exclusive;
        let caller = if job.caller.is_empty() {
            "user"
        } else {
            job.caller.as_str()
        };
        let title = if job.project.is_empty() {
            job.label.clone()
        } else {
            format!("{} / {}", job.project, job.label)
        };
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

        div()
            .px(px(24.0))
            .py(px(14.0))
            .bg(theme.active_job_bg)
            .border_b_1()
            .border_color(theme.border)
            .flex()
            .flex_col()
            .gap(px(10.0))
            // Header row
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(div().w(px(3.0)).h(px(12.0)).rounded_full().bg(if is_excl {
                                theme.orange.fg
                            } else {
                                theme.blue.fg
                            }))
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(if is_excl {
                                        theme.orange.fg
                                    } else {
                                        theme.blue.fg
                                    })
                                    .child(if is_excl {
                                        L10n::pick(
                                            lang,
                                            "АКТИВНАЯ ЗАДАЧА · БЛОКИРОВКА",
                                            "ACTIVE FLEET JOB · LOCKED",
                                        )
                                    } else {
                                        L10n::pick(lang, "АКТИВНАЯ ЗАДАЧА", "ACTIVE FLEET JOB")
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child(format_duration(job.elapsed_s)),
                    ),
            )
            // Job title + actions
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .px(px(7.0))
                                            .py(px(2.0))
                                            .rounded(px(5.0))
                                            .bg(if theme.is_dark {
                                                theme.icon_box_bg
                                            } else {
                                                theme.text
                                            })
                                            .font_family(MONO_FONT)
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(if theme.is_dark {
                                                theme.text
                                            } else {
                                                theme.surface
                                            })
                                            .child(caller.to_string()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(15.0))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(theme.text)
                                            .child(title),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.0))
                                    .when(!job.branch.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .font_family(MONO_FONT)
                                                .text_size(px(11.0))
                                                .text_color(theme.blue.fg)
                                                .child(job.branch.clone()),
                                        )
                                    })
                                    .child(
                                        div()
                                            .font_family(MONO_FONT)
                                            .text_size(px(11.0))
                                            .text_color(theme.text_muted)
                                            .child(format!("id {}", job.id)),
                                    )
                                    .when_some(job.pid, |el, pid| {
                                        el.child(
                                            div()
                                                .font_family(MONO_FONT)
                                                .text_size(px(11.0))
                                                .text_color(theme.text_muted)
                                                .child(format!("· pid {pid}")),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .flex_shrink_0()
                            .child(
                                div()
                                    .id("active-job-log-btn")
                                    .px(px(11.0))
                                    .py(px(6.0))
                                    .rounded(px(6.0))
                                    .bg(theme.surface)
                                    .border_1()
                                    .border_color(theme.border)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.surface_hover))
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.text)
                                    .child(L10n::pick(lang, "Открыть лог", "View log"))
                                    .on_click(move |_, _, cx| {
                                        ctrl_log.update(cx, |c, cx| {
                                            c.inspect_job_log(log_host.clone(), log_id.clone(), cx)
                                        });
                                    }),
                            )
                            .child(
                                div()
                                    .id("active-job-kill-btn")
                                    .px(px(11.0))
                                    .py(px(6.0))
                                    .rounded(px(6.0))
                                    .bg(theme.orange.bg)
                                    .border_1()
                                    .border_color(theme.orange.border)
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if can_stop {
                                        theme.orange.fg
                                    } else {
                                        theme.text_muted
                                    })
                                    .child(L10n::pick(lang, "Стоп", "Stop"))
                                    .when(can_stop, |el| {
                                        el.cursor_pointer().on_click(move |_, _, cx| {
                                            ctrl_kill.update(cx, |c, cx| {
                                                stop_job_if_current(c, &host_kill, &id_kill, cx)
                                            });
                                        })
                                    }),
                            ),
                    ),
            )
            // Command box (clickable to copy)
            .child(
                div()
                    .id("active-job-cmd-box")
                    .px(px(11.0))
                    .py(px(7.0))
                    .rounded(px(7.0))
                    .bg(theme.surface_code)
                    .border_1()
                    .border_color(theme.border)
                    .cursor_pointer()
                    .truncate()
                    .font_family(MONO_FONT)
                    .text_size(px(11.0))
                    .text_color(theme.text_secondary)
                    .child(cmd_text)
                    .on_click(move |_, _, cx| {
                        copy_to_clipboard(&cmd_copy);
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
    }
}
