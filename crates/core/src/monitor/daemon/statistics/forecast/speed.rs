//! Effective sync speed includes preparation and transport. Small payloads
//! mostly measure setup latency, so leave those estimates alone.
use super::{MIN_SAMPLES, Run, TimeEstimate, median};

const MIN_BYTES: u64 = 1024 * 1024;

struct Transfer {
    bytes: u64,
    ms: u64,
    bytes_per_second: u64,
}

impl Transfer {
    fn measured(run: &Run) -> Option<Self> {
        let bytes = run.sync_bytes.filter(|&b| b >= MIN_BYTES)?;
        let ms = run.sync.filter(|&ms| ms > 0)?;
        let rate = u128::from(bytes) * 1000 / u128::from(ms);
        Some(Self {
            bytes,
            ms,
            bytes_per_second: u64::try_from(rate).ok().filter(|&v| v > 0)?,
        })
    }
}

// Require the larger observation to be at most 25% above the smaller one.
fn comparable(a: u64, b: u64) -> bool {
    u128::from(a.max(b)) * 4 <= u128::from(a.min(b)) * 5
}

// Runs are already filtered by worker, workload, outcome and overlap, newest
// first. Never reach past a missing or empty recent transfer to find a trend.
fn recent_sync(runs: &[Run], baseline: u64) -> Option<u64> {
    let [a, b, c, older @ ..] = runs else {
        return None;
    };
    let recent = [
        Transfer::measured(a)?,
        Transfer::measured(b)?,
        Transfer::measured(c)?,
    ];
    let sizes = recent.each_ref().map(|t| t.bytes);
    let rates = recent.each_ref().map(|t| t.bytes_per_second);
    let smallest = *sizes.iter().min()?;
    let largest = *sizes.iter().max()?;
    let slowest = *rates.iter().min()?;
    let fastest = *rates.iter().max()?;
    if !comparable(smallest, largest) || !comparable(slowest, fastest) {
        return None;
    }
    let earlier: Vec<_> = older
        .iter()
        .filter_map(Transfer::measured)
        .filter(|t| comparable(t.bytes, smallest) && comparable(t.bytes, largest))
        .map(|t| t.bytes_per_second)
        .collect();
    if earlier.len() < MIN_SAMPLES {
        return None;
    }
    // All three rates must move in the same direction by a factor of 1.5.
    // Never use a speedup to raise a baseline dominated by smaller transfers.
    let previous = u128::from(median(earlier));
    let ms = median(recent.iter().map(|t| t.ms).collect());
    let faster = u128::from(slowest) * 2 >= previous * 3 && ms < baseline;
    let slower = u128::from(fastest) * 3 <= previous * 2 && ms > baseline;
    (faster || slower).then_some(ms)
}

pub(super) fn adjust(estimate: &mut TimeEstimate, runs: &[Run]) {
    let Some(baseline) = estimate.sync_ms else {
        return;
    };
    let Some(sync) = recent_sync(runs, baseline) else {
        return;
    };
    // Shift only the sync contribution. Keep the original sample count and
    // extremes so the recommendation's range check still sees every outlier.
    let Some(total) = estimate
        .total_ms
        .checked_sub(baseline)
        .and_then(|ms| ms.checked_add(sync))
    else {
        return;
    };
    let candidate = TimeEstimate {
        sync_ms: Some(sync),
        total_ms: total,
        ..estimate.clone()
    };
    if candidate.is_valid() {
        *estimate = candidate;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::WorkerForecast;
    use crate::monitor::daemon::statistics::forecast::estimate;

    fn run(ms: u64) -> Run {
        Run {
            total: ms + 2000,
            select: 0,
            wait: 0,
            sync: Some(ms),
            sync_bytes: Some(4 * MIN_BYTES),
            submit: 0,
            worker: 2000,
            setup: None,
        }
    }

    #[test]
    fn sustained_changes_work_in_both_directions_but_wide_ranges_block_advice() {
        let stable = WorkerForecast {
            host: "other".into(),
            estimate: estimate(&[run(20_000), run(20_000), run(20_000)]),
            ..Default::default()
        };
        for (old, new) in [(4000, 1000), (1000, 4000)] {
            let runs = [run(new), run(new), run(new), run(old), run(old), run(old)];
            let prediction = estimate(&runs).unwrap();
            assert!(prediction.is_valid());
            assert_eq!(prediction.sync_ms, Some(new));
            assert_eq!(prediction.total_ms, 2000 + new);
            assert_eq!((prediction.low_ms, prediction.high_ms), (3000, 6000));
            let candidate = WorkerForecast {
                host: "worker".into(),
                estimate: Some(prediction),
                ..Default::default()
            };
            assert_eq!(candidate.savings_over(&stable), None);
        }
    }

    #[test]
    fn sync_speed_needs_repeated_comparable_measurements() {
        let runs = || {
            [
                run(1000),
                run(1000),
                run(1000),
                run(4000),
                run(4000),
                run(4000),
            ]
        };
        assert_eq!(recent_sync(&runs()[..5], 4000), None);
        for bytes in [None, Some(0), Some(MIN_BYTES - 1), Some(8 * MIN_BYTES)] {
            for index in [0, 3] {
                let mut sample = runs();
                sample[index].sync_bytes = bytes;
                assert_eq!(recent_sync(&sample, 4000), None);
            }
        }
        for ms in [0, 300, 1800, 4000] {
            let mut sample = runs();
            sample[1] = run(ms);
            assert_eq!(recent_sync(&sample, 4000), None);
        }
        let modest = [
            run(3000),
            run(3000),
            run(3000),
            run(4000),
            run(4000),
            run(4000),
        ];
        assert_eq!(recent_sync(&modest, 4000), None);
    }

    #[test]
    fn sync_speed_compares_rates_instead_of_durations_alone() {
        let mut runs = [
            run(1000),
            run(1000),
            run(1000),
            run(1250),
            run(1250),
            run(1250),
        ];
        assert_eq!(recent_sync(&runs, 1250), None);
        // The same durations with 25% more recent bytes imply a 1.5625x rate.
        for r in &mut runs[..3] {
            r.sync_bytes = Some(5 * MIN_BYTES);
        }
        assert_eq!(recent_sync(&runs, 1250), Some(1000));
        runs[0].sync_bytes = Some(5 * MIN_BYTES + 1);
        assert_eq!(recent_sync(&runs, 1250), None);
    }

    #[test]
    fn sync_speed_keeps_the_baseline_when_a_shift_would_leave_the_observed_range() {
        let mut runs = [
            run(1000),
            run(1000),
            run(1000),
            run(4000),
            run(4000),
            run(4000),
        ];
        for r in &mut runs[..3] {
            r.worker += 3000;
            r.total += 3000;
        }
        let original = estimate(&runs).unwrap();
        assert_eq!((original.sync_ms, original.total_ms), (Some(2500), 6000));
        assert!(original.is_valid());
    }
}
