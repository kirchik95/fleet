//! Text reporters with enough evidence to count tests, not just packages or suites.

use super::test_summary::{MAX_FAILURES, MAX_NAME_CHARS, TestSummary, strip_ansi};
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

/// The caller supplies the complete job log. A tail can omit whole Go packages.
pub fn parse_other(log: &str) -> Option<TestSummary> {
    let plain = strip_ansi(log);
    let mut log = plain.trim_end();
    while let Some((body, last)) = log.rsplit_once('\n') {
        if !last.starts_with("[fleet] Kept ")
            && !last.starts_with("[fleet] Could not hash artifacts")
        {
            break;
        }
        log = body.trim_end();
    }
    let mut result =
        if log.contains("Test Suites:") || log.contains("No tests found, exiting with code ") {
            jest(log)?
        } else if log.contains("=== RUN   ")
            || log.contains("[no test files]")
            || log.contains("[no tests to run]")
        {
            go(log)?
        } else {
            pytest(log)?
        };
    result.no_tests = result.passed == 0 && result.failed == 0;
    Some(result)
}

fn failure(result: &mut TestSummary, name: &str) {
    if result.failures.len() < MAX_FAILURES && (result.failures.len() as u64) < result.failed {
        let name: String = name.trim().chars().take(MAX_NAME_CHARS).collect();
        if !name.is_empty() && !result.failures.contains(&name) {
            result.failures.push(name);
        }
    }
}

// Both reporters print comma-separated counts. Jest also prints a mandatory total.
fn counts(framework: &str, text: &str) -> Option<TestSummary> {
    let mut result = TestSummary {
        framework: framework.into(),
        ..Default::default()
    };
    let mut seen = Vec::new();
    let mut total = None;
    for field in text.split(", ") {
        let (n, kind) = field.split_once(' ')?;
        if total.is_some() || seen.contains(&kind) || !n.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        seen.push(kind);
        let n: u64 = n.parse().ok()?;
        match (framework, kind) {
            (_, "passed") | ("pytest", "xpassed") => {
                result.passed = result.passed.checked_add(n)?
            }
            (_, "failed") => result.failed = n,
            (_, "skipped") | ("pytest", "xfailed") | ("jest", "todo") => {
                result.skipped = result.skipped.checked_add(n)?
            }
            ("pytest", "deselected") => result.filtered_out = n,
            ("pytest", "warning" | "warnings") => {}
            ("jest", "total") => total = Some(n),
            _ => return None,
        }
    }
    let sum = result
        .passed
        .checked_add(result.failed)?
        .checked_add(result.skipped)?
        .checked_add(result.filtered_out)?;
    if (framework == "jest" && total != Some(sum)) || (framework == "pytest" && sum == 0) {
        return None;
    }
    Some(result)
}

fn pytest(log: &str) -> Option<TestSummary> {
    static END: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^(no tests ran|[0-9]+ [a-z]+(?:, [0-9]+ [a-z]+)*) in ",
            r"[0-9]+\.[0-9]{2}s(?: \([0-9]+:[0-9]{2}:[0-9]{2}\))?$"
        ))
        .unwrap()
    });
    static QUIET_PROGRESS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[.sFxXER]+ +\[100%\]$").unwrap());
    let mut lines = log.lines();
    let last = lines.next_back()?.trim();
    if last.starts_with('=') != last.ends_with('=') {
        return None;
    }
    let fields = END.captures(last.trim_matches('=').trim())?;
    let empty = &fields[1] == "no tests ran";
    let mut result = if empty {
        TestSummary {
            framework: "pytest".into(),
            ..Default::default()
        }
    } else {
        counts("pytest", &fields[1])?
    };

    let mut session = false;
    let mut progress = false;
    let mut summary = false;
    for line in lines {
        let title = line.trim_matches('=').trim();
        if line.starts_with('=') && title == "test session starts" {
            if session || progress || summary {
                return None;
            }
            session = true;
        } else if line.starts_with('=') && title == "short test summary info" {
            summary = true;
        } else if QUIET_PROGRESS.is_match(line) {
            progress = true;
        } else if summary && let Some(details) = line.strip_prefix("FAILED ") {
            let name = details.split_once(" - ").map_or(details, |(name, _)| name);
            failure(&mut result, name);
        } else if title.contains("KeyboardInterrupt") || END.is_match(title) {
            return None;
        }
    }
    // Quiet mode omits the session banner. A generic "1 passed in ..." alone is ambiguous.
    if empty && (summary || progress) {
        return None;
    }
    (session || progress || summary || empty).then_some(result)
}

fn jest(log: &str) -> Option<TestSummary> {
    if !log.contains("Test Suites:") {
        let mut lines = log
            .lines()
            .skip_while(|line| !line.starts_with("No tests found, exiting with code "));
        let complete = match lines.next()? {
            "No tests found, exiting with code 0" => lines.next().is_none(),
            "No tests found, exiting with code 1" => {
                lines.next()? == "Run with `--passWithNoTests` to exit with code 0"
            }
            _ => false,
        };
        return complete.then(|| TestSummary {
            framework: "jest".into(),
            ..Default::default()
        });
    }

    let (body, footer) = log.split_once("Test Suites:")?;
    if (!body.is_empty() && !body.ends_with('\n'))
        || body.contains("No tests found, exiting with code ")
    {
        return None;
    }
    let mut lines = footer.lines();
    let suites = counts("jest", lines.next()?.trim())?;
    let mut result = counts("jest", lines.next()?.strip_prefix("Tests:")?.trim())?;
    lines
        .next()?
        .strip_prefix("Snapshots:")?
        .strip_suffix(" total")?;
    let time = lines.next()?.strip_prefix("Time:")?.trim();
    let end = lines.next()?.strip_prefix("Ran all test suites")?;
    if !time.starts_with(|c: char| c.is_ascii_digit())
        || !end.ends_with('.')
        || !jest_trailer(lines)
        || suites.failed > result.failed
        || (suites.failed == 0 && result.failed > 0)
        || suites.passed + suites.skipped > result.passed + result.skipped
        || (suites.passed + suites.failed + suites.skipped == 0
            && result.passed + result.failed + result.skipped > 0)
    {
        return None;
    }
    for line in body.lines() {
        if let Some(name) = line.strip_prefix("  ● ")
            && !matches!(name, "Console" | "Test suite failed to run")
        {
            failure(&mut result, name);
        }
    }
    Some(result)
}

// Package managers can add diagnostics after Jest's final line. Never skip
// arbitrary output here: it could be the start of another test run.
fn jest_trailer(lines: std::str::Lines<'_>) -> bool {
    static SINGLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^(?:(?:✨ +)?Done in [0-9]+\.[0-9]{2}s\.?|",
            r"ELIFECYCLE\s+(?:Test failed\. See above for more details\.|",
            r"Command failed with exit code [1-9][0-9]*\.))$"
        ))
        .unwrap()
    });
    static NPM: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^(?:Test failed\. +See above for more details\.|",
            r"Lifecycle script `test` failed with error:|code ELIFECYCLE|",
            r"(?:code|errno|Exit status) [1-9][0-9]*|command failed|",
            r"command sh -c jest(?: --?[a-zA-Z0-9._=-]+)*|",
            r"(?:path|location) /.+|workspace \S+)$"
        ))
        .unwrap()
    });
    let mut lines = lines.map(str::trim).filter(|line| !line.is_empty());
    let Some(first) = lines.next() else {
        return true;
    };
    if SINGLE.is_match(first) {
        return lines.next().is_none();
    }
    let Some(prefix) = ["npm ERR! ", "npm error "]
        .into_iter()
        .find(|&prefix| first.starts_with(prefix))
    else {
        return false;
    };
    std::iter::once(first).chain(lines).all(|line| {
        line.strip_prefix(prefix)
            .is_some_and(|msg| NPM.is_match(msg))
    })
}

fn go(log: &str) -> Option<TestSummary> {
    static EMPTY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^(?:\?\s+\S+\s+\[no test files\]|ok\s+\S+\s+[0-9]+\.[0-9]+s\s+\[no tests to run\])$",
        )
        .unwrap()
    });
    static END: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(ok|FAIL)\s+\S+\s+[0-9]+\.[0-9]+s$").unwrap());
    static TEST: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^--- (PASS|SKIP|FAIL): (\S+) \([0-9]+\.[0-9]+s\)$").unwrap());
    let mut result = TestSummary {
        framework: "go".into(),
        ..Default::default()
    };
    let mut lines = log
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with("go: downloading "))
        .peekable();
    let mut completed = false;
    while let Some(first) = lines.next() {
        if first == "FAIL" && result.failed > 0 && lines.peek().is_none() {
            break;
        }
        if EMPTY.is_match(first) {
            completed = true;
            continue;
        }
        if first == "testing: warning: no tests to run" {
            if lines.next()? != "PASS" || !EMPTY.is_match(lines.next()?) {
                return None;
            }
            completed = true;
            continue;
        }
        // Only top-level tests count. A failed subtest also fails its parent.
        let mut pending = HashSet::new();
        let before = result.failed;
        let mut line = first;
        if !line.starts_with("=== RUN   ") {
            return None;
        }
        while !matches!(line, "PASS" | "FAIL") {
            if let Some(name) = line.strip_prefix("=== RUN   ") {
                if let Some((parent, _)) = name.split_once('/') {
                    if !pending.contains(parent) {
                        return None;
                    }
                } else if !["Test", "Example", "Fuzz"]
                    .into_iter()
                    .any(|prefix| name.starts_with(prefix))
                    || !pending.insert(name)
                {
                    return None;
                }
            } else if line.starts_with("--- ") {
                let fields = TEST.captures(line)?;
                if !pending.remove(&fields[2]) {
                    return None;
                }
                match &fields[1] {
                    "PASS" => result.passed += 1,
                    "SKIP" => result.skipped += 1,
                    _ => {
                        result.failed += 1;
                        failure(&mut result, &fields[2]);
                    }
                }
            }
            line = lines.next()?;
        }
        let failed = before != result.failed;
        if failed && lines.peek() == Some(&"exit status 1") {
            lines.next();
        }
        let footer = END.captures(lines.next()?)?;
        if !pending.is_empty() || failed != (line == "FAIL") || failed != (&footer[1] == "FAIL") {
            return None;
        }
        completed = true;
    }
    completed.then_some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PYTEST: &str = "\
====== test session starts ======
platform linux -- Python 3.13.1, pytest-8.3.4, pluggy-1.5.0
collected 8 items / 3 deselected / 5 selected

test_math.py .FsxX                 [100%]
====== short test summary info ======
FAILED test_math.py::test_sub[π] - AssertionError: numbers differ
=== 1 failed, 1 passed, 1 skipped, 3 deselected, 1 xfailed, 1 xpassed, 1 warning in 0.14s ===
";

    #[test]
    fn pytest_reports_short_names_and_quiet_results() {
        let t = parse_other(PYTEST).unwrap();
        assert_eq!(t.framework, "pytest");
        assert_eq!(
            (t.passed, t.failed, t.skipped, t.filtered_out),
            (2, 1, 2, 3)
        );
        assert_eq!(t.failures, ["test_math.py::test_sub[π]"]);
        assert!(!t.no_tests);

        let quiet = "..      [100%]\r\n\x1b[32m2 passed\x1b[0m in 0.03s\r\n[fleet] Kept tmp: busy";
        assert_eq!(parse_other(quiet).unwrap().passed, 2);
        assert_eq!(
            parse_other("..   [100%]\r\n2 passed in 0.03s\r\n"),
            parse_other(quiet)
        );
        let empty =
            "==== test session starts ====\ncollected 0 items\n==== no tests ran in 0.01s ====";
        assert!(parse_other(empty).unwrap().no_tests);
        assert!(parse_other("no tests ran in 0.01s").unwrap().no_tests);
        assert!(
            parse_other("ss  [100%]\n2 skipped in 0.03s")
                .unwrap()
                .no_tests
        );
    }

    #[test]
    fn pytest_rejects_missing_partial_or_ambiguous_results() {
        for log in [
            "",
            "1 passed in 0.01s",
            "downloaded [100%]\n1 passed in 0.01s",
            ".  [100%]\nno tests ran in 0.01s",
            "==== test session starts ====\ncollected 0 items",
            "==== test session starts ====\n==== 1 failed in 0.01s",
            "==== test session starts ====\n==== 1 error in 0.01s ====",
            ".  [100%]\n1 passed, 2 passed in 0.01s",
            ".  [100%]\n18446744073709551615 passed, 1 failed in 0.01s",
            ".  [100%]\n1 passed in 0.01s\n==== test session starts ====",
        ] {
            assert_eq!(parse_other(log), None, "{log}");
        }
    }

    const JEST: &str = "\
FAIL src/main.test.ts
  ● sum › adds positive numbers
    Expected: 42
PASS src/other.test.ts

Test Suites: 1 failed, 1 passed, 2 total
Tests:       1 failed, 1 skipped, 1 todo, 2 passed, 5 total
Snapshots:   0 total
Time:        0.557 s
Ran all test suites.
";

    #[test]
    fn jest_uses_tests_instead_of_suites_and_checks_totals() {
        let t = parse_other(JEST).unwrap();
        assert_eq!(t.framework, "jest");
        assert_eq!((t.passed, t.failed, t.skipped), (2, 1, 2));
        assert_eq!(t.failures, ["sum › adds positive numbers"]);
        assert!(!t.no_tests);
        assert_eq!(parse_other(&JEST.replace("5 total", "4 total")), None);
        assert_eq!(parse_other(JEST.split_once("Time:").unwrap().0), None);
        assert_eq!(parse_other("Tests: 1 failed, 1 total"), None);
        assert_eq!(parse_other("No tests found"), None);
        for log in [
            "No tests found, exiting with code 0",
            "No tests found, exiting with code 1\nRun with `--passWithNoTests` to exit with code 0\nIn /tmp",
        ] {
            assert!(parse_other(log).unwrap().no_tests);
        }
    }

    #[test]
    fn jest_accepts_known_package_manager_trailers_after_a_complete_report() {
        let success = "Test Suites: 1 passed, 1 total\nTests: 2 passed, 2 total\n\
                       Snapshots: 0 total\nTime: 0.6 s\nRan all test suites.\n";
        for trailer in ["Done in 0.83s.", "Done in 0.83s", "✨  Done in 13.04s."] {
            let result = parse_other(&format!("{success}{trailer}")).unwrap();
            assert_eq!((result.passed, result.failed), (2, 0));
        }
        let failed = parse_other(JEST).unwrap();
        for trailer in [
            "npm ERR! Test failed.  See above for more details.",
            "npm ERR! code ELIFECYCLE\nnpm ERR! errno 1\nnpm ERR! Exit status 1",
            "npm error Lifecycle script `test` failed with error:\n\
             npm error code 1\nnpm error path /repo/web\nnpm error workspace web@1.0.0\n\
             npm error location /repo/web\nnpm error command failed\n\
             npm error command sh -c jest --ci",
            "\x1b[41m\u{2009}ELIFECYCLE\u{2009}\x1b[0m Test failed. See above for more details.",
            "ELIFECYCLE Command failed with exit code 1.",
        ] {
            assert_eq!(parse_other(&format!("{JEST}{trailer}")).unwrap(), failed);
        }
    }

    #[test]
    fn jest_rejects_unknown_trailers_repeated_runs_and_incomplete_reports() {
        for trailer in [
            "cleanup finished",
            "Done in a moment.",
            "Done in 0.83s.\nPASS src/another.test.ts",
            "npm error code 1\nnpm error unknown diagnostic",
            "npm error command sh -c jest && jest",
            "ELIFECYCLE starting another command",
            "ELIFECYCLE Test failed. See above for more details.\nTest Suites:",
            JEST,
        ] {
            assert_eq!(parse_other(&format!("{JEST}{trailer}")), None, "{trailer}");
        }
        for report in [
            JEST.split_once("Ran all").unwrap().0.to_owned(),
            JEST.replace("5 total", "4 total"),
            format!("No tests found, exiting with code 0\n{JEST}"),
        ] {
            assert_eq!(parse_other(&format!("{report}Done in 0.83s.")), None);
        }
    }

    #[test]
    fn jest_skips_and_suite_errors_do_not_become_passing_tests() {
        let report = |suite: &str, tests: &str| {
            parse_other(&format!(
                "Test Suites: {suite}, 1 total\nTests: {tests}\nSnapshots: 0 total\nTime: 0.97 s\nRan all test suites."
            ))
        };
        assert_eq!(report("1 passed", "2 passed, 2 total").unwrap().passed, 2);
        assert!(report("1 skipped", "2 skipped, 2 total").unwrap().no_tests);
        assert_eq!(report("1 failed", "0 total"), None);
        assert_eq!(report("1 passed", "1 passed, 1 total, 2 failed"), None);
    }

    #[test]
    fn failure_names_are_bounded_by_count_and_unicode_characters() {
        let mut log = String::from("=== short test summary info ===\n");
        for i in 0..=MAX_FAILURES {
            log.push_str(&format!(
                "FAILED t.py::test_{i}[{}] - error\n",
                "π".repeat(300)
            ));
        }
        log.push_str(&format!("{} failed in 0.12s", MAX_FAILURES + 1));
        let t = parse_other(&log).unwrap();
        assert_eq!(t.failures.len(), MAX_FAILURES);
        assert_eq!(t.failures[0].chars().count(), MAX_NAME_CHARS);
    }

    const GO: &str = "\
=== RUN   TestRead
=== PAUSE TestRead
=== RUN   TestWrite
--- SKIP: TestWrite (0.00s)
=== CONT  TestRead
--- PASS: TestRead (0.01s)
PASS
ok  \texample.com/db\t0.023s
?   \texample.com/ui\t[no test files]
=== RUN   TestOpen
=== RUN   TestOpen/missing
    io_test.go:12: expected an error
--- FAIL: TestOpen (0.01s)
    --- FAIL: TestOpen/missing (0.01s)
FAIL
FAIL\texample.com/io\t0.030s
FAIL
";

    #[test]
    fn go_counts_top_level_tests_across_packages() {
        let first = GO.split_once("?   ").unwrap().0;
        let passed = parse_other(first).unwrap();
        assert_eq!((passed.passed, passed.failed, passed.skipped), (1, 0, 1));
        let t = parse_other(GO).unwrap();
        assert_eq!(t.framework, "go");
        assert_eq!((t.passed, t.failed, t.skipped), (1, 1, 1));
        assert_eq!(t.failures, ["TestOpen"]);
        assert!(!t.no_tests);
        for log in [
            "?   \texample.com/ui\t[no test files]",
            "testing: warning: no tests to run\nPASS\nok  \texample.com/ui\t0.005s [no tests to run]",
        ] {
            assert!(parse_other(log).unwrap().no_tests);
        }
    }

    #[test]
    fn go_requires_balanced_uncached_verbose_results() {
        for log in [
            "ok  \texample.com/db\t0.023s",
            "--- FAIL: TestAdd (0.00s)\nFAIL\nFAIL\tmath\t0.05s",
            "=== RUN   TestAdd\n--- PASS: TestAdd (0.00s)\nPASS",
            "=== RUN   TestAdd\n--- PASS: TestAdd (0.00s)\nPASS\nok  \tmath\t(cached)",
            "=== RUN   TestAdd\n--- PASS: TestSub (0.00s)\nPASS\nok  \tmath\t0.05s",
            "=== RUN   TestAdd/sub\nPASS\nok  \tmath\t0.05s",
            "?   \texample.com/ui\t[no test files]\n=== RUN   TestOpen",
            "FAIL\texample.com/db\t[build failed]\nFAIL",
        ] {
            assert_eq!(parse_other(log), None, "{log}");
        }
    }
}
