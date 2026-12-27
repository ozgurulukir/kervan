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

    /// Turn aborts, health-blocked refusals, and policy refusals are not
    /// accounted tool work. A refused call still rides the turn's
    /// `tool_calls` row with its own kind, so it stays countable there.
    pub fn is_accounted(&self) -> bool {
        !matches!(
            self.kind,
            ToolExecutionKind::Aborted | ToolExecutionKind::Blocked | ToolExecutionKind::Refused
        )
    }
}

/// Promise-guard firing attached to the retry turn's `turns` row (#1058).
/// Recorded on the turn AFTER the injected correction, together with that
/// turn's outcome, so the retry-tool rate is derivable from one row.
/// `trigger` is one of `error` | `first_turn` | `mid_task_pending`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromiseGuardRecord {
    pub trigger: &'static str,
    pub text_chars: usize,
    pub user_is_question: bool,
    pub retry_had_tool_call: bool,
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
    /// Promise-guard firing this turn followed (#1058). Absent on ordinary
    /// turns; `skip_serializing_if` keeps pre-#1058 payloads byte-stable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nudge_trigger: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nudge_text_chars: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nudge_user_is_question: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_had_tool_call: Option<bool>,
    /// Spawning-path origin (#1106: `cron`/`wake`/`task`/`team`/
    /// `fixture`); absent on ordinary user turns and non-turn rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// Milliseconds from the API request start to the first assistant token
    /// (#1167); absent when the turn never received one or predates #1167.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_token_ms: Option<u64>,
    /// API attempts made for this turn (#1167), retries included; absent on
    /// pre-#1167 tool-health rows and present (default 1) on legacy turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempts: Option<u64>,
}

/// Cursor-paginated response from `telemetryEvents` (#800).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TelemetryEventsPage {
    pub events: Vec<TelemetryEvent>,
    pub next_cursor: Option<String>,
    pub has_more: bool,
}
