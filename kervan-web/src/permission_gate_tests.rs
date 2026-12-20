//! Permission-gate tests: decisions, rule derivation, and the capped tracker.

use super::*;

#[test]
fn only_known_decisions_are_accepted() {
    assert!(is_permission_decision("allow"));
    assert!(is_permission_decision("allow_always"));
    assert!(is_permission_decision("deny"));
    assert!(!is_permission_decision("ALLOW"));
    assert!(!is_permission_decision("allow always"));
    assert!(!is_permission_decision(""));
}

#[test]
fn rules_are_plain_tool_names_only() {
    assert_eq!(derive_permission_rule("bash"), Some("bash".to_owned()));
    assert_eq!(
        derive_permission_rule("  read_file  "),
        Some("read_file".to_owned())
    );
    assert_eq!(derive_permission_rule("Tool_2"), Some("Tool_2".to_owned()));
    for unsafe_name in [
        "", "   ", "*", "bash*", "(a|b)", "a b", "a/b", "a.b", "a\nb",
    ] {
        assert_eq!(derive_permission_rule(unsafe_name), None, "{unsafe_name:?}");
    }
    let long = "a".repeat(65);
    assert_eq!(derive_permission_rule(&long), None);
    assert_eq!(
        derive_permission_rule(&"a".repeat(64)).map(|rule| rule.len()),
        Some(64)
    );
}

#[test]
fn durable_rule_comes_from_the_recorded_request_not_browser_input() {
    let mut tracker = PendingPermissionTracker::default();
    tracker.record("id-1", "read_file");
    // The "browser" may claim any tool name; only the recorded one counts.
    assert_eq!(
        tracker.rule_for("id-1", "allow_always"),
        Some("read_file".to_owned())
    );
    assert!(tracker.is_empty(), "the request is consumed on decision");

    tracker.record("id-2", "dangerous_tool");
    assert_eq!(
        tracker.rule_for("id-2", "allow"),
        None,
        "plain allow has no rule"
    );
    assert_eq!(tracker.rule_for("id-2", "deny"), None);
    assert_eq!(
        tracker.rule_for("id-2", "allow_always"),
        Some("dangerous_tool".to_owned())
    );
    assert_eq!(tracker.rule_for("id-2", "allow_always"), None, "no replay");
}

#[test]
fn unsafe_recorded_names_fail_closed() {
    let mut tracker = PendingPermissionTracker::default();
    tracker.record("id-1", "tool*");
    assert_eq!(tracker.rule_for("id-1", "allow_always"), None);
}

#[test]
fn tracker_is_capped_fifo_and_ignores_empty_inputs() {
    let mut tracker = PendingPermissionTracker::new(2);
    tracker.record("a", "one");
    tracker.record("b", "two");
    tracker.record("a", "one-again"); // update, no new slot
    assert_eq!(tracker.len(), 2);
    assert_eq!(
        tracker.take("a"),
        Some(PendingPermission {
            tool_name: "one-again".to_owned()
        })
    );
    tracker.record("c", "three");
    assert_eq!(tracker.len(), 2);
    tracker.record("d", "four");
    assert_eq!(tracker.len(), 2, "oldest entry was evicted");
    assert!(tracker.take("b").is_none());
    assert_eq!(
        tracker.take("c"),
        Some(PendingPermission {
            tool_name: "three".to_owned()
        })
    );

    tracker.record("", "tool");
    tracker.record("id", "");
    assert!(tracker.take("").is_none());
    assert!(tracker.take("id").is_none());
}

#[test]
fn zero_cap_is_clamped_to_one() {
    let mut tracker = PendingPermissionTracker::new(0);
    tracker.record("a", "one");
    tracker.record("b", "two");
    assert_eq!(tracker.len(), 1);
}
