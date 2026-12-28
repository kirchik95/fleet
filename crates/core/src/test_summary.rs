//! Test results from complete job logs. A missing result is distinct from a run of zero tests.

use regex::Regex;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::sync::LazyLock;

/// Transport limit shared by clients fetching a full log for test results.
pub const MAX_LOG_BYTES: usize = 4 * 1024 * 1024;
pub(crate) const MAX_FAILURES: usize = 20;
pub(crate) const MAX_NAME_CHARS: usize = 256;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestSummary {
    pub framework: String,
    pub passed: u64,
    pub failed: u64,
    pub skipped: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub measured: u64,
    pub filtered_out: u64,
    pub no_tests: bool,
    pub failures: Vec<String>,
}

fn is_zero(count: &u64) -> bool {
    *count == 0
}

/// Pass the full log. A tail can contain a complete suite while omitting earlier suites.
pub fn parse_tests(log: &str) -> Option<TestSummary> {
    parse_cargo(log).or_else(|| crate::other_tests::parse_other(log))
}

pub fn strip_ansi(text: &str) -> Cow<'_, str> {
    static ANSI: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\))").unwrap()
    });
    if text.contains('\x1b') {
        ANSI.replace_all(text, "")
    } else {
        Cow::Borrowed(text)
    }
}

/// Aggregate libtest's normal and quiet output across binaries and doctests.
pub fn parse_cargo(log: &str) -> Option<TestSummary> {
    static RUNNING: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^running ([0-9]+) tests?$").unwrap());

    let mut total = TestSummary {
        framework: "cargo".into(),
        ..TestSummary::default()
    };
    let mut completed = false;
    let mut announced = false;
    let mut expected = None;
    let mut names = Vec::new();
    let mut in_list = false;

    for raw in log.lines() {
        let plain = strip_ansi(raw);
        let line = plain.trim();
        if line.starts_with("Running unittests ")
            || line.starts_with("Running tests/")
            || line.starts_with("Doc-tests ")
        {
            if announced || expected.is_some() {
                return None;
            }
            announced = true;
        } else if let Some(header) = RUNNING.captures(line) {
            if expected.replace(header[1].parse().ok()?).is_some() {
                return None;
            }
            announced = false;
        } else if line.starts_with("test result:") {
            add_cargo_result(&mut total, expected.take()?, line, &mut names)?;
            completed = true;
            in_list = false;
        } else if expected.is_some() && names.len() < MAX_FAILURES {
            // A blank line after "failures:" introduces captured output. The
            // final indented list instead repeats names from the progress lines.
            in_list = in_list && plain.starts_with("    ") && !line.is_empty();
            let name = line
                .strip_prefix("test ")
                .and_then(|test| test.strip_suffix(" ... FAILED"))
                .or_else(|| line.strip_suffix(" --- FAILED"))
                .or(in_list.then_some(line));
            if let Some(name) = name {
                let name = name.strip_suffix(" - should panic").unwrap_or(name);
                let name: String = name.chars().take(MAX_NAME_CHARS).collect();
                if !name.is_empty() && !names.contains(&name) {
                    names.push(name);
                }
            }
            in_list |= line == "failures:";
        }
    }
    total.no_tests = total.passed == 0 && total.failed == 0 && total.measured == 0;
    (completed && !announced && expected.is_none()).then_some(total)
}

fn add_cargo_result(
    total: &mut TestSummary,
    expected: u64,
    line: &str,
    names: &mut Vec<String>,
) -> Option<()> {
    static RESULT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^test result: (ok|FAILED)\. ([0-9]+) passed; ([0-9]+) failed; ",
            r"([0-9]+) ignored; ([0-9]+) measured; ([0-9]+) filtered out",
            r"(?:; finished in [0-9]+(?:\.[0-9]+)?s)?$"
        ))
        .unwrap()
    });

    let fields = RESULT.captures(line)?;
    let passed: u64 = fields[2].parse().ok()?;
    let failed = fields[3].parse().ok()?;
    let ignored = fields[4].parse().ok()?;
    let measured = fields[5].parse().ok()?;
    let filtered = fields[6].parse().ok()?;
    let count = passed
        .checked_add(failed)?
        .checked_add(ignored)?
        .checked_add(measured)?;
    if count != expected || (&fields[1] == "FAILED") != (failed > 0) {
        return None;
    }

    total.passed = total.passed.checked_add(passed)?;
    total.failed = total.failed.checked_add(failed)?;
    total.skipped = total.skipped.checked_add(ignored)?;
    total.measured = total.measured.checked_add(measured)?;
    total.filtered_out = total.filtered_out.checked_add(filtered)?;
    let keep = (MAX_FAILURES - total.failures.len()).min(failed as usize);
    total.failures.extend(names.drain(..).take(keep));
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASS: &str = "running 1 test
test runs ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.02s";

    const WORKSPACE: &str = "     Running unittests src/lib.rs (target/debug/deps/core-123)

running 2 tests
test one ... ok
test two ... ignored, requires network

test result: ok. 1 passed; 0 failed; 1 ignored; 0 measured; 2 filtered out; finished in 0.01s

     Running tests/integration.rs (target/debug/deps/integration-456)

running 2 tests
test api::works ... ok
test api::fails ... FAILED

failures:

---- api::fails stdout ----
thread 'api::fails' panicked at tests/integration.rs:29:5:
    assertion failed

failures:
    api::fails

test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 4 filtered out; finished in 1.10s

   Doc-tests core

running 1 test
test src/lib.rs - example (line 3) ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.10s";

    #[test]
    fn keeps_failures_in_the_middle_across_binaries_and_doctests() {
        let noise = "other output\n".repeat(10_000);
        let log = format!("{noise}{WORKSPACE}\n{noise}");
        assert_eq!(
            parse_tests(&log),
            Some(TestSummary {
                framework: "cargo".into(),
                passed: 3,
                failed: 1,
                skipped: 1,
                measured: 0,
                filtered_out: 6,
                no_tests: false,
                failures: vec!["api::fails".into()],
            })
        );
    }

    #[test]
    fn accepts_quiet_colored_output_and_the_final_failure_list() {
        let log = "running 3 tests\r\n. 1/3\r\n\x1b[31mfirst --- FAILED\x1b[0m\r\n\
                   failures:\r\n    first\r\n    src/lib.rs - Example (line 18)\r\n\
                   test result: \x1b[1;31mFAILED\x1b[0m. 1 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out";
        let result = parse_tests(log).unwrap();
        assert_eq!(result.failed, 2);
        assert_eq!(result.failures, ["first", "src/lib.rs - Example (line 18)"]);
    }

    #[test]
    fn distinguishes_filtered_or_ignored_runs_from_success() {
        let filtered = "running 0 tests\n\
            test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 7 filtered out; finished in 0.00s";
        let ignored = "running 2 tests\nii\n\
            test result: ok. 0 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out; finished in 0.00s";
        let summary = parse_tests(filtered).unwrap();
        assert!(summary.no_tests);
        assert_eq!(summary.filtered_out, 7);
        let summary = parse_tests(ignored).unwrap();
        assert!(summary.no_tests);
        assert_eq!(summary.skipped, 2);

        let summary = parse_tests(&format!("{PASS}\n{filtered}")).unwrap();
        assert!(!summary.no_tests);
        assert_eq!(summary.passed, 1);
        assert!(summary.failures.is_empty());
    }

    #[test]
    fn benchmarks_are_work_even_when_no_unit_tests_were_selected() {
        let bench = "running 3 tests\n\
            test result: ok. 0 passed; 0 failed; 0 ignored; 3 measured; 0 filtered out";
        let result = parse_cargo(bench).unwrap();
        assert!(!result.no_tests);
        assert_eq!((result.measured, result.passed), (3, 0));
        let mixed = parse_cargo(&format!("{bench}\n{PASS}\n{bench}")).unwrap();
        assert_eq!((mixed.measured, mixed.passed), (6, 1));
        let ordinary = parse_cargo(PASS).unwrap();
        let legacy = serde_json::to_value(&ordinary).unwrap();
        assert!(legacy.get("measured").is_none());
        assert_eq!(
            serde_json::from_value::<TestSummary>(legacy).unwrap(),
            ordinary
        );
    }

    #[test]
    fn rejects_missing_redirected_and_partial_logs() {
        for log in [
            "",
            "cargo test > tests.log 2>&1",
            "Finished `dev` profile",
            "running 1 test\ntest runs ... ok",
            PASS.strip_prefix("running 1 test\n").unwrap(),
            PASS.strip_suffix("02s").unwrap(),
        ] {
            assert_eq!(parse_tests(log), None, "{log}");
        }
        for suffix in [
            "Running unittests src/lib.rs (target/debug/deps/core-123)",
            "Doc-tests core",
            "running 0 tests",
            "running 2 tests\n.",
            "running 1 test\ntest result: ok. 1 passed;",
        ] {
            assert_eq!(parse_tests(&format!("{PASS}\n{suffix}")), None, "{suffix}");
        }
        assert_eq!(parse_cargo(&format!("running 1 test\n{PASS}")), None);
    }

    #[test]
    fn rejects_inconsistent_counts_status_and_overflow() {
        assert_eq!(parse_cargo(&PASS.replace("1 passed", "2 passed")), None);
        assert_eq!(parse_cargo(&PASS.replace("ok.", "FAILED.")), None);
        let huge = PASS.replace("0 filtered", &format!("{} filtered", u64::MAX));
        assert_eq!(parse_cargo(&format!("{huge}\n{huge}")), None);
    }

    #[test]
    fn bounds_names_without_losing_failure_counts() {
        let count = MAX_FAILURES + 2;
        let mut log = format!("running {count} tests\n");
        for i in 0..count {
            log.push_str(&format!(
                "test {i}_{} ... FAILED\n",
                "я".repeat(MAX_NAME_CHARS)
            ));
        }
        log.push_str(&format!(
            "test result: FAILED. 0 passed; {count} failed; 0 ignored; 0 measured; 0 filtered out"
        ));
        let summary = parse_cargo(&format!("{log}\n{log}")).unwrap();
        assert_eq!(summary.failed, 2 * count as u64);
        assert_eq!(summary.failures.len(), MAX_FAILURES);
        assert_eq!(summary.failures[0].chars().count(), MAX_NAME_CHARS);
    }
}
