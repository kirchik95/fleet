use super::{AppEvent, DockTab, FleetController};
use fleet_core::test_summary::TestSummary;
use fleet_core::{L10n, Language};
use gpui_kit::Context;
use tokio::task::AbortHandle;

mod failures;
use failures::FailureFocus;

const LOG_VIEW_MAX_BYTES: usize = 96 * 1024;
const LOG_TAIL_LINES: usize = 80;

#[derive(Default)]
enum Reader {
    #[default]
    Idle,
    Streaming(AbortHandle),
    Loading(AbortHandle),
    Loaded,
}

#[derive(Default)]
pub(crate) struct LogSession {
    pub(crate) key: Option<(String, String)>,
    pub(crate) pinned: bool,
    pub(crate) text: String,
    pub(crate) tests: Option<TestSummary>,
    pub(crate) focus: Option<FailureFocus>,
    pub(crate) loading: bool,
    window_open: bool,
    dock_hidden: bool,
    generation: u64,
    reader: Reader,
}

impl LogSession {
    fn dock_shown(&self) -> bool {
        self.window_open && !self.dock_hidden
    }

    /// The stream is open, but a job that writes to a file can stay silent until its end.
    pub(crate) fn streaming(&self) -> bool {
        matches!(self.reader, Reader::Streaming(_))
    }

    fn cancel(&mut self) {
        self.tests = None;
        self.focus = None;
        self.cancel_reader();
    }

    fn cancel_reader(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.loading = false;
        match std::mem::take(&mut self.reader) {
            Reader::Loading(task) | Reader::Streaming(task) => task.abort(),
            Reader::Loaded | Reader::Idle => {}
        }
    }
}

impl Drop for LogSession {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl FleetController {
    pub(super) fn main_window_open(&self) -> bool {
        self.log.window_open
    }

    pub(crate) fn dock_shown(&self) -> bool {
        self.log.dock_shown()
    }

    pub(crate) fn set_main_window_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.log.window_open = open;
        if open {
            self.refresh_queue(cx);
            self.log.dock_hidden = false;
        }
        self.refresh_selected_log(cx);
        if self.dock_shown() && self.dock_tab == DockTab::RexTabs {
            self.refresh_status(cx);
        }
        cx.notify();
    }

    pub(crate) fn set_dock_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        let hidden = !visible;
        if self.log.dock_hidden == hidden {
            return;
        }
        self.log.dock_hidden = hidden;
        self.refresh_selected_log(cx);
        if self.dock_shown() && self.dock_tab == DockTab::RexTabs {
            self.refresh_status(cx);
        }
        cx.notify();
    }

    pub(super) fn reset_log(&mut self) {
        self.log.cancel();
        self.log.pinned = false;
        self.log.key = None;
        self.log.text.clear();
    }

    /// The reader belongs to the currently visible job. Abort even when no bytes arrive.
    pub fn refresh_selected_log(&mut self, cx: &mut Context<Self>) {
        if !self.dock_shown() || self.dock_tab != DockTab::LiveLog {
            self.log.cancel();
            return;
        }
        // A missing snapshot must not erase the pair needed to resume the
        // current job or replace its last output with an empty log.
        if let Some((name, _)) = &self.log.key
            && self
                .selected_host_data()
                .is_some_and(|h| !h.reachable && &h.name == name)
        {
            return;
        }
        let target = if self.log.pinned {
            self.log.key.clone()
        } else {
            self.selected_host_data().and_then(|host| {
                let id = host.jobs.first().map(|j| &j.id).or_else(|| {
                    self.history
                        .iter()
                        .find(|j| j.host == host.name)
                        .map(|j| &j.id)
                })?;
                Some((host.name.clone(), id.clone()))
            })
        };
        let Some(key) = target else {
            self.reset_log();
            return;
        };
        let Some(host) = self
            .hosts
            .iter()
            .find(|host| host.name == key.0)
            .filter(|host| host.reachable || self.log.pinned)
        else {
            self.reset_log();
            return;
        };
        if !host.reachable {
            // One failed poll must not replace the log that the user opened.
            return;
        }
        let running = host.jobs.iter().any(|job| job.id == key.1);
        if self.log.key.as_ref() != Some(&key) {
            self.log.cancel();
            self.log.text.clear();
            self.log.key = Some(key.clone());
        }

        match (&self.log.reader, running) {
            (Reader::Streaming(_), true) | (Reader::Loading(_) | Reader::Loaded, false) => {}
            (_, true) => self.start_log_stream(key, cx),
            (_, false) => self.fetch_log_once(key, cx),
        }
    }

    fn start_log_stream(&mut self, key: (String, String), cx: &mut Context<Self>) {
        self.log.cancel();
        let generation = self.log.generation;
        self.log.loading = self.log.text.is_empty();

        let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(2);
        let client = self.client.clone();
        let (host, job_id) = key;
        let stream = self
            .runtime
            .spawn(async move { client.stream_logs(&host, &job_id, LOG_TAIL_LINES, tx).await });

        self.log.reader = Reader::Streaming(stream.abort_handle());
        cx.spawn(async move |this, cx| {
            // The first chunk replaces what the view shows; later chunks are appended.
            let mut first = true;
            while let Some(chunk) = rx.recv().await {
                let keep = this
                    .update(cx, |ctrl, cx| {
                        if ctrl.log.generation != generation {
                            return false;
                        }
                        if first {
                            ctrl.log.text.clear();
                        }
                        ctrl.log.text.push_str(&chunk);
                        trim_log_head(&mut ctrl.log.text, LOG_VIEW_MAX_BYTES);
                        ctrl.log.loading = false;
                        cx.emit(AppEvent::LogUpdated);
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    // Dropping `rx` closes the channel, which stops `fleet logs -f`.
                    return;
                }
                first = false;
            }
            // The stream ended: the job finished or the connection broke.
            // The next status poll decides: stream again, or fetch the final log once.
            let result = stream.await.unwrap_or_else(|e| Err(e.into()));
            let _ = this.update(cx, |ctrl, cx| {
                if ctrl.log.generation == generation {
                    ctrl.log.reader = Reader::Idle;
                    ctrl.log.loading = false;
                    if let Err(err) = result
                        && ctrl.log.text.is_empty()
                    {
                        ctrl.log.text = err.to_string();
                    }
                    cx.emit(AppEvent::LogUpdated);
                }
            });
        })
        .detach();
    }

    fn fetch_log_once(&mut self, key: (String, String), cx: &mut Context<Self>) {
        self.log.cancel();
        self.log.loading = true;
        let generation = self.log.generation;
        let client = self.client.clone();
        let (host, job_id) = key;
        let fetch = self.runtime.spawn(async move {
            if let Some(result) = client.finished_log(&host, &job_id, LOG_TAIL_LINES).await
                && (!result.tail.is_empty() || result.tests.is_some())
            {
                return Ok((result.tail, result.tests));
            }
            // Older clients, deleted logs and jobs with no result record still
            // use the ordinary log reader, including its missing-file handling.
            client
                .fetch_logs(&host, &job_id, LOG_TAIL_LINES)
                .await
                .map(|text| (text, None))
        });
        self.log.reader = Reader::Loading(fetch.abort_handle());
        let joined = async {
            fetch
                .await
                .map_err(|e| anyhow::anyhow!("join error: {e}"))?
        };
        Self::on_done(joined, cx, move |ctrl, result, cx| {
            if ctrl.log.generation != generation {
                return;
            }
            ctrl.log.loading = false;
            ctrl.log.reader = Reader::Loaded;
            match result {
                Ok((mut text, tests)) => {
                    ctrl.log.tests = tests;
                    trim_log_head(&mut text, LOG_VIEW_MAX_BYTES);
                    ctrl.log.text = text;
                }
                Err(err) => {
                    let detail = err.to_string();
                    // A removed log does not come back, so the poll does not ask for it again.
                    let missing =
                        detail.contains("log not found") || detail.contains("No such file");
                    // Retry on the next poll unless the user pinned this log.
                    if !ctrl.log.pinned && !missing {
                        ctrl.log.reader = Reader::Idle;
                    }
                    if missing {
                        ctrl.log.text = L10n::log_removed(ctrl.language).to_string();
                    } else if ctrl.log.text.is_empty() {
                        ctrl.log.text = match ctrl.language {
                            Language::Ru => format!("(лог недоступен: {detail})"),
                            Language::En => format!("(log unavailable: {detail})"),
                        };
                    }
                }
            }
            cx.emit(AppEvent::LogUpdated);
        });
    }

    pub fn inspect_job_log(&mut self, host: String, job_id: String, cx: &mut Context<Self>) {
        if self.selected_host != host {
            self.selected_host = host.clone();
            self.show_protected_containers = false;
        }
        cx.emit(AppEvent::JobInspected);
        self.log.dock_hidden = false;
        self.dock_tab = DockTab::LiveLog;
        self.log.cancel();
        self.log.key = Some((host, job_id));
        self.log.pinned = true;
        self.log.text.clear();
        self.refresh_selected_log(cx);
        cx.notify();
    }
}

/// Drops the oldest lines so that `text` is at most `max_bytes` long.
fn trim_log_head(text: &mut String, max_bytes: usize) {
    if text.len() <= max_bytes {
        return;
    }
    let mut cut = text.len() - max_bytes;
    while !text.is_char_boundary(cut) {
        cut += 1;
    }
    // Prefer to cut on a line boundary.
    if let Some(nl) = text[cut..].find('\n')
        && cut + nl + 1 < text.len()
    {
        cut += nl + 1;
    }
    text.drain(..cut);
}

#[cfg(test)]
mod tests {
    use super::{LogSession, Reader, trim_log_head};

    #[tokio::test]
    async fn cancelling_a_quiet_reader_does_not_wait_for_output() {
        let mut session = LogSession::default();
        for kind in [Reader::Streaming as fn(_) -> _, Reader::Loading] {
            let task = tokio::spawn(std::future::pending::<()>());
            session.reader = kind(task.abort_handle());
            let generation = session.generation;
            session.cancel();
            assert!(task.await.unwrap_err().is_cancelled());
            assert_ne!(session.generation, generation);
            assert!(matches!(session.reader, Reader::Idle));
        }
    }

    #[test]
    fn trim_log_head_keeps_whole_trailing_lines() {
        let mut text = "первая\nвторая\nтретья\n".to_string();
        // The cut falls inside a two-byte letter.
        trim_log_head(&mut text, 21);
        assert_eq!(text, "третья\n");

        let mut short = "ok\n".to_string();
        trim_log_head(&mut short, 20);
        assert_eq!(short, "ok\n");
    }

    #[tokio::test]
    async fn hiding_dock_pauses_stream_without_clearing_window_open_or_pin() {
        let mut session = LogSession::default();
        session.window_open = true;
        session.dock_hidden = false;
        session.pinned = true;
        session.key = Some(("mac1".into(), "job-1".into()));
        assert!(session.dock_shown());
        let task = tokio::spawn(std::future::pending::<()>());
        session.reader = Reader::Streaming(task.abort_handle());
        session.dock_hidden = true;
        assert!(session.window_open);
        assert!(!session.dock_shown());
        session.cancel();
        assert!(task.await.unwrap_err().is_cancelled());
        assert!(session.pinned);
        assert_eq!(session.key, Some(("mac1".into(), "job-1".into())));
        session.dock_hidden = false;
        assert!(session.dock_shown());
    }
}
