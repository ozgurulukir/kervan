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
    /// Start one API attempt (retries and fallbacks included). Returns the
    /// turn's first-request anchor (TTFT) and this attempt's start anchor
    /// (watchdog thresholds).
    pub(super) fn begin_attempt(&mut self) -> (Instant, Instant) {
        let attempt_started_at = Instant::now();
        self.attempts = self.attempts.saturating_add(1);
        let turn_started_at = *self.api_started_at.get_or_insert(attempt_started_at);
        (turn_started_at, attempt_started_at)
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
        let (first, first_attempt) = tracker.begin_attempt();
        let (second, second_attempt) = tracker.begin_attempt();
        assert_eq!(
            first, second,
            "TTFT anchor is the first attempt of the turn"
        );
        assert!(second_attempt >= first_attempt);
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
