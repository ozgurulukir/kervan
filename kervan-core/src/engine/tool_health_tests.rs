use super::*;

#[test]
fn thresholds_degrade_then_disable() {
    let t = ToolHealthTracker::new();
    for _ in 0..3 {
        t.record_failure("Bash", "boom");
    }
    assert_eq!(t.degraded_tools(), vec!["Bash".to_string()]);
    for _ in 0..3 {
        t.record_failure("Bash", "boom");
    }
    assert_eq!(t.disabled_tools(), vec!["Bash".to_string()]);
    assert!(!t.is_available("Bash"));
    assert!(t.is_available("FileRead"));
}

#[tokio::test]
async fn disabled_tool_recovers_after_recovery_minutes() {
    let t = ToolHealthTracker::new();
    for _ in 0..6 {
        t.record_failure("Bash", "boom");
    }
    assert!(!t.is_available("Bash"));

    {
        let mut records = t.records.lock().unwrap();
        let record = records.get_mut("Bash").unwrap();
        record.last_status_change =
            (chrono::Utc::now() - chrono::Duration::minutes(31)).to_rfc3339();
    }
    assert!(t.is_available("Bash"));
    assert!(t.get_warnings().is_empty());

    t.record_failure("Bash", "boom again");
    assert!(t.degraded_tools().is_empty());
    assert!(t.is_available("Bash"));
}

#[tokio::test]
async fn degraded_tool_recovers_on_successes() {
    let t = ToolHealthTracker::new();
    for _ in 0..3 {
        t.record_failure("Grep", "nope");
    }
    assert_eq!(t.degraded_tools(), vec!["Grep".to_string()]);
    for _ in 0..5 {
        t.record_success("Grep");
    }
    assert!(t.degraded_tools().is_empty());
    assert!(t.is_available("Grep"));
}

#[test]
fn snapshot_recovers_and_orders_problem_tools_first() {
    let t = ToolHealthTracker::new();
    for _ in 0..6 {
        t.record_failure("Bash", "boom");
    }
    for _ in 0..3 {
        t.record_failure("Grep", "meh");
    }
    t.record_success("Read");
    t.record_success("Read");
    t.record_success("Edit");

    {
        let mut records = t.records.lock().unwrap();
        records.get_mut("Bash").unwrap().last_status_change =
            (chrono::Utc::now() - chrono::Duration::minutes(31)).to_rfc3339();
    }
    let snap = t.snapshot();
    let names: Vec<&str> = snap.tools.iter().map(|r| r.tool_name.as_str()).collect();
    assert_eq!(names, vec!["Grep", "Bash", "Read", "Edit"]);
    let bash = snap.tools.iter().find(|r| r.tool_name == "Bash").unwrap();
    assert_eq!(bash.status, ToolStatus::Healthy);
    assert_eq!(bash.consecutive_failures, 0);
    assert_eq!(snap.disable_threshold, 6);
}

#[test]
fn warnings_describe_degraded_and_disabled() {
    let t = ToolHealthTracker::new();
    for _ in 0..3 {
        t.record_failure("FileWrite", "disk on fire");
    }
    for _ in 0..6 {
        t.record_failure("Bash", "segfault");
    }
    let warnings = t.get_warnings();
    assert_eq!(warnings.len(), 2);
    assert!(warnings.iter().any(|w| w.contains("degraded")));
    assert!(warnings.iter().any(|w| w.contains("disabled")));
}
