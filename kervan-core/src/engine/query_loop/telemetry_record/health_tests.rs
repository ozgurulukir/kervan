//! Health-accounting boundary tests for #893. Sibling of `tests.rs` so the
//! telemetry-record test module stays under the 300-line limit.

use super::super::record_health;
use crate::engine::tool_health::{ToolHealthTracker, ToolStatus};
use crate::tools::execution_result::ToolExecutionKind;
use crate::tools::executor::ToolExecutionResult;

fn health_result(kind: ToolExecutionKind, tool_name: &str, is_error: bool) -> ToolExecutionResult {
    ToolExecutionResult {
        tool_use_id: "tu".into(),
        tool_name: tool_name.into(),
        output: serde_json::json!({"error": "boom"}),
        is_error,
        kind,
    }
}

fn health_status(tracker: &ToolHealthTracker, name: &str) -> (ToolStatus, u32) {
    let records = tracker.export_records();
    let rec = records
        .iter()
        .find(|r| r.tool_name == name)
        .expect("health record must exist");
    (rec.status.clone(), rec.consecutive_failures)
}

#[test]
fn aborted_executions_do_not_degrade_the_tool() {
    let tracker = ToolHealthTracker::new();
    let genuine = health_result(ToolExecutionKind::Normal, "Shell", true);
    record_health(&tracker, &genuine, false, true);
    assert_eq!(health_status(&tracker, "Shell"), (ToolStatus::Healthy, 1));

    let aborted = ToolExecutionResult::aborted(
        "tu".into(),
        "Shell".into(),
        serde_json::json!({"error": "Tool was aborted"}),
    );
    for _ in 0..6 {
        record_health(&tracker, &aborted, false, true);
    }
    assert_eq!(
        health_status(&tracker, "Shell"),
        (ToolStatus::Healthy, 1),
        "aborts describe the turn, not the tool"
    );

    for _ in 0..2 {
        record_health(&tracker, &genuine, false, true);
    }
    assert_eq!(health_status(&tracker, "Shell"), (ToolStatus::Degraded, 3));
    for _ in 0..3 {
        record_health(&tracker, &genuine, false, true);
    }
    assert_eq!(health_status(&tracker, "Shell"), (ToolStatus::Disabled, 6));
}

#[test]
fn blocked_refusals_do_not_extend_disable_and_recovery_happens() {
    let tracker = ToolHealthTracker::new();
    let genuine = health_result(ToolExecutionKind::Normal, "Shell", true);
    for _ in 0..6 {
        record_health(&tracker, &genuine, false, true);
    }
    assert_eq!(health_status(&tracker, "Shell"), (ToolStatus::Disabled, 6));

    // Backdate the disable by 31 minutes: without interference, recovery is due.
    {
        let mut records = tracker.records.lock().unwrap_or_else(|e| e.into_inner());
        let rec = records.get_mut("Shell").unwrap();
        rec.last_status_change = (chrono::Utc::now() - chrono::Duration::minutes(31)).to_rfc3339();
    }
    let blocked = ToolExecutionResult::blocked(
        "tu".into(),
        "Shell".into(),
        serde_json::json!("temporarily disabled"),
    );
    for _ in 0..5 {
        record_health(&tracker, &blocked, false, true);
    }
    assert_eq!(
        health_status(&tracker, "Shell"),
        (ToolStatus::Disabled, 6),
        "a blocked refusal must not re-stamp its own disable window"
    );
    assert!(
        tracker.is_available("Shell"),
        "recovery must stay reachable"
    );
}

#[test]
fn policy_refusals_do_not_degrade_or_disable_the_tool() {
    // Six consecutive safety refusals (validation) and six permission denials
    // must leave Shell Healthy and available: a refusal records neither a
    // failure nor a success.
    let tracker = ToolHealthTracker::new();
    let validation_refusal = ToolExecutionResult::refused(
        "tu".into(),
        "Shell".into(),
        serde_json::json!("Validation error: Command blocked for safety: rm -rf /"),
    );
    let permission_refusal = ToolExecutionResult::refused(
        "tu".into(),
        "Shell".into(),
        serde_json::json!("Permission denied: confirmation required"),
    );
    for _ in 0..6 {
        record_health(&tracker, &validation_refusal, false, true);
        record_health(&tracker, &permission_refusal, false, true);
    }
    assert!(
        tracker.export_records().is_empty(),
        "refusals are not call outcomes and must not create a health record"
    );
    assert!(tracker.is_available("Shell"));
    assert!(tracker.disabled_tools().is_empty());
    assert!(tracker.degraded_tools().is_empty());
}

#[test]
fn genuine_spawn_and_timeout_failures_still_degrade_then_disable() {
    let tracker = ToolHealthTracker::new();
    let spawn_failure = health_result(ToolExecutionKind::Normal, "Shell", true);
    for _ in 0..3 {
        record_health(&tracker, &spawn_failure, false, true);
    }
    assert_eq!(health_status(&tracker, "Shell"), (ToolStatus::Degraded, 3));
    let timeout = health_result(ToolExecutionKind::Normal, "Shell", true);
    for _ in 0..3 {
        record_health(&tracker, &timeout, true, true);
    }
    assert_eq!(
        health_status(&tracker, "Shell"),
        (ToolStatus::Disabled, 6),
        "a genuinely broken tool must still be detected"
    );
    let rec = tracker
        .export_records()
        .into_iter()
        .find(|r| r.tool_name == "Shell")
        .unwrap();
    assert_eq!(rec.timeout_count, 3);
}

#[test]
fn nonzero_exit_records_success_and_alias_shares_the_shell_record() {
    let tracker = ToolHealthTracker::new();
    // A shell result carrying a non-zero exit code is a successful tool call
    // for health: is_error is false, exit_code rides the output payload.
    for code in [1, 2, 101] {
        let result = ToolExecutionResult::normal(
            "tu".into(),
            "Shell".into(),
            serde_json::json!({"exit_code": code, "output": "boom"}),
            false,
        );
        record_health(&tracker, &result, false, true);
    }
    let alias_result = ToolExecutionResult::normal(
        "tu".into(),
        "Bash".into(),
        serde_json::json!({"exit_code": 1, "output": "boom"}),
        false,
    );
    record_health(&tracker, &alias_result, false, true);

    let records = tracker.export_records();
    assert_eq!(
        records.len(),
        1,
        "the Bash alias must land in the Shell record"
    );
    assert_eq!(records[0].tool_name, "Shell");
    assert_eq!(records[0].success_count, 4);
    assert_eq!(records[0].failure_count, 0);
    assert_eq!(records[0].status, ToolStatus::Healthy);
}

#[test]
fn unknown_tool_failure_does_not_create_a_record() {
    let tracker = ToolHealthTracker::new();
    let typo = health_result(ToolExecutionKind::Normal, "TypoedTool", true);
    record_health(&tracker, &typo, false, false);
    assert!(
        tracker.export_records().is_empty(),
        "misspelled tool names must not accrue health records"
    );
}
