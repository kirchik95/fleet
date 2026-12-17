//! Nonzero exit codes grouped by shell convention. A code alone does not prove
//! the cause: a command can return 127 or 143 itself.
use fleet_core::monitor::daemon::statistics::Worker;
use serde::Serialize;
use std::collections::BTreeMap;
use std::fmt::Write;

const LISTED: usize = 8;

#[derive(Default, Debug, PartialEq, Eq, Serialize)]
pub(super) struct Groups {
    /// 1-125: the command reported its own result, such as failed tests.
    pub command: u64,
    /// 126-127: the shell could not execute or find the command.
    pub not_runnable: u64,
    /// 129-192: 128 plus a signal number, such as 143 for SIGTERM.
    pub signal: u64,
    /// Every other nonzero code, including 128 and negative values.
    pub other: u64,
}

impl Groups {
    pub(super) fn rows(&self) -> [(&'static str, u64); 4] {
        [
            ("1-125 command result", self.command),
            ("126-127 not runnable", self.not_runnable),
            ("129-192 signal", self.signal),
            ("other", self.other),
        ]
    }

    fn add(&mut self, code: i32, count: u64) {
        *match code {
            1..=125 => &mut self.command,
            126..=127 => &mut self.not_runnable,
            129..=192 => &mut self.signal,
            _ => &mut self.other,
        } += count;
    }
}

#[derive(Default, Debug)]
pub(super) struct Exits {
    /// Ascending by code, like `workers[].failures`.
    pub codes: Vec<(i32, u64)>,
    pub groups: Groups,
}

impl Exits {
    pub(super) fn from_workers(workers: &[Worker]) -> Self {
        let mut codes = BTreeMap::<i32, u64>::new();
        for &(code, count) in workers.iter().flat_map(|w| &w.failures) {
            *codes.entry(code).or_default() += count;
        }
        let mut groups = Groups::default();
        for (&code, &count) in &codes {
            groups.add(code, count);
        }
        Self {
            codes: codes.into_iter().collect(),
            groups,
        }
    }

    /// Add fields to `analytics`. Existing fields keep their names and meaning.
    pub(super) fn attach(&self, analytics: &mut serde_json::Value) -> serde_json::Result<()> {
        analytics["exit_codes"] = serde_json::to_value(&self.codes)?;
        analytics["exit_groups"] = serde_json::to_value(&self.groups)?;
        Ok(())
    }

    pub(super) fn describe(&self, text: &mut String) -> std::fmt::Result {
        if self.codes.is_empty() {
            return Ok(());
        }
        let groups = self
            .groups
            .rows()
            .into_iter()
            .filter(|(_, count)| *count > 0)
            .map(|(name, count)| format!("{name} × {count}"))
            .collect::<Vec<_>>();
        write!(text, "\nBy exit code: {}", groups.join(" · "))?;
        let mut frequent = self.codes.clone();
        frequent.sort_by_key(|&(code, count)| (std::cmp::Reverse(count), code));
        let listed = frequent
            .iter()
            .take(LISTED)
            .map(|(code, count)| format!("{code} × {count}"))
            .collect::<Vec<_>>();
        write!(text, "\nExit codes: {}", listed.join(" · "))?;
        if frequent.len() > LISTED {
            write!(text, " · +{} more", frequent.len() - LISTED)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn total(exits: &Exits) -> u64 {
        exits.codes.iter().map(|(_, count)| count).sum()
    }

    fn worker(failures: &[(i32, u64)]) -> Worker {
        Worker {
            failures: failures.to_vec(),
            ..Default::default()
        }
    }

    #[test]
    fn groups_follow_shell_ranges_at_each_boundary() {
        let exits = Exits::from_workers(&[worker(&[
            (-1, 1),
            (1, 1),
            (125, 1),
            (126, 1),
            (127, 1),
            (128, 1),
            (129, 1),
            (192, 1),
            (193, 1),
            (255, 1),
        ])]);
        assert_eq!(
            exits.groups,
            Groups {
                command: 2,
                not_runnable: 2,
                signal: 2,
                other: 4,
            }
        );
        assert_eq!(total(&exits), 10);
    }

    #[test]
    fn workers_are_summed_and_groups_match_the_total() {
        let exits = Exits::from_workers(&[
            worker(&[(1, 103), (101, 7), (143, 6)]),
            worker(&[(1, 48), (101, 14), (127, 3), (128, 1), (143, 1)]),
            worker(&[]),
        ]);
        assert_eq!(
            exits.codes,
            [(1, 151), (101, 21), (127, 3), (128, 1), (143, 7)]
        );
        let grouped: u64 = exits.groups.rows().iter().map(|(_, count)| count).sum();
        assert_eq!(grouped, total(&exits));
        let mut text = String::new();
        exits.describe(&mut text).unwrap();
        assert_eq!(
            text,
            "\nBy exit code: 1-125 command result × 172 · 126-127 not runnable × 3 · 129-192 signal × 7 · other × 1\
             \nExit codes: 1 × 151 · 101 × 21 · 143 × 7 · 127 × 3 · 128 × 1"
        );
    }

    #[test]
    fn long_code_lists_are_shortened_and_clean_reports_stay_silent() {
        let many = (1..=10).map(|code| (code, 1)).collect::<Vec<_>>();
        let mut text = String::new();
        Exits::from_workers(&[worker(&many)])
            .describe(&mut text)
            .unwrap();
        assert!(text.ends_with("8 × 1 · +2 more"));
        let mut empty = String::new();
        Exits::from_workers(&[worker(&[])])
            .describe(&mut empty)
            .unwrap();
        assert!(empty.is_empty());
    }

    #[test]
    fn json_fields_are_added_without_touching_existing_ones() {
        let mut analytics = serde_json::json!({"failed": 4});
        Exits::from_workers(&[worker(&[(1, 3), (137, 1)])])
            .attach(&mut analytics)
            .unwrap();
        assert_eq!(
            analytics,
            serde_json::json!({
                "failed": 4,
                "exit_codes": [[1, 3], [137, 1]],
                "exit_groups": {"command": 3, "not_runnable": 0, "signal": 1, "other": 0},
            })
        );
    }
}
