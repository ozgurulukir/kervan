//! Tracker tests moved out of `beacon_diagnostics_tests.rs` (#1028)
//! alongside the extraction into `beacon_rejection_tracker`.

use super::*;

#[tokio::test]
async fn tracker_accumulates_per_key_and_lists_sorted_by_recency() {
    let tracker = BeaconRejectionTracker::new();
    // Distinct timestamps via the clock seam (#989): with `record`'s 1s
    // granularity all entries would tie and an ascending sort would pass.
    tracker
        .record_at(
            "node-a",
            "aaaa1111ffff",
            BeaconRejectionReason::Skew,
            "skew 90s".into(),
            100,
        )
        .await;
    tracker
        .record_at(
            "node-a",
            "aaaa1111ffff",
            BeaconRejectionReason::Skew,
            "skew 95s".into(),
            110,
        )
        .await;
    // Different reason → a separate bucket, not an accumulation.
    tracker
        .record_at(
            "node-a",
            "aaaa1111ffff",
            BeaconRejectionReason::Signature,
            "bad sig".into(),
            120,
        )
        .await;
    // Different fingerprint → separate bucket.
    tracker
        .record_at(
            "node-a",
            "bbbb2222ffff",
            BeaconRejectionReason::Skew,
            "other node".into(),
            130,
        )
        .await;

    let list = tracker.list().await;
    assert_eq!(list.len(), 3);
    // Exact newest-first order (#989): a flip to ascending fails here
    // instead of hiding behind tied timestamps.
    let order: Vec<(String, BeaconRejectionReason, u64)> = list
        .iter()
        .map(|s| (s.fingerprint.clone(), s.reason, s.last_seen_at))
        .collect();
    assert_eq!(
        order,
        vec![
            ("bbbb2222ffff".to_string(), BeaconRejectionReason::Skew, 130),
            (
                "aaaa1111ffff".to_string(),
                BeaconRejectionReason::Signature,
                120
            ),
            ("aaaa1111ffff".to_string(), BeaconRejectionReason::Skew, 110),
        ]
    );
    let skew = list
        .iter()
        .find(|s| s.reason == BeaconRejectionReason::Skew && s.fingerprint == "aaaa1111ffff")
        .expect("skew bucket");
    assert_eq!(skew.count, 2);
    assert_eq!(skew.detail, "skew 95s");
    assert_eq!(skew.alias, "node-a");

    // Recording sanitizes the whole public identity surface (#989): alias,
    // fingerprint AND detail — scrubbing inside `record` means a future
    // caller cannot store raw control characters regardless of caller.
    tracker
        .record(
            "ev\u{0007}il ",
            "cccc3333ffff",
            BeaconRejectionReason::Parse,
            "bad\u{0001}he\u{001b}x\n\u{007f}".into(),
        )
        .await;
    let parsed = tracker
        .list()
        .await
        .into_iter()
        .find(|s| s.reason == BeaconRejectionReason::Parse)
        .expect("parse bucket");
    assert_eq!(parsed.alias, "evil");
    assert_eq!(parsed.fingerprint, "cccc3333ffff");
    assert_eq!(parsed.detail, "badhex");
}

#[tokio::test]
async fn tracker_is_bounded_under_alias_flood() {
    let tracker = BeaconRejectionTracker::new();
    // One distinct bucket beyond the bound must not grow daemon state.
    for i in 0..(MAX_BEACON_REJECTION_RECORDS + 1) {
        // Distinct timestamps (#989 seam) make the oldest-entry eviction
        // deterministic instead of depending on same-second ties.
        tracker
            .record_at(
                &format!("flood-{i:03}"),
                &format!("{i:012x}"),
                BeaconRejectionReason::Signature,
                "flood".into(),
                i as u64,
            )
            .await;
    }
    let list = tracker.list().await;
    assert_eq!(list.len(), MAX_BEACON_REJECTION_RECORDS);
    // The most recently recorded alias survives; the oldest (flood-000,
    // unique minimum timestamp) is the evicted victim.
    assert!(list
        .iter()
        .any(|s| s.alias == format!("flood-{:03}", MAX_BEACON_REJECTION_RECORDS)));
    assert!(!list.iter().any(|s| s.alias == "flood-000"));
}
