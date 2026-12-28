use super::{AppEvent, FleetController, LOG_VIEW_MAX_BYTES, Reader};
use fleet_core::L10n;
use fleet_core::test_summary::{MAX_LOG_BYTES, strip_ansi};
use gpui_kit::Context;
use std::time::Duration;

pub(crate) struct FailureFocus {
    pub(crate) index: usize,
    pub(crate) text: String,
}

impl FleetController {
    /// Keep the original tail intact so "Back to end" never needs another read.
    pub(crate) fn focus_failure(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        let Some(tests) = &self.log.tests else { return };
        let Some((host, id)) = self.log.key.clone() else {
            return;
        };
        let target = index.and_then(|i| tests.failures.get(i).map(|name| (i, name.clone())));
        self.log.cancel_reader();
        self.log.reader = Reader::Loaded;
        self.log.focus = None;
        cx.emit(AppEvent::LogUpdated);
        let Some((index, name)) = target else { return };

        if let Some(text) = excerpt(&self.log.text, &name, false) {
            self.log.focus = Some(FailureFocus { index, text });
            return;
        }

        // A summary can survive in the tail after the diagnostic has scrolled out.
        self.log.focus = Some(FailureFocus {
            index,
            text: String::new(),
        });
        self.log.loading = true;
        let generation = self.log.generation;
        let client = self.client.clone();
        let task = self.runtime.spawn(async move {
            // The CLI only emits tests for complete logs up to MAX_LOG_BYTES.
            // There cannot be more lines than bytes in that log.
            let log = tokio::time::timeout(
                Duration::from_secs(10),
                client.fetch_logs(&host, &id, MAX_LOG_BYTES),
            )
            .await??;
            Ok(excerpt(&log, &name, true))
        });
        self.log.reader = Reader::Loading(task.abort_handle());
        let joined = async { task.await.map_err(|e| anyhow::anyhow!("join error: {e}"))? };
        Self::on_done(joined, cx, move |ctrl, result, cx| {
            if generation != ctrl.log.generation {
                return;
            }
            ctrl.log.loading = false;
            ctrl.log.reader = Reader::Loaded;
            if let Ok(Some(text)) = result {
                ctrl.log.focus = Some(FailureFocus { index, text });
            } else {
                ctrl.log.focus = None;
                ctrl.set_toast(
                    L10n::pick(
                        ctrl.language,
                        "Не удалось найти тест в журнале.",
                        "Could not locate the test in the log.",
                    ),
                    true,
                    cx,
                );
            }
            cx.emit(AppEvent::LogUpdated);
        });
    }
}

fn pytest_failure(line: &str) -> Option<&str> {
    line.strip_prefix("FAILED ")?.split(" - ").next()
}

fn pytest_heading(line: &str) -> Option<&str> {
    let title = line
        .strip_prefix("__")?
        .strip_suffix("__")?
        .trim_matches('_');
    Some(title.strip_prefix(' ')?.strip_suffix(' ')?.trim())
}

/// pytest writes "path.py::Class::test[param]" in the summary but only
/// "Class.test[param]" above the traceback. Parameters can contain "::".
fn pytest_block<'a>(log: &'a str, name: &str) -> Option<&'a str> {
    let (path, node) = name.split_once("::").unwrap_or(("", name));
    let (test, params) = node.split_at(node.find('[').unwrap_or(node.len()));
    let title = format!("{}{params}", test.replace("::", "."));
    let mut candidate = None;
    let mut ambiguous = false;
    let mut position = 0;
    for raw in log.split_inclusive('\n') {
        let line = raw.trim();
        let start = position;
        position += raw.len();
        // A tail can contain just the other file's traceback for the same test.
        if let Some(other) = pytest_failure(line)
            && other != name
            && other.split_once("::").is_some_and(|(_, id)| id == node)
        {
            ambiguous = true;
        }
        let Some(heading) = pytest_heading(line) else {
            continue;
        };
        if heading != title && heading != name {
            continue;
        }
        let mut end = position;
        let mut matching_path = !path.is_empty() && heading == name;
        for row in log[position..].split_inclusive('\n') {
            let line = row.trim();
            if pytest_heading(line).is_some()
                || line.trim_matches('=').trim() == "short test summary info"
            {
                break;
            }
            // In case of duplicate names prefer an exact source path and line.
            matching_path |= !path.is_empty()
                && line
                    .strip_prefix(path)
                    .and_then(|s| s.strip_prefix(':'))
                    .is_some_and(|s| s.starts_with(|c: char| c.is_ascii_digit()));
            end += row.len();
        }
        if matching_path {
            return Some(&log[start..end]);
        }
        if candidate.replace(&log[start..end]).is_some() {
            ambiguous = true;
        }
    }
    if ambiguous { None } else { candidate }
}

/// Only fall back to a summary when the complete log lacks a matching block.
fn diagnostic<'a>(log: &'a str, name: &str, full: bool) -> Option<&'a str> {
    let mut go_start = None;
    let output = format!("---- {name} stdout ----");
    let failed = format!("test {name} ... FAILED");
    let panic = format!("test {name} - should panic ... FAILED");
    let quiet = format!("{name} --- FAILED");
    let jest = format!("● {name}");
    let mut matched = None;
    let mut fallback = None;
    let mut position = 0;
    for raw in log.split_inclusive('\n') {
        let line = raw.trim();
        if line == output {
            return Some(&log[position..]);
        }
        if pytest_failure(line) == Some(name) {
            return pytest_block(log, name).or(full.then_some(&log[position..]));
        }
        if line.strip_prefix("=== RUN   ") == Some(name)
            || line.strip_prefix("=== CONT  ") == Some(name)
        {
            go_start = Some(position);
        }
        if line
            .strip_prefix("--- FAIL: ")
            .is_some_and(|s| s.split_whitespace().next() == Some(name))
        {
            return go_start
                .map(|start| &log[start..position + raw.len()])
                .or(full.then_some(&log[position..]));
        }
        if line == failed || line == panic || line == quiet || line == jest {
            matched.get_or_insert(position);
        } else if full && line == name {
            fallback.get_or_insert(position);
        }
        position += raw.len();
    }
    Some(&log[matched.or(fallback)?..])
}

fn excerpt(log: &str, name: &str, full: bool) -> Option<String> {
    if name.is_empty() {
        return None;
    }
    let plain = strip_ansi(log);
    let block = diagnostic(&plain, name, full)?;
    let mut text = String::new();
    for line in block.lines().take(40) {
        let room = LOG_VIEW_MAX_BYTES - text.len();
        if line.len() >= room {
            text.push_str(&line[..line.floor_char_boundary(room)]);
            break;
        }
        text.push_str(line);
        text.push('\n');
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_click_reaches_the_captured_output_far_before_the_last_eighty_lines() {
        let text = format!(
            "test pay ... FAILED\n---- pay_more stdout ----\nwrong\n\x1b[31m---- pay stdout ----\x1b[0m\r\nassertion failed\n{}failures:\n    pay\n",
            "output\n".repeat(150)
        );
        let tail = &text[text.len() - 100..];
        assert!(excerpt(tail, "pay", false).is_none());
        let context = excerpt(&text, "pay", true).unwrap();
        assert!(context.starts_with("---- pay stdout ----\nassertion failed\n"));
        assert_eq!(context.lines().count(), 40);
        assert!(excerpt(&text, "absent", true).is_none());
    }

    #[test]
    fn cargo_and_jest_link_directly_to_the_named_test() {
        for line in ["test pay - should panic ... FAILED", "  ● pay"] {
            let text = format!("test x ... ok\n{line}\ncontext\n");
            let found = excerpt(&text, "pay", false).unwrap();
            assert!(found.starts_with(line));
            assert!(found.ends_with("context\n"));
        }
    }

    #[test]
    fn pytest_opens_the_traceback_above_the_short_summary() {
        let log = "\
FF                                    [100%]
=================== FAILURES ===================
______________ test_open_more _______________
E   AssertionError: wrong test

test_io.py:5: AssertionError
\x1b[31m________________ test_open _________________\x1b[0m

    def test_open():
>       assert read() == 2
E       assert 1 == 2

test_io.py:12: AssertionError
=========== short test summary info ============
FAILED test_io.py::test_open_more - AssertionError
FAILED test_io.py::test_open - AssertionError
============== 2 failed in 0.02s ==============\n";
        let name = "test_io.py::test_open";
        let summary = &log[log.find("FAILED ").unwrap()..];
        assert!(excerpt(summary, name, false).is_none());
        for full in [false, true] {
            let context = excerpt(log, name, full).unwrap();
            assert!(context.starts_with("________________ test_open "));
            assert!(context.contains("E       assert 1 == 2"));
            assert!(!context.contains("wrong test"));
            assert!(!context.contains("short test summary"));
        }
        assert!(excerpt(log, "test_io.py::test_op", true).is_none());
    }

    #[test]
    fn pytest_disambiguates_identical_parameterized_tests_in_two_files() {
        let log = "\
_______ TestIO.test_open[a::b] _______
tests/first.py:8: in test_open
E   AssertionError: first
_______ TestIO.test_open[a::b] _______
tests/second.py:9: in test_open
E   AssertionError: second
====== short test summary info ======
FAILED tests/first.py::TestIO::test_open[a::b] - AssertionError
FAILED tests/second.py::TestIO::test_open[a::b] - AssertionError
====== 2 failed in 0.04s ======\n";
        let first = "tests/first.py::TestIO::test_open[a::b]";
        let tail = &log[log.rfind("_______ TestIO").unwrap()..];
        assert!(excerpt(tail, first, false).is_none());
        let context = excerpt(log, first, true).unwrap();
        assert!(context.contains("AssertionError: first"));
        assert!(!context.contains("AssertionError: second"));
    }

    #[test]
    fn go_opens_the_exact_top_level_run_including_its_subtest() {
        let log = "\
=== RUN   TestOpenMore
    io_test.go:5: wrong test
--- FAIL: TestOpenMore (0.00s)
=== RUN   TestOpen
=== RUN   TestOpen/missing
    io_test.go:12: expected an error
--- FAIL: TestOpen (0.01s)
    --- FAIL: TestOpen/missing (0.01s)
FAIL
FAIL\texample.com/io\t0.030s
FAIL\n";
        let tail = &log[log.find("=== RUN   TestOpen/").unwrap()..];
        assert!(excerpt(tail, "TestOpen", false).is_none());
        for full in [false, true] {
            let context = excerpt(log, "TestOpen", full).unwrap();
            assert!(context.starts_with("=== RUN   TestOpen\n"));
            assert!(context.contains("io_test.go:12: expected an error"));
            assert!(!context.contains("wrong test"));
        }
        assert!(excerpt(log, "TestOp", true).is_none());
    }

    #[test]
    fn summary_only_is_a_last_resort_after_reading_the_complete_log() {
        for (line, name) in [
            ("--- FAIL: TestOpen (0.01s)", "TestOpen"),
            (
                "FAILED test_io.py::test_open - AssertionError",
                "test_io.py::test_open",
            ),
        ] {
            assert!(excerpt(line, name, false).is_none());
            assert_eq!(excerpt(line, name, true).unwrap(), format!("{line}\n"));
        }
    }

    #[test]
    fn progress_output_uses_the_exact_test_name() {
        let log = "test a::checkout_more ... FAILED\ntest a::checkout ... FAILED\n";
        assert_eq!(
            excerpt(log, "a::checkout", false).unwrap(),
            "test a::checkout ... FAILED\n"
        );
    }
}
