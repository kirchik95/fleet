//! A fast prefilter for complete logs, shared with the direct SSH watcher.
//! Keep the pattern valid in both Rust and LC_ALL=C grep -E.
use regex::Regex;
use std::sync::LazyLock;

pub(super) const PATTERN: &str = concat!(
    r"test result:|filtered out|test session starts|short test summary|",
    r"(passed|failed|skipped|deselected).* in [0-9]|no tests ran|",
    r"No tests found|Test Suites:|=== RUN|\[no test",
);

pub(super) fn likely(log: &str) -> bool {
    static HINT: LazyLock<Regex> = LazyLock::new(|| Regex::new(PATTERN).unwrap());
    HINT.is_match(log)
}
