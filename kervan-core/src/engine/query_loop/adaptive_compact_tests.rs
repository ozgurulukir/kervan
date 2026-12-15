use crate::engine::compact::{adaptive_keep_recent, record_compact_feedback};
use crate::engine::query_engine::{AdaptiveCompactTracker, CompactResult};

#[test]
fn initial_recommendation_matches_historical_default() {
    // The tracker starts at 10 — identical to the pre-adaptive hardcoded
    // KEEP_RECENT — so the first compact of a session is unchanged.
    let tracker = AdaptiveCompactTracker::new();
    assert_eq!(adaptive_keep_recent(&tracker), 10);
}

#[test]
fn keep_recent_is_clamped_to_safe_band() {
    let mut tracker = AdaptiveCompactTracker::new();
    tracker.keep_recent = 2;
    assert_eq!(adaptive_keep_recent(&tracker), 8);
    tracker.keep_recent = 500;
    assert_eq!(adaptive_keep_recent(&tracker), 30);
}

#[test]
fn good_compression_lets_tracker_shrink_keep() {
    // Sustained good compression + no repeated topics should trend the
    // tracker's keep_recent down (floor 8 via the policy clamp).
    let mut tracker = AdaptiveCompactTracker::new();
    for _ in 0..5 {
        tracker.record_compact(
            &CompactResult {
                tokens_saved: 900,
                summary_tokens: 0,
                tokens_before: 1000,
                tokens_after: 100,
            },
            false,
        );
    }
    assert!(tracker.recommended_keep_recent() < 10);
    assert_eq!(adaptive_keep_recent(&tracker), 8);
}

#[test]
fn feedback_records_estimated_tokens() {
    let mut tracker = AdaptiveCompactTracker::new();
    // Empty message list -> tokens_after 0, all "before" tokens saved.
    record_compact_feedback(&mut tracker, &[], 1234);
    assert_eq!(tracker.compact_count, 1);
    assert_eq!(tracker.history.len(), 1);
    assert_eq!(tracker.history[0].tokens_before, 1234);
    assert_eq!(tracker.history[0].tokens_after, 0);
    assert!(!tracker.history[0].user_repeated_topic);
}
