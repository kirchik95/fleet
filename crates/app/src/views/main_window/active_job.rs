use super::MainWindowView;
use crate::controller::FleetController;
use crate::theme::{FleetTheme, MONO_FONT};
use crate::views::controls::{can_stop_job, stop_job_if_current};
use crate::views::design::{self, Action};
use fleet_core::{HostStatus, L10n, Language, compact_cmd};
use fleet_macos::copy_to_clipboard;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

pub(super) fn duration(lang: Language, seconds: u64) -> String {
    let sec = L10n::pick(lang, "с", "s");
    let min = L10n::pick(lang, "мин", "min");
    let hour = L10n::pick(lang, "ч", "h");
    match seconds {
        0..60 => format!("{seconds} {sec}"),
        60..3600 => format!("{} {min} {:02} {sec}", seconds / 60, seconds % 60),
        _ => format!("{} {hour} {:02} {min}", seconds / 3600, seconds / 60 % 60),
    }
}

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
            let ready = ctrl.last_error.is_none()
                && super::sidebar::free_slots(host) > 0
                && host.starting_jobs == 0;
            let subtitle = if let Some(reason) = L10n::admission_hint(lang, host) {
                reason
            } else if ctrl.last_error.is_some() || !host.reachable {
                L10n::pick(lang, "Машина недоступна", "Machine unavailable")
            } else if super::sidebar::exclusive(host) {
                L10n::pick(lang, "Занята целиком", "Exclusive")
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
                                if host.reachable {
                                    L10n::pick(lang, "Нет активных задач", "No active tasks")
                                } else {
                                    L10n::pick(lang, "Нет данных", "No readings")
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

        let is_excl = super::sidebar::exclusive(host);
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

        let mut details = format!("{caller}{}  ·  {}", job.session_tag(), job.id);
        if is_excl {
            details.insert_str(0, L10n::pick(lang, "Занята целиком  ·  ", "Exclusive  ·  "));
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
                    .flex()
                    .gap(px(10.))
                    .items_center()
                    .child(
                        div()
                            .size(px(9.))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(theme.amber.bar),
                    )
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
                                    .child(title),
                            )
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.))
                                    .text_color(theme.text_secondary)
                                    .truncate()
                                    .child(details),
                            ),
                    )
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(13.))
                            .text_color(theme.text_secondary)
                            .child(duration(lang, job.elapsed_s)),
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
                    .text_size(px(13.0))
                    .text_color(theme.text)
                    .child(format!("›_  {cmd_text}"))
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
