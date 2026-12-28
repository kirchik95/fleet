//! Offline replay of the macOS series. See docs/experiments/paired-pick.md.
use super::{HostStatus, NAMES, Requirements, Result};
use serde::Deserialize;

#[derive(Deserialize)]
struct Pair {
    auto: String,
    // Both readings are required to reconstruct a two-worker decision.
    snapshot: Option<[HostStatus; 2]>,
    elapsed_ms: [u32; 2],
    duration_s: [u32; 2],
    exit_code: [i32; 2],
}

fn median(mut values: [u32; 3]) -> u32 {
    values.sort_unstable();
    values[1]
}

fn predict(history: &[Pair; 3], current: usize) -> usize {
    if history.iter().any(|pair| pair.exit_code != [0, 0]) {
        return current;
    }
    let times = [0, 1].map(|i| median(history.each_ref().map(|p| p.elapsed_ms[i])));
    if times[1 - current] < times[current] {
        1 - current
    } else {
        current
    }
}

pub(super) fn run() -> Result<()> {
    let rows: Vec<Pair> = serde_json::from_str(include_str!("measured.json"))?;
    let req = Requirements {
        needs: vec!["macos".into()],
        exclusive: true,
        ..Default::default()
    };
    let mut totals = [0_u64; 2];
    let mut failures = [0; 2];
    let mut comparable = 0;
    println!(
        "Recorded macOS pairs [A, B]. The two-worker replay excludes the rest of the catalog."
    );
    for (i, row) in rows.iter().enumerate() {
        print!("pair={} auto={}", i + 1, row.auto);
        if let Some(hosts) = &row.snapshot {
            let scores = hosts
                .each_ref()
                .map(|h| req.evaluate(h).map_err(|why| anyhow::anyhow!("{why}")));
            let [a, b] = scores;
            let chosen = req.pick(hosts).map_err(anyhow::Error::msg)?;
            let current = usize::from(chosen.name == NAMES[1]);
            print!(" scores=[{:.3}, {:.3}] pair_pick={}", a?, b?, chosen.name);
            if i >= 3 {
                let history: &[Pair; 3] = rows[i - 3..i].try_into()?;
                let shadow = predict(history, current);
                let durations = [0, 1].map(|j| median(history.each_ref().map(|p| p.duration_s[j])));
                print!(" prior_duration_s={durations:?} shadow={}", NAMES[shadow]);
                for (j, worker) in [current, shadow].into_iter().enumerate() {
                    failures[j] += usize::from(row.exit_code[worker] != 0);
                }
                if row.exit_code[current] == 0 && row.exit_code[shadow] == 0 {
                    comparable += 1;
                    totals[0] += u64::from(row.elapsed_ms[current]);
                    totals[1] += u64::from(row.elapsed_ms[shadow]);
                }
            }
        }
        println!(
            " elapsed_ms={:?} exit_code={:?}",
            row.elapsed_ms, row.exit_code
        );
    }
    println!(
        "Two-worker replay [pair_pick, shadow]: comparable={comparable}, elapsed_ms={totals:?}, failures={failures:?}"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_strict_advantage_after_three_successful_pairs_changes_the_choice() {
        let mut history: [Pair; 3] = std::array::from_fn(|_| Pair {
            auto: "outside".into(),
            snapshot: None,
            duration_s: [19, 20],
            elapsed_ms: [23_000, 21_000],
            exit_code: [0, 0],
        });
        assert_eq!(predict(&history, 0), 1);
        history[0].exit_code[1] = 1;
        assert_eq!(predict(&history, 0), 0);
        history[0].exit_code[1] = 0;
        history[0].elapsed_ms[0] = 21_000;
        history[1].elapsed_ms[0] = 21_000;
        assert_eq!(predict(&history, 0), 0);
    }
}
