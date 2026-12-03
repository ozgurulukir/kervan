//! Stuck-turn detection, monotonic progress heartbeat, and bounded stall ring (#803).

use std::collections::VecDeque;
use std::sync::LazyLock;
use std::time::Instant;

use chrono::{DateTime, Utc};
use serde::Serialize;

use super::query_engine::EngineEvent;
use crate::mesh::wire_scrubber::WireScrubber;

static SCRUBBER: LazyLock<WireScrubber> = LazyLock::new(WireScrubber::default);

/// Default threshold before an active turn without progress events is flagged
/// as stalled (#803): 5 minutes.
pub const DEFAULT_TURN_STALL_THRESHOLD_SECS: u64 = 300;
/// Lower clamp so an operator knob cannot flap on normal API jitter.
pub const MIN_TURN_STALL_THRESHOLD_SECS: u64 = 5;
/// Upper clamp (24 hours) preventing overflow in duration arithmetic.
pub const MAX_TURN_STALL_THRESHOLD_SECS: u64 = 86_400;
const STALL_RING_CAP: usize = 16;
const RECENT_TOOLS_CAP: usize = 8;
/// Tool execution is progress, not provider silence (#850). A tool is only
/// "overdue" past its own budget plus grace, never a turn stall.
pub const TOOL_BUDGET_SECS: u64 = 300;
pub const TOOL_GRACE_SECS: u64 = 30;
const TOOL_OVERDUE_MS: u128 = (TOOL_BUDGET_SECS as u128 + TOOL_GRACE_SECS as u128) * 1000;

/// Identity and monotonic start of the tool currently executing (#844). Tool
/// arguments and output are deliberately never retained.
#[derive(Clone, Debug)]
struct ToolInFlight {
    name: String,
    started_at: Instant,
}

/// Normalize global-only `turn_stall_threshold_secs`: `0` falls back to default,
/// non-zero values clamp safely within `5..=86400` seconds.
pub fn normalize_stall_threshold(raw: u64) -> u64 {
    if raw == 0 {
        DEFAULT_TURN_STALL_THRESHOLD_SECS
    } else {
        raw.clamp(MIN_TURN_STALL_THRESHOLD_SECS, MAX_TURN_STALL_THRESHOLD_SECS)
    }
}

/// One recorded stuck-turn episode in the in-memory diagnostic ring (#803).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct StallIncident {
    pub timestamp: String,
    pub session_id: String,
    pub stalled_secs: u64,
    pub model: String,
}

/// Bounded in-memory ring of recent stuck-turn episodes (#803).
#[derive(Clone, Debug, Default)]
pub struct StallIncidentRing {
    entries: VecDeque<StallIncident>,
}

impl StallIncidentRing {
    pub fn push(&mut self, session_id: &str, stalled_secs: u64, model: &str) {
        if self.entries.len() >= STALL_RING_CAP {
            self.entries.pop_front();
        }
        self.entries.push_back(StallIncident {
            timestamp: Utc::now().to_rfc3339(),
            session_id: SCRUBBER.scrub_text(session_id),
            stalled_secs,
            model: SCRUBBER.scrub_text(model),
        });
    }

    pub fn snapshot(&self) -> Vec<StallIncident> {
        self.entries.iter().rev().cloned().collect()
    }
}

/// Snapshot of turn progress, stall status, and session token/cost counters.
#[derive(Clone, Debug, PartialEq)]
pub struct TurnProgressView {
    pub turn_started_at: Option<String>,
    pub last_progress_at: Option<String>,
    pub turn_stalled: bool,
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub cost_usd: f64,
    pub recent_tools: Vec<String>,
    pub current_tool: Option<String>,
    pub current_tool_elapsed_ms: Option<u64>,
    pub tool_overdue: bool,
}

/// Per-session live turn-progress state protected by a short synchronous lock.
#[derive(Debug, Default)]
pub struct TurnProgressTracker {
    turn_started_mono: Option<Instant>,
    turn_started_at: Option<DateTime<Utc>>,
    last_progress_mono: Option<Instant>,
    last_progress_at: Option<DateTime<Utc>>,
    warned_this_episode: bool,
    saw_turn_end: bool,
    total_tokens_in: u64,
    total_tokens_out: u64,
    total_cost_usd: f64,
    recent_tools: VecDeque<String>,
    current_tool: Option<ToolInFlight>,
}

impl TurnProgressTracker {
    fn clamp_now(&self, wall_now: DateTime<Utc>) -> DateTime<Utc> {
        match self.last_progress_at {
            Some(prev) if wall_now < prev => prev,
            _ => wall_now,
        }
    }

    pub fn begin_turn(&mut self, mono_now: Instant, wall_now: DateTime<Utc>) {
        let ts = self.clamp_now(wall_now);
        self.turn_started_mono = Some(mono_now);
        self.turn_started_at = Some(ts);
        self.last_progress_mono = Some(mono_now);
        self.last_progress_at = Some(ts);
        self.warned_this_episode = false;
        self.saw_turn_end = false;
        // Defensive: a missed `end_turn` must not leak a stale tool into the
        // next turn and suppress its stall detection.
        self.current_tool = None;
    }

    pub fn observe_event(
        &mut self,
        event: &EngineEvent,
        mono_now: Instant,
        wall_now: DateTime<Utc>,
    ) {
        let ts = self.clamp_now(wall_now);
        self.last_progress_mono = Some(mono_now);
        self.last_progress_at = Some(ts);
        if self.turn_started_mono.is_none() {
            self.turn_started_mono = Some(mono_now);
            self.turn_started_at = Some(ts);
        }
        // Any meaningful event resolves an active stall episode so a subsequent
        // stall emits a fresh single warning rather than silencing future ones.
        self.warned_this_episode = false;

        match event {
            EngineEvent::ToolUse { tool_name, .. } => {
                if self.recent_tools.len() >= RECENT_TOOLS_CAP {
                    self.recent_tools.pop_front();
                }
                self.recent_tools.push_back(tool_name.clone());
                self.current_tool = Some(ToolInFlight {
                    name: tool_name.clone(),
                    started_at: mono_now,
                });
            }
            EngineEvent::ToolResult { .. } => {
                self.current_tool = None;
            }
            EngineEvent::TurnEnd {
                input_tokens,
                output_tokens,
                ..
            } => {
                self.saw_turn_end = true;
                self.total_tokens_in = self.total_tokens_in.saturating_add(*input_tokens);
                self.total_tokens_out = self.total_tokens_out.saturating_add(*output_tokens);
            }
            EngineEvent::Result(res) => {
                self.total_cost_usd += res.total_cost_usd;
                if !self.saw_turn_end {
                    self.total_tokens_in =
                        self.total_tokens_in.saturating_add(res.usage.input_tokens);
                    self.total_tokens_out = self
                        .total_tokens_out
                        .saturating_add(res.usage.output_tokens);
                }
            }
            _ => {}
        }
    }

    pub fn end_turn(&mut self) {
        self.turn_started_mono = None;
        self.turn_started_at = None;
        self.warned_this_episode = false;
        self.saw_turn_end = false;
        self.current_tool = None;
    }

    /// Read-only view of turn progress and stall state without mutating `warned_this_episode` (#803).
    pub fn peek(
        &self,
        turn_busy: bool,
        mono_now: Instant,
        threshold_secs: u64,
    ) -> TurnProgressView {
        let elapsed_secs = self
            .last_progress_mono
            .map(|t| mono_now.saturating_duration_since(t).as_secs());
        let tool_elapsed_ms = self
            .current_tool
            .as_ref()
            .map(|t| mono_now.saturating_duration_since(t.started_at).as_millis() as u64);
        let tool_overdue = tool_elapsed_ms.is_some_and(|ms| u128::from(ms) >= TOOL_OVERDUE_MS);
        // A tool in flight is progress on the model axis even when it runs far
        // past the silence threshold; only a genuinely silent turn stalls (#850).
        let turn_stalled = turn_busy
            && self.current_tool.is_none()
            && elapsed_secs.is_some_and(|secs| secs >= threshold_secs);
        TurnProgressView {
            turn_started_at: if turn_busy {
                self.turn_started_at.map(|t| t.to_rfc3339())
            } else {
                None
            },
            last_progress_at: self.last_progress_at.map(|t| t.to_rfc3339()),
            turn_stalled,
            tokens_in: self.total_tokens_in,
            tokens_out: self.total_tokens_out,
            cost_usd: self.total_cost_usd,
            recent_tools: self.recent_tools.iter().cloned().collect(),
            current_tool: if turn_busy {
                self.current_tool.as_ref().map(|t| t.name.clone())
            } else {
                None
            },
            current_tool_elapsed_ms: if turn_busy { tool_elapsed_ms } else { None },
            tool_overdue: turn_busy && tool_overdue,
        }
    }

    /// Evaluate stall state for a session and return `(view, newly_stalled_secs)`.
    pub fn evaluate(
        &mut self,
        turn_busy: bool,
        mono_now: Instant,
        threshold_secs: u64,
    ) -> (TurnProgressView, Option<u64>) {
        let view = self.peek(turn_busy, mono_now, threshold_secs);
        let newly_stalled_secs = if view.turn_stalled && !self.warned_this_episode {
            self.warned_this_episode = true;
            self.last_progress_mono
                .map(|t| mono_now.saturating_duration_since(t).as_secs())
        } else {
            None
        };
        (view, newly_stalled_secs)
    }
}

#[cfg(test)]
#[path = "turn_progress_tests.rs"]
mod tests;
