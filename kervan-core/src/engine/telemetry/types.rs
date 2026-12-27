//! Core data types for the Telemetry & Performance Monitoring system.
//!
//! This module defines the fundamental types used for collecting, aggregating,
//! and analyzing usage statistics and performance data.

use serde::{Deserialize, Serialize};

/// Spawning-path attribution for a recorded turn (#1106): which
/// headless-autonomous path launched the turn, so cost questions like
/// "what did the nightly cron sweep cost this week?" have an answer.
/// Ordinary user turns store `NULL` (no origin), mirroring the
/// promise-guard columns — `User` is therefore not a stored value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TurnOrigin {
    Cron,
    Wake,
    Task,
    Team,
    Fixture,
}

impl TurnOrigin {
    /// Stable stored/serialized wire name.
    pub fn as_str(&self) -> &'static str {
        match self {
            TurnOrigin::Cron => "cron",
            TurnOrigin::Wake => "wake",
            TurnOrigin::Task => "task",
            TurnOrigin::Team => "team",
            TurnOrigin::Fixture => "fixture",
        }
    }
}

/// Aggregated usage statistics across all sessions.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UsageStats {
    /// Total number of conversation turns recorded.
    pub total_turns: u64,
    /// Total number of tokens consumed (input + output).
    pub total_tokens: u64,
    /// Total cost in USD accumulated.
    pub total_cost_usd: f64,
    /// Total number of tool invocations.
    pub total_tools_called: u64,
    /// Total number of distinct sessions.
    pub sessions_count: u64,
    /// Total number of files modified (created, edited, deleted).
    pub files_modified: u64,
    /// Average response time in milliseconds.
    pub avg_response_time_ms: f64,
    /// The most frequently used tool name, if any.
    pub most_used_tool: Option<String>,
    /// Earliest recorded turn timestamp (Unix epoch seconds).
    pub first_recorded_at: Option<i64>,
    /// Latest recorded turn timestamp (Unix epoch seconds).
    pub last_recorded_at: Option<i64>,
    /// Turns that ended in failure (`outcome = 'failed'`).
    #[serde(default)]
    pub failed_turns: u64,
    /// Turns that were aborted (`outcome = 'aborted'`).
    #[serde(default)]
    pub aborted_turns: u64,
    /// Promise-guard firings by trigger (`error` | `first_turn` |
    /// `mid_task_pending`, #1058). Always present (0 when none) so the
    /// stats surface never reads "missing" for "never fired".
    #[serde(default)]
    pub promise_nudges_by_trigger: std::collections::BTreeMap<String, u64>,
    /// Firings whose retry turn produced a tool call (#1058).
    #[serde(default)]
    pub promise_nudge_retry_tool_calls: u64,
    /// Turns by spawning-path origin (#1106); NULL-origin ordinary
    /// turns are excluded, so an all-interactive window reads empty.
    #[serde(default)]
    pub turns_by_origin: std::collections::BTreeMap<String, u64>,
    /// Tokens (in + out) by spawning-path origin (#1106), same window
    /// and NULL exclusion as `turns_by_origin`.
    #[serde(default)]
    pub tokens_by_origin: std::collections::BTreeMap<String, u64>,
    /// Nearest-rank TTFT percentiles in milliseconds over rows in the
    /// window with a recorded `first_token_ms` (#1167). `None` when the
    /// window has no TTFT samples.
    #[serde(default)]
    pub ttft_ms_p50: Option<u64>,
    #[serde(default)]
    pub ttft_ms_p90: Option<u64>,
    #[serde(default)]
    pub ttft_ms_p99: Option<u64>,
    /// Number of turns in the window that reported TTFT (#1167).
    #[serde(default)]
    pub ttft_sample_count: u64,
}

impl Default for UsageStats {
    fn default() -> Self {
        Self {
            total_turns: 0,
            total_tokens: 0,
            total_cost_usd: 0.0,
            total_tools_called: 0,
            sessions_count: 0,
            files_modified: 0,
            avg_response_time_ms: 0.0,
            most_used_tool: None,
            first_recorded_at: None,
            last_recorded_at: None,
            failed_turns: 0,
            aborted_turns: 0,
            promise_nudges_by_trigger: Default::default(),
            promise_nudge_retry_tool_calls: 0,
            turns_by_origin: Default::default(),
            tokens_by_origin: Default::default(),
            ttft_ms_p50: None,
            ttft_ms_p90: None,
            ttft_ms_p99: None,
            ttft_sample_count: 0,
        }
    }
}

/// Per-turn timing and retry metrics stamped onto the `turns` row (#1167).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TurnMetrics {
    /// Milliseconds from the logical turn's first API request until the
    /// first assistant token arrived; `None` when no token was received.
    pub first_token_ms: Option<u64>,
    /// API attempts made for this logical turn (retries and fallbacks
    /// included). The store floors this at 1, matching the legacy default.
    pub attempts: u32,
}

impl Default for TurnMetrics {
    fn default() -> Self {
        Self {
            first_token_ms: None,
            attempts: 1,
        }
    }
}

pub use super::types_events::{
    parse_tool_calls, PromiseGuardRecord, TelemetryEvent, TelemetryEventsPage, ToolCallRecord,
    TurnOutcome,
};

/// Per-tool usage statistics.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolUsageStat {
    /// Name of the tool.
    pub tool_name: String,
    /// Total number of times this tool was called.
    pub call_count: u64,
    /// Number of successful invocations.
    pub success_count: u64,
    /// Number of failed/error invocations.
    pub error_count: u64,
    /// Average duration per invocation in milliseconds.
    pub avg_duration_ms: f64,
}

impl ToolUsageStat {
    /// Create a new stat entry for a tool.
    pub fn new(tool_name: impl Into<String>) -> Self {
        Self {
            tool_name: tool_name.into(),
            call_count: 0,
            success_count: 0,
            error_count: 0,
            avg_duration_ms: 0.0,
        }
    }

    /// Success rate as a fraction (0.0 to 1.0).
    pub fn success_rate(&self) -> f64 {
        if self.call_count == 0 {
            return 1.0;
        }
        self.success_count as f64 / self.call_count as f64
    }
}

/// One persisted `(program, shape_mask)` counter row (#886). Counters only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellUsageEntry {
    pub program: String,
    pub shape_mask: u32,
    pub invocations: u64,
}

/// A snapshot of a single session.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionSnapshot {
    /// Unique session identifier.
    pub session_id: String,
    /// Session start time (Unix epoch seconds).
    pub start_time: i64,
    /// Session end time (Unix epoch seconds).
    pub end_time: Option<i64>,
    /// Number of turns in this session.
    pub turns: u64,
    /// Total tokens used in this session.
    pub tokens: u64,
    /// Total cost in USD for this session.
    pub cost: f64,
    /// Number of tool invocations in this session.
    pub tools_used: u64,
    /// Number of files changed in this session.
    pub files_changed: u64,
}

impl SessionSnapshot {
    /// Duration of the session in seconds.
    pub fn duration_secs(&self) -> Option<i64> {
        self.end_time.map(|end| end.saturating_sub(self.start_time))
    }
}

/// Daily aggregated statistics.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DailyStats {
    /// Date string in YYYY-MM-DD format.
    pub date: String,
    /// Number of turns on this day.
    pub turns: u64,
    /// Tokens consumed on this day.
    pub tokens: u64,
    /// Cost in USD for this day.
    pub cost: f64,
    /// Number of tool invocations on this day.
    pub tools: u64,
    /// Number of sessions active on this day.
    pub sessions: u64,
}

pub use super::trend_types::{Trend, TrendDirection};

#[cfg(test)]
#[path = "types_tests.rs"]
mod tests;
