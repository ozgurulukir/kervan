//! Tick reporting and pure governance helpers for the fixture engine.

use crate::mesh::events_feed::{EventKind, FeedEvent};
use chrono::{DateTime, Timelike, Utc};

/// Result of one [`FixtureEngine`](crate::engine::fixture::FixtureEngine)
/// tick: which fixtures fired (by id) and which were skipped as
/// `(id, reason)` — quiet hours, hop limit, etc.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TickReport {
    /// Ids of fixtures that were dispatched this tick.
    pub fired: Vec<String>,
    /// `(id, reason)` for every due fixture the engine declined to fire.
    pub skipped: Vec<(String, String)>,
}

/// Truncate a run summary for the feed line (char-boundary safe).
pub(super) fn truncate_summary(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

/// The `fixture.run.skip` feed record for a declined fire (issue #172 gap 2):
/// a governance skip must be auditable in the live feed, not only in the
/// in-memory [`TickReport`] — the 2026-10-17 self-feed loop diagnosis was
/// blinded exactly by this hole. Pure so the wire shape stays test-pinned;
/// the emission itself rides `emit_global` (a no-op until the daemon
/// bootstrap installs the feed).
pub(super) fn skip_event(spec_id: &str, chain: &str, reason: &str) -> FeedEvent {
    FeedEvent::new(EventKind::FixtureRunSkip)
        .reason(format!("fixture '{spec_id}' skipped: {reason}"))
        .correlation_id(chain.to_string())
        .extra("fixture", serde_json::Value::from(spec_id.to_string()))
        .extra("reason", serde_json::Value::from(reason.to_string()))
}

/// Whether `now`'s UTC hour falls inside the quiet window `q.0..q.1`.
///
/// Pure (no clock reads). The window wraps midnight: `(23, 7)` is quiet
/// 23:00–06:59. `start == end` degenerates to "never quiet" (empty window);
/// the `end` hour itself is not quiet (half-open window).
pub(super) fn in_quiet_hours(q: (u8, u8), now: DateTime<Utc>) -> bool {
    let (start, end) = q;
    let hour = u8::try_from(now.hour()).unwrap_or(0);
    if start == end {
        false
    } else if start < end {
        (start..end).contains(&hour)
    } else {
        hour >= start || hour < end
    }
}
