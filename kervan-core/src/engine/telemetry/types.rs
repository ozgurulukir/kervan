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
        }
    }
}

pub use super::types_events::{
    PromiseGuardRecord, TelemetryEvent, TelemetryEventsPage, ToolCallRecord, TurnOutcome,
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

/// Direction of a trend.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum TrendDirection {
    /// Metric is increasing.
    Up,
    /// Metric is decreasing.
    Down,
    /// Metric is relatively unchanged.
    Flat,
}

impl std::fmt::Display for TrendDirection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Up => write!(f, "↑"),
            Self::Down => write!(f, "↓"),
            Self::Flat => write!(f, "→"),
        }
    }
}

/// A trend analysis result comparing two time periods.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Trend {
    /// The metric being measured (e.g. "turns", "tokens", "cost", "tools").
    pub metric: String,
    /// The value for the current period.
    pub current_value: f64,
    /// The value for the previous period.
    pub previous_value: f64,
    /// Percentage change: ((current - previous) / previous) * 100.
    /// None if previous was 0.
    pub change_pct: Option<f64>,
    /// Direction of the trend.
    pub direction: TrendDirection,
}

impl Trend {
    /// Create a new trend analysis result.
    pub fn new(metric: impl Into<String>, current: f64, previous: f64) -> Self {
        let change_pct = if previous == 0.0 {
            // If current is also 0, flat; otherwise up
            None
        } else {
            Some(((current - previous) / previous) * 100.0)
        };

        let direction = match change_pct {
            None if current > 0.0 => TrendDirection::Up,
            None => TrendDirection::Flat,
            Some(pct) if pct > 5.0 => TrendDirection::Up,
            Some(pct) if pct < -5.0 => TrendDirection::Down,
            _ => TrendDirection::Flat,
        };

        Self {
            metric: metric.into(),
            current_value: current,
            previous_value: previous,
            change_pct,
            direction,
        }
    }

    /// The formatted direction arrow.
    pub fn direction_symbol(&self) -> &str {
        match self.direction {
            TrendDirection::Up => "↑",
            TrendDirection::Down => "↓",
            TrendDirection::Flat => "→",
        }
    }

    /// Human-readable summary line.
    pub fn summary(&self) -> String {
        match self.change_pct {
            Some(pct) => format!(
                "{} {:.0} {}% ({:.1} → {:.1})",
                self.direction_symbol(),
                pct.abs(),
                self.metric,
                self.previous_value,
                self.current_value
            ),
            None => format!(
                "{} {} (0 → {:.1})",
                self.direction_symbol(),
                self.metric,
                self.current_value
            ),
        }
    }
}

#[cfg(test)]
#[path = "types_tests.rs"]
mod tests;
