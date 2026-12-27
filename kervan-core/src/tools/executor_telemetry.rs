//! Measured tool-execution wrapper for telemetry (#799).

use crate::engine::telemetry::types::ToolCallRecord;
use crate::tools::executor::{ToolExecutionKind, ToolExecutionResult};

/// Result of a single tool invocation paired with timing and classification.
#[derive(Clone, Debug)]
pub struct MeasuredToolExecution {
    pub result: ToolExecutionResult,
    pub duration_ms: u64,
    pub permission_decision: &'static str,
    pub timed_out: bool,
}

impl MeasuredToolExecution {
    pub fn to_record(&self) -> ToolCallRecord {
        ToolCallRecord {
            tool_name: self.result.tool_name.clone(),
            duration_ms: self.duration_ms,
            success: !self.result.is_error,
            permission_decision: self.permission_decision.to_string(),
            timed_out: self.timed_out,
            kind: self.result.kind,
        }
    }
}

/// Classify permission decision and timeout status from a tool result.
pub fn classify(result: ToolExecutionResult, duration_ms: u64) -> MeasuredToolExecution {
    let owned;
    let text = match &result.output {
        serde_json::Value::String(s) => s.as_str(),
        other => {
            owned = other.to_string();
            owned.as_str()
        }
    };
    // Validation/boundary refusals are not permission denies: label them
    // `refused` so the stats field does not conflate a safety refusal with
    // an operator/rule deny (the kind already separates all three).
    let permission_decision = match result.kind {
        ToolExecutionKind::Blocked => "deny",
        ToolExecutionKind::Refused => {
            if text.contains("Permission denied:") {
                "deny"
            } else {
                "refused"
            }
        }
        _ if result.is_error && text.starts_with("Permission denied:") => "deny",
        _ => "allow",
    };
    let timed_out = result.kind == ToolExecutionKind::Normal
        && result.is_error
        && (text.contains("timed out")
            || text.contains("TimedOut")
            || text.contains("timeout after"));
    MeasuredToolExecution {
        result,
        duration_ms,
        permission_decision,
        timed_out,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::execution_result::ToolExecutionKind;
    use serde_json::json;

    #[test]
    fn to_record_marks_aborted() {
        let result = ToolExecutionResult::aborted(
            "tu".into(),
            "Shell".into(),
            json!({"error": "Tool was aborted"}),
        );
        let record = classify(result, 42).to_record();
        assert_eq!(record.kind, ToolExecutionKind::Aborted);
        assert!(!record.timed_out);
        assert!(!record.success);
    }

    #[test]
    fn refused_records_refused_decision_and_own_kind() {
        // A validation refusal is not a permission deny: the decision
        // label says `refused`, the kind carries the classification.
        let result = ToolExecutionResult::refused(
            "tu".into(),
            "Shell".into(),
            json!("Validation error: Command blocked for safety: rm -rf /"),
        );
        let record = classify(result, 3).to_record();
        assert_eq!(record.kind, ToolExecutionKind::Refused);
        assert_eq!(record.permission_decision, "refused");
        assert!(!record.success);
        assert!(!record.is_accounted());

        // A permission refusal keeps the `deny` decision label.
        let result = ToolExecutionResult::refused(
            "tu".into(),
            "Shell".into(),
            json!("Permission denied: confirmation required"),
        );
        let record = classify(result, 3).to_record();
        assert_eq!(record.kind, ToolExecutionKind::Refused);
        assert_eq!(record.permission_decision, "deny");
    }

    #[test]
    fn nonzero_exit_is_a_success_record_with_exit_code_in_output() {
        let result = ToolExecutionResult::normal(
            "tu".into(),
            "Shell".into(),
            json!({"exit_code": 101, "output": "1 test failed"}),
            false,
        );
        let measured = classify(result, 9);
        assert_eq!(measured.result.output["exit_code"], 101);
        let record = measured.to_record();
        assert_eq!(record.kind, ToolExecutionKind::Normal);
        assert!(record.success);
        assert_eq!(record.permission_decision, "allow");
        assert!(record.is_accounted());
    }

    #[test]
    fn blocked_records_deny_permission_decision() {
        let result = ToolExecutionResult::blocked(
            "tu".into(),
            "Shell".into(),
            json!("Tool 'Shell' is temporarily disabled"),
        );
        let record = classify(result, 0).to_record();
        assert_eq!(record.kind, ToolExecutionKind::Blocked);
        assert_eq!(record.permission_decision, "deny");
    }
}
