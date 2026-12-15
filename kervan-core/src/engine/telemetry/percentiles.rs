//! Nearest-rank percentile helpers for telemetry latency summaries (#1167).

/// Nearest-rank percentile over an ascending slice (`p` in 1..=100).
/// Returns `None` for an empty slice; clamps `p` into 1..=100 so callers
/// cannot under/overflow the rank calculation.
pub fn nearest_rank(sorted: &[u64], percentile: u8) -> Option<u64> {
    if sorted.is_empty() {
        return None;
    }
    let p = usize::from(percentile.clamp(1, 100));
    let rank = (p * sorted.len()).div_ceil(100).clamp(1, sorted.len());
    Some(sorted[rank - 1])
}

/// TTFT summary over the non-null `first_token_ms` samples in a window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TtftPercentiles {
    pub p50: Option<u64>,
    pub p90: Option<u64>,
    pub p99: Option<u64>,
    pub samples: u64,
}

/// Sort the samples in place and compute the p50/p90/p99 nearest-rank
/// percentiles. An empty sample set yields all-`None` with `samples = 0`.
pub fn summarize(mut samples: Vec<u64>) -> TtftPercentiles {
    samples.sort_unstable();
    let samples_count = samples.len() as u64;
    TtftPercentiles {
        p50: nearest_rank(&samples, 50),
        p90: nearest_rank(&samples, 90),
        p99: nearest_rank(&samples, 99),
        samples: samples_count,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_rank_matches_sorted_positions() {
        let values = [10, 20, 30, 40, 50, 60, 70, 80, 90, 100];
        assert_eq!(nearest_rank(&values, 50), Some(50));
        assert_eq!(nearest_rank(&values, 90), Some(90));
        assert_eq!(nearest_rank(&values, 99), Some(100));
        assert_eq!(nearest_rank(&[7], 99), Some(7));
        assert_eq!(nearest_rank(&[], 50), None);
    }

    #[test]
    fn summarize_sorts_and_counts_samples() {
        let summary = summarize(vec![300, 100, 200, 400, 500]);
        assert_eq!(summary.samples, 5);
        assert_eq!(summary.p50, Some(300));
        assert_eq!(summary.p90, Some(500));
        assert_eq!(summary.p99, Some(500));
        assert_eq!(summarize(Vec::new()), TtftPercentiles::default());
    }
}
