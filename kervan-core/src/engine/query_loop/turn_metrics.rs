//! Per-logical-turn TTFT and attempt tracking for telemetry (#1167).

use std::time::Instant;

use crate::engine::telemetry::types::TurnMetrics;

/// Counts API attempts across retries/fallbacks and remembers the first
/// request anchor of the logical turn so TTFT includes header latency and
/// retry backoff. Reset once the turn's telemetry row is recorded.
#[derive(Debug, Default)]
pub(super) struct TurnMetricsTracker {
    attempts: u32,
    first_token_ms: Option<u64>,
    api_started_at: Option<Instant>,
}

impl TurnMetricsTracker {
    /// Start one API attempt (retries and fallbacks included) and return the
    /// turn's first-request anchor for `StreamTiming::start`.
    pub(super) fn begin_attempt(&mut self) -> Instant {
        self.attempts = self.attempts.saturating_add(1);
        *self.api_started_at.get_or_insert_with(Instant::now)
    }

    /// Fold an ingest probe's first-token latency in; the first ever observed
    /// token wins even across a partial-output retry.
    pub(super) fn absorb(&mut self, first_token_ms: Option<u64>) {
        if self.first_token_ms.is_none() {
            self.first_token_ms = first_token_ms;
        }
    }

    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(super) fn snapshot(&self) -> TurnMetrics {
        TurnMetrics {
            first_token_ms: self.first_token_ms,
            attempts: self.attempts,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attempts_accumulate_and_first_anchor_sticks_until_reset() {
        let mut tracker = TurnMetricsTracker::default();
        let first = tracker.begin_attempt();
        let second = tracker.begin_attempt();
        assert_eq!(first, second, "anchor is the first attempt of the turn");
        tracker.absorb(Some(120));
        tracker.absorb(Some(999));
        let snap = tracker.snapshot();
        assert_eq!(snap.first_token_ms, Some(120));
        assert_eq!(snap.attempts, 2);
        tracker.reset();
        let snap = tracker.snapshot();
        assert_eq!(snap.first_token_ms, None);
        assert_eq!(snap.attempts, 0, "store floors 0 to the legacy default 1");
    }
}
