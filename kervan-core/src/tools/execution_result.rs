//! Explicit execution kind for tool results (#893).
//!
//! Health accounting must not conflate an aborted turn, a health-blocked
//! refusal, or a policy refusal with a genuine tool failure, so the cause
//! travels with the result.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How a tool call ended, for accounting that must not conflate causes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolExecutionKind {
    #[default]
    Normal,
    /// The turn was aborted (user/operator, supervisor, timeout); not a tool fault.
    Aborted,
    /// Refused at dispatch because tool health has it disabled; not a tool fault.
    Blocked,
    /// Refused by policy before the tool ran (input validation, a permission
    /// deny, a read-only trust scope, or the operator declining the prompt);
    /// not a tool fault, and distinct from `Blocked` so telemetry can tell
    /// "the guard refused me" from "health disabled the tool".
    Refused,
}

/// Result of a single tool execution.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolExecutionResult {
    pub tool_use_id: String,
    pub tool_name: String,
    pub output: Value,
    pub is_error: bool,
    /// Additive wire field; absent in older payloads/rows means `Normal`.
    #[serde(default)]
    pub kind: ToolExecutionKind,
}

impl ToolExecutionResult {
    pub fn normal(tool_use_id: String, tool_name: String, output: Value, is_error: bool) -> Self {
        Self {
            tool_use_id,
            tool_name,
            output,
            is_error,
            kind: ToolExecutionKind::Normal,
        }
    }

    pub fn aborted(tool_use_id: String, tool_name: String, output: Value) -> Self {
        Self {
            tool_use_id,
            tool_name,
            output,
            is_error: true,
            kind: ToolExecutionKind::Aborted,
        }
    }

    pub fn blocked(tool_use_id: String, tool_name: String, output: Value) -> Self {
        Self {
            tool_use_id,
            tool_name,
            output,
            is_error: true,
            kind: ToolExecutionKind::Blocked,
        }
    }

    pub fn refused(tool_use_id: String, tool_name: String, output: Value) -> Self {
        Self {
            tool_use_id,
            tool_name,
            output,
            is_error: true,
            kind: ToolExecutionKind::Refused,
        }
    }
}
