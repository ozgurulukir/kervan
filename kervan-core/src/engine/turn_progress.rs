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
        let turn_stalled = turn_busy && elapsed_secs.is_some_and(|secs| secs >= threshold_secs);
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
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn threshold_normalizes_zero_and_clamps_bounds() {
        assert_eq!(
            normalize_stall_threshold(0),
            DEFAULT_TURN_STALL_THRESHOLD_SECS
        );
        assert_eq!(normalize_stall_threshold(1), MIN_TURN_STALL_THRESHOLD_SECS);
        assert_eq!(
            normalize_stall_threshold(1_000_000),
            MAX_TURN_STALL_THRESHOLD_SECS
        );
        assert_eq!(normalize_stall_threshold(45), 45);
    }

    #[test]
    fn stall_episode_warns_once_then_clears_on_resumed_stream() {
        let mut tracker = TurnProgressTracker::default();
        let t0 = Instant::now();
        let w0 = Utc::now();
        tracker.begin_turn(t0, w0);

        let (v0, newly0) = tracker.evaluate(true, t0 + Duration::from_secs(10), 30);
        assert!(!v0.turn_stalled);
        assert!(newly0.is_none());

        // Crosses threshold -> stalled + single newly_stalled trigger.
        let (v1, newly1) = tracker.evaluate(true, t0 + Duration::from_secs(31), 30);
        assert!(v1.turn_stalled);
        assert_eq!(newly1, Some(31));

        // Second check during same episode stays stalled without re-warning.
        let (v2, newly2) = tracker.evaluate(true, t0 + Duration::from_secs(45), 30);
        assert!(v2.turn_stalled);
        assert!(newly2.is_none());

        // Stream resumes with a chunk -> clears stall and preserves monotonicity.
        let chunk = EngineEvent::AssistantChunk {
            content: "hello".into(),
            tool_use_id: None,
        };
        tracker.observe_event(&chunk, t0 + Duration::from_secs(50), w0);
        let (v3, newly3) = tracker.evaluate(true, t0 + Duration::from_secs(52), 30);
        assert!(!v3.turn_stalled);
        assert!(newly3.is_none());
        assert!(v3.last_progress_at >= v1.last_progress_at);

        // Stalling again opens a second distinct episode.
        let (v4, newly4) = tracker.evaluate(true, t0 + Duration::from_secs(85), 30);
        assert!(v4.turn_stalled);
        assert_eq!(newly4, Some(35));
    }
}
