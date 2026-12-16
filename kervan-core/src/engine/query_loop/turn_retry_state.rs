//! Pure retry / budget / grace state for the query loop.
//!
//! `run_query_loop` used to keep a dozen mutable flags inline and interleave
//! their updates with message pushes, compaction and telemetry. This module
//! owns those counters and turns each decision into a pure [`LoopAction`];
//! the loop performs the side effects. Every branch mirrors the previous
//! inline behavior exactly, including the asymmetric retry caps (the
//! truncated counter is incremented before a `>` check, empty uses `<`, and
//! overflow uses `>=`).

use super::promise_guard_types::{PendingWork, PromiseNudgeTrigger};
use super::{
    retry_budget_for, MAX_EMPTY_STREAM_RETRIES, MAX_OVERFLOW_COMPACT_RETRIES,
    MAX_TRUNCATED_STREAM_RETRIES,
};

/// Which resource's telemetry level was crossed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BudgetKind {
    Token,
    Cost,
}

/// One observable result in the API call → stream → turn pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StreamOutcome {
    /// API call returned a stream: clears the consecutive API-retry streak.
    ApiStream,
    /// API call hit a retryable error (rate limit / server error).
    ApiRetry,
    /// Ingest saw the terminal stop event: clears the truncated streak.
    Complete,
    /// Stream body exceeded the per-turn timeout (one shot, no retry).
    Timeout,
    /// Stream ended without its terminal stop event.
    Truncated { partial_output: bool },
    /// Turn ended with the context-window-overflow finish reason.
    Overflow,
    /// Turn ended with no content blocks at all.
    Empty,
    /// Turn produced content (and may carry tool calls).
    Good,
}

/// Pure control-flow decision. The caller performs all side effects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LoopAction {
    /// Proceed with the turn / ingest the stream.
    Continue,
    /// Retry the current API call after `delay_ms` (0 = immediately).
    Retry { delay_ms: u64 },
    /// Stop the query with the canonical error code.
    Stop { reason: &'static str },
}

/// Resource-budget decision at the top of a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BudgetAction {
    None,
    /// First budget hit: inject the handoff message and allow one more turn.
    InjectGrace,
    /// A full turn elapsed past the grace point while still over budget.
    Stop {
        reason: &'static str,
    },
}

/// All retry, budget and grace counters for one query.
pub(super) struct TurnRetryState {
    retry_budget: u32,
    retry_attempts: u32,
    truncated_stream_retries: u32,
    empty_stream_retries: u32,
    overflow_retries: u32,
    pub(super) budget_grace_turn: Option<u32>,
    pub(super) token_telemetry_announced: usize,
    pub(super) cost_telemetry_announced: usize,
    pub(super) budget_warned_70: bool,
    pub(super) budget_warned_90: bool,
    pub(super) budget_exhausted_injected: bool,
    promise_nudge_used: bool,
    prev_turn_had_error: bool,
}

/// Upper bound on text length for the first-turn and mid-task promise
/// triggers: a stalled reply is short; a legitimate answer usually is
/// not. The error-followup trigger has no length bound.
pub(super) const MAX_FIRST_TURN_TEXT_CHARS: usize = 800;

impl TurnRetryState {
    pub(super) fn new(max_turns: Option<u32>) -> Self {
        Self {
            retry_budget: retry_budget_for(max_turns),
            retry_attempts: 0,
            truncated_stream_retries: 0,
            empty_stream_retries: 0,
            overflow_retries: 0,
            budget_grace_turn: None,
            token_telemetry_announced: 0,
            cost_telemetry_announced: 0,
            budget_warned_70: false,
            budget_warned_90: false,
            budget_exhausted_injected: false,
            promise_nudge_used: false,
            prev_turn_had_error: false,
        }
    }

    /// Monotonic attempt counter: advances on tool turns and on API retries,
    /// so the iteration/budget guards also fire during a retry storm.
    pub(super) fn attempt_count(&self, turn_count: u32) -> u32 {
        turn_count.saturating_add(self.retry_attempts)
    }

    pub(super) fn retry_attempts(&self) -> u32 {
        self.retry_attempts
    }

    pub(super) fn retry_budget(&self) -> u32 {
        self.retry_budget
    }

    pub(super) fn empty_stream_retries(&self) -> u32 {
        self.empty_stream_retries
    }

    pub(super) fn truncated_stream_retries(&self) -> u32 {
        self.truncated_stream_retries
    }

    /// Classify one API/stream result and update the owning counters.
    pub(super) fn observe(&mut self, outcome: StreamOutcome) -> LoopAction {
        match outcome {
            StreamOutcome::ApiStream => {
                self.retry_attempts = 0;
                LoopAction::Continue
            }
            StreamOutcome::ApiRetry => {
                if self.retry_attempts >= self.retry_budget {
                    LoopAction::Stop {
                        reason: "retry_limit_exceeded",
                    }
                } else {
                    self.retry_attempts = self.retry_attempts.saturating_add(1);
                    LoopAction::Retry { delay_ms: 0 }
                }
            }
            StreamOutcome::Complete => {
                self.truncated_stream_retries = 0;
                LoopAction::Continue
            }
            StreamOutcome::Timeout => LoopAction::Stop {
                reason: "stream_timeout",
            },
            StreamOutcome::Truncated { partial_output } => {
                self.truncated_stream_retries = self.truncated_stream_retries.saturating_add(1);
                if partial_output || self.truncated_stream_retries > MAX_TRUNCATED_STREAM_RETRIES {
                    LoopAction::Stop {
                        reason: "truncated_stream",
                    }
                } else {
                    LoopAction::Retry {
                        delay_ms: 500 * u64::from(self.truncated_stream_retries),
                    }
                }
            }
            StreamOutcome::Overflow => {
                if self.overflow_retries >= MAX_OVERFLOW_COMPACT_RETRIES {
                    LoopAction::Stop {
                        reason: "context_overflow",
                    }
                } else {
                    self.overflow_retries += 1;
                    LoopAction::Retry { delay_ms: 0 }
                }
            }
            StreamOutcome::Empty => {
                if self.empty_stream_retries < MAX_EMPTY_STREAM_RETRIES {
                    self.empty_stream_retries += 1;
                    LoopAction::Retry {
                        delay_ms: 500 * u64::from(self.empty_stream_retries),
                    }
                } else {
                    LoopAction::Stop {
                        reason: "empty_stream",
                    }
                }
            }
            StreamOutcome::Good => {
                self.empty_stream_retries = 0;
                self.overflow_retries = 0;
                LoopAction::Continue
            }
        }
    }

    /// Record whether the most recently executed tool turn produced any
    /// error result. Read by the promise guard's error-followup trigger.
    pub(super) fn note_tool_turn_had_error(&mut self, had_error: bool) {
        self.prev_turn_had_error = had_error;
    }

    /// Decide whether a text-only turn should be nudged back into execution
    /// instead of completing the query, and which trigger fired. Triggers
    /// are structural, not textual, so they work in any language, in
    /// priority order: the previous tool turn failed (`Error`, no shape
    /// bound), a short first-turn reply to a non-question prompt
    /// (`FirstTurn`), or a short mid-task reply while open todo items
    /// remain (`MidTaskPending`, #1059 — `pending_work` is consulted only
    /// here). One-shot per query across ALL triggers, only when tools
    /// exist — a second text-only turn completes normally, never a nudge
    /// loop.
    ///
    /// `user_prompt_trivial` (#1056) suppresses only `FirstTurn`: a
    /// greeting-shaped exchange (`hi` → "Hello! How can I help?") is a
    /// legitimate opener, not a stall, and the heuristic cannot tell it
    /// from a short promise by reply length alone.
    pub(super) fn decide_promise_nudge(
        &mut self,
        has_tools: bool,
        is_first_turn: bool,
        user_is_question: bool,
        user_prompt_trivial: bool,
        text_chars: usize,
        pending_work: PendingWork,
    ) -> Option<PromiseNudgeTrigger> {
        if self.promise_nudge_used || !has_tools || self.grace_active() {
            return None;
        }
        let trigger = if self.prev_turn_had_error {
            Some(PromiseNudgeTrigger::Error)
        } else if is_first_turn
            && !user_is_question
            && !user_prompt_trivial
            && text_chars <= MAX_FIRST_TURN_TEXT_CHARS
        {
            Some(PromiseNudgeTrigger::FirstTurn)
        } else if !is_first_turn
            && text_chars <= MAX_FIRST_TURN_TEXT_CHARS
            && matches!(pending_work, PendingWork::Items(n) if n > 0)
        {
            Some(PromiseNudgeTrigger::MidTaskPending)
        } else {
            None
        };
        if trigger.is_some() {
            self.promise_nudge_used = true;
        }
        trigger
    }
}

#[cfg(test)]
mod tests;
