//! Pure retry / budget / grace state for the query loop.
//!
//! `run_query_loop` used to keep a dozen mutable flags inline and interleave
//! their updates with message pushes, compaction and telemetry. This module
//! owns those counters and turns each decision into a pure [`LoopAction`];
//! the loop performs the side effects. Every branch mirrors the previous
//! inline behavior exactly, including the asymmetric retry caps (the
//! truncated counter is incremented before a `>` check, empty uses `<`, and
//! overflow uses `>=`).

use super::{
    newly_crossed_budget_level, retry_budget_for, BUDGET_TELEMETRY_LEVELS,
    MAX_EMPTY_STREAM_RETRIES, MAX_OVERFLOW_COMPACT_RETRIES, MAX_TRUNCATED_STREAM_RETRIES,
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
    budget_grace_turn: Option<u32>,
    token_telemetry_announced: usize,
    cost_telemetry_announced: usize,
    budget_warned_70: bool,
    budget_warned_90: bool,
    budget_exhausted_injected: bool,
    promise_nudge_used: bool,
    prev_turn_had_error: bool,
}

/// Upper bound on first-turn text length for the promise guard: a stalled
/// first response is short; a legitimate opening answer usually is not.
/// The error-followup trigger has no length bound.
const MAX_FIRST_TURN_TEXT_CHARS: usize = 800;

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

    /// Advance a budget telemetry level, returning the newly crossed percent.
    pub(super) fn cross_budget_level(&mut self, percent: u64, kind: BudgetKind) -> Option<u64> {
        let announced = match kind {
            BudgetKind::Token => &mut self.token_telemetry_announced,
            BudgetKind::Cost => &mut self.cost_telemetry_announced,
        };
        let level = newly_crossed_budget_level(percent, *announced)?;
        *announced = BUDGET_TELEMETRY_LEVELS
            .iter()
            .position(|&l| l == level)
            .unwrap_or(0)
            + 1;
        Some(level)
    }

    /// Grace injection / hard stop for the cost+token budget.
    pub(super) fn observe_resource_budget(
        &mut self,
        cost_hit: bool,
        token_hit: bool,
        turn_count: u32,
    ) -> BudgetAction {
        if !cost_hit && !token_hit {
            return BudgetAction::None;
        }
        if self
            .budget_grace_turn
            .is_some_and(|grace| turn_count > grace)
        {
            return BudgetAction::Stop {
                reason: "budget_exceeded",
            };
        }
        if self.budget_grace_turn.is_none() {
            self.budget_grace_turn = Some(turn_count);
            return BudgetAction::InjectGrace;
        }
        BudgetAction::None
    }

    /// 70%/90% iteration warnings, each fired at most once per query.
    pub(super) fn iteration_warnings(
        &mut self,
        attempt_count: u32,
        max_turns: u32,
    ) -> (bool, bool) {
        let ratio = attempt_count as f32 / max_turns as f32;
        let warn_70 = ratio >= 0.7 && !self.budget_warned_70;
        if warn_70 {
            self.budget_warned_70 = true;
        }
        let warn_90 = ratio >= 0.9 && !self.budget_warned_90;
        if warn_90 {
            self.budget_warned_90 = true;
        }
        (warn_70, warn_90)
    }

    /// Whether to inject the final-answer handoff at the iteration limit.
    pub(super) fn should_inject_exhaustion(&mut self, attempt_count: u32, max_turns: u32) -> bool {
        if attempt_count == max_turns && !self.budget_exhausted_injected {
            self.budget_exhausted_injected = true;
            return true;
        }
        false
    }

    /// Record whether the most recently executed tool turn produced any
    /// error result. Read by the promise guard's error-followup trigger.
    pub(super) fn note_tool_turn_had_error(&mut self, had_error: bool) {
        self.prev_turn_had_error = had_error;
    }

    /// Whether a text-only turn should be nudged back into execution
    /// instead of completing the query. Triggers are structural, not
    /// textual, so they work in any language: the previous tool turn
    /// failed, or a short first-turn reply to a non-question prompt.
    /// One-shot per query, only when tools exist — a second text-only
    /// turn completes normally, never a nudge loop.
    pub(super) fn should_nudge_for_promise(
        &mut self,
        has_tools: bool,
        is_first_turn: bool,
        user_is_question: bool,
        text_chars: usize,
    ) -> bool {
        if self.promise_nudge_used || !has_tools {
            return false;
        }
        let trigger = self.prev_turn_had_error
            || (is_first_turn && !user_is_question && text_chars <= MAX_FIRST_TURN_TEXT_CHARS);
        if trigger {
            self.promise_nudge_used = true;
        }
        trigger
    }
}

#[cfg(test)]
mod tests;
