//! Hermetic permission-gate tests ported from `permissionGate.test.ts`.

use super::{
    derive_permission_rule, is_permission_decision, PendingPermissionTracker, PERMISSION_DECISIONS,
};

#[test]
fn decision_vocabulary_accepts_only_the_daemon_values() {
    for decision in PERMISSION_DECISIONS {
        assert!(is_permission_decision(decision), "{decision}");
    }
    for decision in ["ALLOW", "allowAlways", "always", "", "allow; rm -rf"] {
        assert!(!is_permission_decision(decision), "{decision}");
    }
}

#[test]
fn rule_derivation_accepts_plain_identifiers_only() {
    assert_eq!(derive_permission_rule("Bash").as_deref(), Some("Bash"));
    assert_eq!(
        derive_permission_rule("FileWrite").as_deref(),
        Some("FileWrite")
    );
    assert_eq!(
        derive_permission_rule(" web_fetch ").as_deref(),
        Some("web_fetch")
    );
    for tool in [
        "Bash(git *)",
        "Bash(*)",
        "*",
        "Bash *",
        "Bash; rm",
        "Bash\"",
        "tool\nname",
        "",
        "   ",
    ] {
        assert_eq!(derive_permission_rule(tool), None, "{tool}");
    }
    assert_eq!(
        derive_permission_rule(&"x".repeat(64)).map(|s| s.len()),
        Some(64)
    );
    assert_eq!(derive_permission_rule(&"x".repeat(65)), None);
}

#[test]
fn tracker_records_takes_and_consumes_once() {
    let mut tracker = PendingPermissionTracker::default();
    tracker.record("tu_1", "Bash");
    assert_eq!(tracker.len(), 1);
    assert_eq!(tracker.take("tu_1").as_deref(), Some("Bash"));
    assert!(tracker.is_empty());
    assert_eq!(tracker.take("tu_1"), None);
}

#[test]
fn tracker_ignores_malformed_ids_and_names() {
    let mut tracker = PendingPermissionTracker::default();
    tracker.record("", "Bash");
    tracker.record("tu_2", "");
    assert!(tracker.is_empty());
}

#[test]
fn tracker_evicts_oldest_past_cap_and_refreshes_existing_ids() {
    let mut tracker = PendingPermissionTracker::new(2);
    tracker.record("a", "A");
    tracker.record("b", "B");
    tracker.record("c", "C");
    assert_eq!(tracker.len(), 2);
    assert_eq!(tracker.take("a"), None, "oldest evicted");
    assert_eq!(tracker.take("b").as_deref(), Some("B"));
    assert_eq!(tracker.take("c").as_deref(), Some("C"));

    let mut tracker = PendingPermissionTracker::new(2);
    tracker.record("a", "A");
    tracker.record("a", "A2");
    assert_eq!(tracker.len(), 1);
    assert_eq!(tracker.take("a").as_deref(), Some("A2"));
}
