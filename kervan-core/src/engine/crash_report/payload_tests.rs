//! The `health` fragment: two keys, always present, never overwritten.

use super::test_support::*;
use super::*;
use tempfile::TempDir;

#[test]
fn the_payload_never_carries_a_backtrace() {
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    artifact(&crash, "20261130T210650.123Z", 5, "boom");
    let payload = scan_dir(&crash).payload();
    let text = payload.to_string();
    assert!(text.contains("boom"));
    assert!(!text.contains("full backtrace stays on disk"));
    assert_eq!(payload["crash_artifacts"], serde_json::json!(1));
    assert_eq!(payload["scan_truncated"], serde_json::json!(false));
}

#[test]
fn nothing_crashed_is_an_explicit_null_not_a_missing_key() {
    let payload = CrashReport::default().payload();
    assert_eq!(payload["last_crash"], serde_json::json!(null));
    assert_eq!(payload["crash_artifacts"], serde_json::json!(0));
    assert_eq!(payload["scan_truncated"], serde_json::json!(false));
    assert!(
        payload.get("crash_unreported").is_none(),
        "whether a crash is news is the journal's answer, not a counter's"
    );
}

#[test]
fn the_fragment_is_folded_into_an_existing_health_payload() {
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    artifact(&crash, "20261130T210650.123Z", 4242, "boom");
    let report = scan_dir(&crash);
    let mut health = serde_json::json!({ "uptime_s": 90, "live_sessions": 2 });

    extend_payload(&mut health, &report);

    assert_eq!(health["uptime_s"], serde_json::json!(90));
    assert_eq!(health["live_sessions"], serde_json::json!(2));
    assert_eq!(health["last_crash"]["pid"], serde_json::json!(4242));
    assert_eq!(health["crash_artifacts"], serde_json::json!(1));
}

#[test]
fn folding_never_replaces_a_field_the_health_payload_already_owns() {
    let mut health = serde_json::json!({ "last_crash": "health owns this key" });
    extend_payload(&mut health, &CrashReport::default());
    assert_eq!(
        health["last_crash"],
        serde_json::json!("health owns this key")
    );
}

#[test]
fn folding_into_a_non_object_is_a_no_op() {
    let mut payload = serde_json::json!(["not", "an", "object"]);
    extend_payload(&mut payload, &CrashReport::default());
    assert_eq!(payload, serde_json::json!(["not", "an", "object"]));
}
