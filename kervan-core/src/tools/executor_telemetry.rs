//! Measured tool-execution wrapper for telemetry (#799).

use crate::engine::telemetry::types::ToolCallRecord;
use crate::tools::executor::ToolExecutionResult;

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
    let permission_decision = if result.is_error
        && (text.starts_with("Permission denied:") || text.contains("temporarily disabled"))
    {
        "deny"
    } else {
        "allow"
    };
    let timed_out = result.is_error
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
