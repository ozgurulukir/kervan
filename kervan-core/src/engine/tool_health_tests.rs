use super::*;

#[test]
fn thresholds_degrade_then_disable() {
    let t = ToolHealthTracker::new();
    for _ in 0..3 {
        t.record_failure("Bash", "boom");
    }
    // The `Bash` alias records under the canonical `Shell` key.
    assert_eq!(t.degraded_tools(), vec!["Shell".to_string()]);
    for _ in 0..3 {
        t.record_failure("Bash", "boom");
    }
    assert_eq!(t.disabled_tools(), vec!["Shell".to_string()]);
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
        let record = records.get_mut("Shell").unwrap();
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
        records.get_mut("Shell").unwrap().last_status_change =
            (chrono::Utc::now() - chrono::Duration::minutes(31)).to_rfc3339();
    }
    let snap = t.snapshot();
    let names: Vec<&str> = snap.tools.iter().map(|r| r.tool_name.as_str()).collect();
    assert_eq!(names, vec!["Grep", "Shell", "Read", "Edit"]);
    let bash = snap.tools.iter().find(|r| r.tool_name == "Shell").unwrap();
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

#[test]
fn shell_aliases_share_one_health_record() {
    let t = ToolHealthTracker::new();
    for _ in 0..3 {
        t.record_failure("bash", "boom");
    }
    for _ in 0..3 {
        t.record_failure("pwsh", "boom");
    }
    let records = t.export_records();
    assert_eq!(
        records.len(),
        1,
        "bash/pwsh aliases must not split the record"
    );
    assert_eq!(records[0].tool_name, "Shell");
    assert_eq!(records[0].status, ToolStatus::Disabled);
    assert!(!t.is_available("sh"));
    assert!(!t.is_available("Shell"));

    t.record_success("sh");
    let records = t.export_records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].success_count, 1);
    assert_eq!(records[0].consecutive_failures, 0);

    t.reset_tool("Bash");
    assert!(t.export_records().is_empty());
    assert!(t.is_available("Shell"));
}

#[test]
fn load_records_merges_historical_bash_row_into_shell() {
    let t = ToolHealthTracker::new();
    let mut bash = ToolHealthRecord::new("Bash");
    bash.total_calls = 459;
    bash.failure_count = 48;
    bash.consecutive_failures = 2;
    bash.status = ToolStatus::Degraded;
    let mut shell = ToolHealthRecord::new("Shell");
    shell.total_calls = 10_560;
    shell.failure_count = 428;
    shell.consecutive_failures = 1;
    t.load_records(vec![bash, shell]);

    let records = t.export_records();
    assert_eq!(
        records.len(),
        1,
        "historical Bash/Shell rows merge into one"
    );
    assert_eq!(records[0].tool_name, "Shell");
    assert_eq!(records[0].total_calls, 459 + 10_560);
    assert_eq!(records[0].failure_count, 48 + 428);
    assert_eq!(records[0].consecutive_failures, 2);
    assert_eq!(records[0].status, ToolStatus::Degraded);
}
