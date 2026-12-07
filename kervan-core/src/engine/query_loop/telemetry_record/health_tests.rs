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
fn unknown_tool_failure_does_not_create_a_record() {
    let tracker = ToolHealthTracker::new();
    let typo = health_result(ToolExecutionKind::Normal, "TypoedTool", true);
    record_health(&tracker, &typo, false, false);
    assert!(
        tracker.export_records().is_empty(),
        "misspelled tool names must not accrue health records"
    );
}
