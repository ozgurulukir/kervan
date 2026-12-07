//! P2/P3 turn outcome and event-stream types (#799, #800).

use crate::tools::execution_result::ToolExecutionKind;
use serde::{Deserialize, Serialize};

/// Terminal outcome of a single recorded turn (#799).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnOutcome {
    Completed,
    Failed,
    Aborted,
    BudgetExhausted,
}

impl TurnOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Aborted => "aborted",
            Self::BudgetExhausted => "budget_exhausted",
        }
    }
}

/// Structured per-tool execution record stored in `turns.tool_calls` (#799).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallRecord {
    pub tool_name: String,
    pub duration_ms: u64,
    pub success: bool,
    pub permission_decision: String,
    #[serde(default)]
    pub timed_out: bool,
    #[serde(default)]
    pub kind: ToolExecutionKind,
}

impl ToolCallRecord {
    /// A call synthesized from a name alone (no per-call measurement).
    pub fn named(tool_name: String, permission_decision: &str) -> Self {
        Self {
            tool_name,
            duration_ms: 0,
            success: true,
            permission_decision: permission_decision.to_string(),
            timed_out: false,
            kind: ToolExecutionKind::Normal,
        }
    }

    /// Turn aborts and health-blocked refusals are not accounted tool work.
    pub fn is_accounted(&self) -> bool {
        !matches!(
            self.kind,
            ToolExecutionKind::Aborted | ToolExecutionKind::Blocked
        )
    }
}

/// One bounded, DLP-scrubbed row returned by `telemetryEvents` (#800).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TelemetryEvent {
    pub id: i64,
    pub kind: String,
    pub timestamp: i64,
    pub session_id: Option<String>,
    pub model: Option<String>,
    pub outcome: Option<String>,
    pub error_code: Option<String>,
    pub duration_ms: Option<u64>,
    pub tokens_in: Option<u64>,
    pub tokens_out: Option<u64>,
    pub cost_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCallRecord>,
    pub tool_name: Option<String>,
    pub tool_status: Option<String>,
    pub detail: Option<String>,
}

/// Cursor-paginated response from `telemetryEvents` (#800).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TelemetryEventsPage {
    pub events: Vec<TelemetryEvent>,
    pub next_cursor: Option<String>,
    pub has_more: bool,
}
