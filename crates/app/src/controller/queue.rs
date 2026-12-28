use super::{AppEvent, DockTab, FleetController};
use fleet_core::{
    L10n, Language, ThemePreference,
    cli::{QueueDetails, QueueEnd, UnconfirmedLaunch},
    settings::drafts::{self, QueueDraft},
};
use fleet_macos::{PendingLaunches, QuitChoice};
use gpui_kit::Context;

#[derive(Default)]
pub(crate) struct QueueState {
    pub(crate) loading: bool,
    pub(crate) error: Option<String>,
    pub(crate) cancelling: Option<String>,
    pub(crate) pending: usize,
    pub(super) owned: Vec<QueueDraft>,
    pub(crate) drafts: Vec<QueueDraft>,
    pub(crate) draft_error: bool,
    pub(crate) confirming_quit: bool,
    // Local failures outlive both a CLI refresh and the window that started the launch.
    pub(crate) failures: Vec<QueueFailure>,
    next_key: usize,
    cancel_superseded: bool,
    refresh_again: bool,
}

pub(crate) struct QueueFailure {
    pub(crate) key: usize,
    host: String,
    label: String,
    error: anyhow::Error,
}

impl QueueFailure {
    pub(crate) fn title(&self, ctrl: &FleetController) -> String {
        let host = if self.host == "auto" {
            L10n::pick(ctrl.language, "Авто", "Auto")
        } else {
            ctrl.title(&self.host)
        };
        let mut title = if self.label.trim().is_empty() {
            host.to_owned()
        } else {
            format!("{} · {host}", self.label)
        };
        if let Some(details) = self.error.downcast_ref::<QueueDetails>() {
            title.push_str(" · ");
            title.push_str(&details.id);
        }
        title
    }

    pub(crate) fn message(&self, lang: Language) -> String {
        launch_error(&self.error, lang)
    }
}

fn launch_error(error: &anyhow::Error, lang: Language) -> String {
    if error.is::<fleet_core::cli::MeasuredUnavailable>() {
        return L10n::pick(
            lang,
            "Чтобы учитывать время прошлых запусков, обновите Fleet CLI до версии 0.29.0 или новее.",
            "Update Fleet CLI to 0.29.0 or later to use past run times.",
        )
        .into();
    }
    if let Some(launch) = error.downcast_ref::<UnconfirmedLaunch>() {
        return launch.message(lang);
    }
    let message = if error.downcast_ref::<QueueEnd>() == Some(&QueueEnd::Expired) {
        let mut message = L10n::pick(
            lang,
            "Время ожидания истекло. Задача не запущена.",
            "Queue wait expired. The task did not start.",
        )
        .to_owned();
        if let Some(why) = error
            .downcast_ref::<QueueDetails>()
            .and_then(|d| d.last_refusal.as_deref())
        {
            message.push(' ');
            message.push_str(why);
        }
        message
    } else {
        error.to_string()
    };
    message.replace(
        fleet_core::hosts_config::PROJECT_DENIED,
        L10n::pick(
            lang,
            "Список allowed_projects запрещает передачу этой папки.",
            "The allowed_projects list blocks sync for this folder.",
        ),
    )
}

impl FleetController {
    pub(crate) fn load_drafts(&mut self) {
        if self.client.is_demo() {
            return;
        }
        let drafts = drafts::load(self.client.catalog());
        self.queue_state.draft_error = drafts.is_err();
        self.queue_state.drafts = drafts.unwrap_or_default();
    }

    pub(crate) fn discard_draft(&mut self, draft: &QueueDraft, cx: &mut Context<Self>) {
        if self.queue_state.confirming_quit || !self.queue_state.drafts.contains(draft) {
            return;
        }
        if self.client.is_demo() {
            self.queue_state.drafts.retain(|d| d != draft);
            cx.notify();
            return;
        }
        let catalog = self.client.catalog().to_owned();
        let draft = draft.clone();
        self.queue_state.drafts.retain(|d| d != &draft);
        self.background(
            async move { drafts::remove(&catalog, &draft) },
            cx,
            |c, result, cx| {
                c.load_drafts();
                if result.is_err() {
                    c.set_toast(
                        L10n::pick(
                            c.language,
                            "Не удалось удалить черновик.",
                            "Could not delete the draft.",
                        ),
                        true,
                        cx,
                    );
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    pub(crate) fn request_quit(&mut self, cx: &mut Context<Self>) {
        self.choose_quit(
            fleet_macos::confirm_quit,
            cx,
            |c, choice, cx| match choice {
                QuitChoice::Stay => {}
                QuitChoice::Quit => cx.quit(),
                QuitChoice::Save => c.save_and_quit(cx),
            },
        );
    }

    pub(crate) fn save_and_quit(&mut self, cx: &mut Context<Self>) {
        if self.client.is_demo() || self.queue_state.confirming_quit {
            return;
        }
        if self.queue_state.cancelling.is_some() {
            self.set_toast(
                L10n::pick(
                    self.language,
                    "Дождитесь отмены заявки.",
                    "Wait for cancellation to finish.",
                ),
                true,
                cx,
            );
            return;
        }
        self.queue_state.confirming_quit = true;
        let pending = self.queue_state.owned.clone();
        let client = self.client.clone();
        self.background(async move { client.save_waiting(&pending).await }, cx, |c, result, cx| {
            c.queue_state.confirming_quit = false;
            if result.is_ok() {
                cx.quit();
                return;
            }
            cx.emit(AppEvent::OpenMainWindow);
            c.open_queue(cx);
            c.set_toast(L10n::pick(c.language,
                "Fleet не подтвердил сохранение заявок. Проверьте сроки ожидания, параметры задач и доступ к файлу черновиков.",
                "Fleet could not confirm that requests were saved. Check deadlines, task options and draft file permissions."), true, cx);
        });
        cx.notify();
    }

    pub(crate) fn confirm_quit(
        &mut self,
        show: impl FnOnce(Language, ThemePreference, PendingLaunches) -> bool + 'static,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, bool, &mut Context<Self>) + 'static,
    ) {
        self.choose_quit(
            move |lang, theme, pending| {
                if show(lang, theme, pending) {
                    QuitChoice::Quit
                } else {
                    QuitChoice::Stay
                }
            },
            cx,
            move |c, choice, cx| done(c, choice == QuitChoice::Quit, cx),
        );
    }

    fn choose_quit(
        &mut self,
        show: impl FnOnce(Language, ThemePreference, PendingLaunches) -> QuitChoice + 'static,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, QuitChoice, &mut Context<Self>) + 'static,
    ) {
        // The queue snapshot includes requests from terminals and other app instances.
        // Only this controller's pending launches are tied to the current process.
        let pending = PendingLaunches {
            queued: self.queue_state.pending,
            direct: self.map.launching(),
        };
        if self.queue_state.confirming_quit {
            done(self, QuitChoice::Stay, cx);
        } else if pending.queued == 0 && !pending.direct {
            done(self, QuitChoice::Quit, cx);
        } else {
            self.queue_state.confirming_quit = true;
            let language = self.language;
            let theme = self.theme_preference;
            // NSAlert runs its own event loop. Release GPUI's app and entity borrows first.
            cx.spawn(async move |this, cx| {
                let confirmed = show(language, theme, pending);
                let _ = this.update(cx, |c, cx| {
                    c.queue_state.confirming_quit = false;
                    done(c, confirmed, cx);
                });
            })
            .detach();
        }
    }

    pub(crate) fn report_launch_error(
        &mut self,
        target: Option<(String, String)>,
        error: anyhow::Error,
        cx: &mut Context<Self>,
    ) {
        if let Some(details) = error.downcast_ref::<QueueDetails>() {
            self.queue.retain(|entry| entry.id != details.id);
            if self.queue_state.cancelling.as_ref() == Some(&details.id) {
                // A late cancellation reply must not replace the known outcome.
                self.queue_state.cancel_superseded = true;
            }
        }
        if error.downcast_ref::<QueueEnd>() == Some(&QueueEnd::Cancelled) {
            // A late cancellation must not hide a failed handoff or a lost receipt.
            if self.queue_state.confirming_quit || self.toast.as_ref().is_some_and(|t| t.is_error) {
                cx.notify();
                return;
            }
            self.set_toast(
                L10n::pick(
                    self.language,
                    "Ожидание отменено",
                    "Queue request cancelled",
                ),
                false,
                cx,
            );
            return;
        }
        let message = launch_error(&error, self.language);
        if let Some((host, label)) = target {
            let state = &mut self.queue_state;
            state.next_key += 1;
            state.failures.push(QueueFailure {
                key: state.next_key,
                host,
                label,
                error,
            });
        }
        self.set_toast(message, true, cx);
    }

    pub(crate) fn dismiss_queue_failure(&mut self, key: usize, cx: &mut Context<Self>) {
        self.queue_state.failures.retain(|f| f.key != key);
        cx.notify();
    }

    pub(crate) fn open_queue(&mut self, cx: &mut Context<Self>) {
        self.load_drafts();
        self.dock_tab = DockTab::Queue;
        self.refresh_selected_log(cx);
        cx.emit(AppEvent::JobInspected);
        self.refresh_queue(cx);
        cx.notify();
    }

    pub(super) fn refresh_queue(&mut self, cx: &mut Context<Self>) {
        if self.client.is_demo() {
            return;
        }
        if self.queue_state.loading {
            self.queue_state.refresh_again = true;
            return;
        }
        self.queue_state.loading = true;
        let client = self.client.clone();
        self.background(
            async move { client.queue().await },
            cx,
            |ctrl, result, cx| {
                ctrl.queue_state.loading = false;
                if std::mem::take(&mut ctrl.queue_state.refresh_again) {
                    // A submission or cancellation invalidated this snapshot.
                    ctrl.refresh_queue(cx);
                    return;
                }
                let updated = !ctrl.queue.is_empty() || ctrl.queue_state.error.is_some();
                match result {
                    Ok(entries) => {
                        ctrl.queue_state.error = None;
                        ctrl.queue = entries;
                    }
                    Err(error) => {
                        ctrl.queue.clear();
                        ctrl.queue_state.error = Some(error.to_string());
                    }
                }
                if updated || !ctrl.queue.is_empty() || ctrl.dock_tab == DockTab::Queue {
                    cx.notify();
                }
            },
        );
    }

    pub(crate) fn cancel_queued(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.client.is_demo()
            || self.queue_state.confirming_quit
            || self.queue_state.cancelling.is_some()
            || !self
                .queue
                .iter()
                .any(|entry| entry.id == id && entry.status == "waiting")
        {
            return;
        }
        let client = self.client.clone();
        let ticket = id.to_owned();
        self.queue_state.cancelling = Some(ticket.clone());
        cx.notify();
        self.background(
            async move { client.cancel_queued(&ticket).await },
            cx,
            |ctrl, result, cx| {
                let cancelled = ctrl.queue_state.cancelling.take();
                if std::mem::take(&mut ctrl.queue_state.cancel_superseded) {
                    cx.notify();
                    return;
                }
                if let Err(e) = result {
                    let message = L10n::pick(
                        ctrl.language,
                        "Не удалось отменить ожидание",
                        "Could not cancel request",
                    );
                    ctrl.set_toast(format!("{message} · {e}"), true, cx);
                } else {
                    ctrl.queue
                        .retain(|entry| Some(&entry.id) != cancelled.as_ref());
                    ctrl.set_toast(
                        L10n::pick(
                            ctrl.language,
                            "Задача удалена из очереди",
                            "Task removed from the queue",
                        ),
                        false,
                        cx,
                    );
                }
                ctrl.refresh_queue(cx);
            },
        );
    }
}
