//! Offline paired replay. No launch, configuration, SSH or daemon access.
//! See docs/experiments/predict-pick.md for the input format and assumptions.
use anyhow::{Result, bail, ensure};
use fleet_core::{HostState, HostStatus, monitor::Requirements};
use serde::Deserialize;
use std::collections::{HashMap, VecDeque};

#[path = "predict_pick/measured.rs"]
mod measured;

const NAMES: [&str; 2] = ["A", "B"];
const FIXTURE: &str = include_str!("predict_pick.json");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Condition {
    Cold,
    Warm,
    Exclusive,
    Offline,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    workload: String,
    workers: [Condition; 2],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Ok([u32; 3]),
    Failed([u32; 3]),
    NoRun,
}

fn elapsed([wait, sync, run]: [u32; 3]) -> u64 {
    u64::from(wait) + u64::from(sync) + u64::from(run)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Trial {
    request: Request,
    actual: [Outcome; 2],
}

fn parse(input: &str) -> Result<Vec<Trial>> {
    let rows: Vec<Trial> = serde_json::from_str(input)?;
    ensure!(!rows.is_empty(), "Expected at least one pair");
    for (i, trial) in rows.iter().enumerate() {
        ensure!(
            !trial.request.workload.trim().is_empty(),
            "Empty workload on row {}",
            i + 1
        );
        for (worker, outcome) in trial.request.workers.iter().zip(trial.actual) {
            let rejected = matches!(worker, Condition::Exclusive | Condition::Offline);
            ensure!(
                rejected == (outcome == Outcome::NoRun),
                "Row {} requires a result for each eligible worker and no_run for each rejected worker",
                i + 1
            );
        }
    }
    Ok(rows)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Estimate {
    Seconds(u64),
    Sparse,
    RecentFailure,
    Rejected,
}

type History<'a> = HashMap<(&'a str, usize, Condition), VecDeque<Outcome>>;

fn estimate(history: &History<'_>, request: &Request, i: usize) -> Estimate {
    let key = (request.workload.as_str(), i, request.workers[i]);
    let Some(attempts) = history.get(&key) else {
        return Estimate::Sparse;
    };
    let mut seconds = Vec::new();
    for attempt in attempts {
        match attempt {
            Outcome::Failed(_) => return Estimate::RecentFailure,
            Outcome::NoRun => continue,
            Outcome::Ok(phases) => seconds.push(elapsed(*phases)),
        }
    }
    if seconds.len() < 3 {
        return Estimate::Sparse;
    }
    seconds.sort_unstable();
    Estimate::Seconds(seconds[1])
}

#[derive(Debug, Clone, Copy)]
struct Decision {
    current: Option<usize>,
    shadow: Option<usize>,
    estimates: [Estimate; 2],
}

fn predict(history: &History<'_>, request: &Request) -> Decision {
    let requirements = Requirements {
        needs: vec!["docker".into()],
        ..Default::default()
    };
    let workers = [0, 1].map(|i| HostStatus {
        name: NAMES[i].into(),
        primary: i == 0,
        capabilities: vec!["docker".into()],
        reachable: request.workers[i] != Condition::Offline,
        state: match request.workers[i] {
            Condition::Exclusive => HostState::Exclusive,
            Condition::Offline => HostState::Offline,
            _ => HostState::Idle,
        },
        images_ready: request.workers[i] == Condition::Warm,
        cores: 8,
        disk_free_gb: 64.0,
        ram_avail_gb: 16.0,
        ..Default::default()
    });
    let current = requirements
        .pick(&workers)
        .ok()
        .and_then(|host| NAMES.iter().position(|&name| name == host.name));
    let estimates = [0, 1].map(|i| {
        if requirements.pick([&workers[i]]).is_err() {
            Estimate::Rejected
        } else {
            estimate(history, request, i)
        }
    });
    let shadow = match estimates {
        [Estimate::Seconds(a), Estimate::Seconds(b)] if a < b => Some(0),
        [Estimate::Seconds(a), Estimate::Seconds(b)] if b < a => Some(1),
        _ => current,
    };
    Decision {
        current,
        shadow,
        estimates,
    }
}

#[derive(Default, Debug)]
struct Report {
    sparse_fallbacks: usize,
    disagreements: usize,
    paired_successes: usize,
    shadow_faster: usize,
    shadow_slower: usize,
    current_seconds: u64,
    shadow_seconds: u64,
    current_failures: usize,
    shadow_failures: usize,
}

fn replay(trials: &[Trial], mut log: impl FnMut(&Trial, Decision)) -> Report {
    let mut report = Report::default();
    let mut history = History::new();
    for trial in trials {
        let decision = predict(&history, &trial.request);
        log(trial, decision);
        // Reveal both paired measurements only after recording the prediction.
        for (i, outcome) in trial.actual.into_iter().enumerate() {
            if outcome == Outcome::NoRun {
                continue;
            }
            let key = (trial.request.workload.as_str(), i, trial.request.workers[i]);
            let attempts = history.entry(key).or_default();
            if attempts.len() == 3 {
                attempts.pop_front();
            }
            attempts.push_back(outcome);
        }
        let (Some(a), Some(b)) = (decision.current, decision.shadow) else {
            continue;
        };
        report.sparse_fallbacks += usize::from(decision.estimates.contains(&Estimate::Sparse));
        report.disagreements += usize::from(a != b);
        report.current_failures += usize::from(matches!(trial.actual[a], Outcome::Failed(_)));
        report.shadow_failures += usize::from(matches!(trial.actual[b], Outcome::Failed(_)));
        // A fast failure must never count as a time saving.
        if let [Outcome::Ok(x), Outcome::Ok(y)] = [trial.actual[a], trial.actual[b]] {
            let (x, y) = (elapsed(x), elapsed(y));
            report.paired_successes += 1;
            report.shadow_faster += usize::from(y < x);
            report.shadow_slower += usize::from(y > x);
            report.current_seconds += x;
            report.shadow_seconds += y;
        }
    }
    report
}

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let trials = match (args.next(), args.next()) {
        (None, None) => {
            println!("Synthetic paired replay.");
            parse(FIXTURE)?
        }
        (Some(flag), None) if flag == "--measured" => return measured::run(),
        (Some(flag), None) if flag == "--stdin" => {
            parse(&std::io::read_to_string(std::io::stdin())?)?
        }
        _ => bail!("Usage: predict_pick [--stdin|--measured]"),
    };
    println!("Workers and outcomes are ordered [A, B].");
    let report = replay(&trials, |trial, decision| {
        let name = |i: Option<usize>| i.map_or("-", |i| NAMES[i]);
        println!(
            "{:?} {:?} estimates={:?} current={} shadow={} actual={:?}",
            trial.request.workload,
            trial.request.workers,
            decision.estimates,
            name(decision.current),
            name(decision.shadow),
            trial.actual
        );
    });
    println!("{report:#?}");
    println!("Offline experiment only. Fleet selection is unchanged.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_earlier_comparable_results_can_change_the_prediction() {
        let mut decisions = Vec::new();
        replay(&parse(FIXTURE).unwrap(), |_, d| decisions.push(d));
        assert_eq!(decisions[5].estimates, [Estimate::Sparse; 2]);
        assert_eq!(decisions[6].shadow, Some(0));
        assert_eq!(decisions[7].current, Some(0));
        assert_eq!(
            decisions[7].estimates,
            [Estimate::Seconds(27), Estimate::Seconds(14)]
        );
        assert_eq!(decisions[7].shadow, Some(1));
        assert_eq!(decisions[12].estimates, [Estimate::Sparse; 2]);
        assert_eq!(decisions[14].shadow, Some(1));
        assert_eq!(decisions[15].estimates[1], Estimate::RecentFailure);
        assert_eq!(decisions[15].shadow, decisions[15].current);
    }

    #[test]
    fn sparse_history_and_ties_preserve_the_cache_preference() {
        let row = r#"{"request":{"workload":"x","workers":["cold","warm"]},"actual":[{"ok":[1,2,7]},{"ok":[1,2,7]}]}"#;
        let trials = parse(&format!("[{row},{row},{row},{row}]")).unwrap();
        let report = replay(&trials, |_, d| {
            assert_eq!(d.current, Some(1));
            assert_eq!(d.shadow, d.current);
        });
        assert_eq!(report.sparse_fallbacks, 3);
    }

    #[test]
    fn rejections_and_failures_are_not_successes() {
        let mut decisions = Vec::new();
        let report = replay(&parse(FIXTURE).unwrap(), |_, d| decisions.push(d));
        assert_eq!(decisions[10].estimates[1], Estimate::Rejected);
        assert_eq!(decisions[10].shadow, Some(0));
        assert_eq!(decisions[11].shadow, None);
        assert_eq!(report.sparse_fallbacks, 7);
        assert_eq!(report.paired_successes, 14);
        assert_eq!(report.disagreements, 4);
        assert_eq!(report.shadow_faster, 2);
        assert_eq!(report.shadow_slower, 1);
        assert_eq!(report.current_failures, 0);
        assert_eq!(report.shadow_failures, 1);
        assert_eq!(report.current_seconds, 438);
        assert_eq!(report.shadow_seconds, 436);
    }

    #[test]
    fn missing_results_and_observations_on_rejected_hosts_are_invalid() {
        assert!(parse("[]").is_err());
        assert!(parse(&FIXTURE.replacen("\"cold\"", "\"offline\"", 1)).is_err());
        assert!(parse(&FIXTURE.replacen("\"exclusive\"", "\"warm\"", 1)).is_err());
    }
}
