//! Accuracy of estimates saved before submission, across the selected workers.
//! Neither job identifiers nor workload keys leave the local database.
use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ForecastAccuracy {
    pub samples: u64,
    /// Median of absolute differences from the forecast, without rounding away short errors.
    pub median_abs_error_ms: u64,
    /// Actual totals in the recorded range, allowing one second for worker rounding.
    pub within_range: u64,
    /// Outside that range and off by at least five seconds and 20% of the forecast.
    pub large_errors: u64,
}

#[derive(Default)]
pub(super) struct Samples {
    errors: Vec<u64>,
    report: ForecastAccuracy,
}

impl Samples {
    pub(super) fn push(&mut self, estimate: TimeEstimate, job: &JobTiming) {
        if estimate.worker_ms == 0 {
            return;
        }
        let Some(result) = ForecastResult::compare(estimate, job) else {
            return;
        };
        let report = &mut self.report;
        let f = result.estimate;
        let error = result.delta_ms.unsigned_abs();
        self.errors.push(error);
        if (f.low_ms.saturating_sub(1_000)..=f.high_ms.saturating_add(1_000))
            .contains(&result.actual_ms)
        {
            report.within_range += 1;
        } else if error >= f.total_ms.div_ceil(5).max(5_000) {
            report.large_errors += 1;
        }
    }

    pub(super) fn finish(self) -> Option<ForecastAccuracy> {
        let Self {
            mut errors,
            mut report,
        } = self;
        let n = errors.len();
        if n == 0 {
            return None;
        }
        report.samples = n as u64;
        let (lower, middle, _) = errors.select_nth_unstable(n / 2);
        report.median_abs_error_ms = if n.is_multiple_of(2) {
            u64::midpoint(*lower.iter().max().expect("nonempty lower half"), *middle)
        } else {
            *middle
        };
        Some(report)
    }
}

#[cfg(test)]
mod tests;
