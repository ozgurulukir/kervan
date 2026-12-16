//! Pure unit tests for [`super::TurnRetryState`] event sequences.

use super::*;

fn state() -> TurnRetryState {
    TurnRetryState::new(None)
}

#[test]
fn empty_stream_retries_twice_then_stops() {
    let mut s = state();
    assert_eq!(
        s.observe(StreamOutcome::Empty),
        LoopAction::Retry { delay_ms: 500 }
    );
    assert_eq!(
        s.observe(StreamOutcome::Empty),
        LoopAction::Retry { delay_ms: 1000 }
    );
    assert_eq!(
        s.observe(StreamOutcome::Empty),
        LoopAction::Stop {
            reason: "empty_stream"
        }
    );
}

#[test]
fn good_stream_resets_empty_and_overflow_streaks() {
    let mut s = state();
    assert_eq!(
        s.observe(StreamOutcome::Empty),
        LoopAction::Retry { delay_ms: 500 }
    );
    assert_eq!(
        s.observe(StreamOutcome::Overflow),
        LoopAction::Retry { delay_ms: 0 }
    );
    assert_eq!(s.observe(StreamOutcome::Good), LoopAction::Continue);
    assert_eq!(
        s.observe(StreamOutcome::Empty),
        LoopAction::Retry { delay_ms: 500 }
    );
    assert_eq!(
        s.observe(StreamOutcome::Overflow),
        LoopAction::Retry { delay_ms: 0 }
    );
}

#[test]
fn overflow_retries_twice_then_stops() {
    let mut s = state();
    assert_eq!(
        s.observe(StreamOutcome::Overflow),
        LoopAction::Retry { delay_ms: 0 }
    );
    assert_eq!(
        s.observe(StreamOutcome::Overflow),
        LoopAction::Retry { delay_ms: 0 }
    );
    assert_eq!(
        s.observe(StreamOutcome::Overflow),
        LoopAction::Stop {
            reason: "context_overflow"
        }
    );
}

#[test]
fn truncated_stream_retries_with_backoff_then_stops() {
    let mut s = state();
    let truncated = StreamOutcome::Truncated {
        partial_output: false,
    };
    assert_eq!(s.observe(truncated), LoopAction::Retry { delay_ms: 500 });
    assert_eq!(s.observe(truncated), LoopAction::Retry { delay_ms: 1000 });
    assert_eq!(
        s.observe(truncated),
        LoopAction::Stop {
            reason: "truncated_stream"
        }
    );
}

#[test]
fn partial_truncated_stream_stops_immediately() {
    let mut s = state();
    assert_eq!(
        s.observe(StreamOutcome::Truncated {
            partial_output: true
        }),
        LoopAction::Stop {
            reason: "truncated_stream"
        }
    );
}

#[test]
fn complete_ingest_resets_truncated_streak() {
    let mut s = state();
    let truncated = StreamOutcome::Truncated {
        partial_output: false,
    };
    assert_eq!(s.observe(truncated), LoopAction::Retry { delay_ms: 500 });
    assert_eq!(s.observe(StreamOutcome::Complete), LoopAction::Continue);
    assert_eq!(s.observe(truncated), LoopAction::Retry { delay_ms: 500 });
}

#[test]
fn timeout_is_terminal() {
    let mut s = state();
    assert_eq!(
        s.observe(StreamOutcome::Timeout),
        LoopAction::Stop {
            reason: "stream_timeout"
        }
    );
}

#[test]
fn api_retry_budget_is_capped_by_max_turns() {
    let mut s = TurnRetryState::new(Some(3));
    for _ in 0..3 {
        assert_eq!(
            s.observe(StreamOutcome::ApiRetry),
            LoopAction::Retry { delay_ms: 0 }
        );
    }
    assert_eq!(s.attempt_count(1), 4);
    assert_eq!(
        s.observe(StreamOutcome::ApiRetry),
        LoopAction::Stop {
            reason: "retry_limit_exceeded"
        }
    );
}

#[test]
fn healthy_api_call_clears_retry_streak() {
    let mut s = TurnRetryState::new(Some(2));
    assert_eq!(
        s.observe(StreamOutcome::ApiRetry),
        LoopAction::Retry { delay_ms: 0 }
    );
    assert_eq!(s.observe(StreamOutcome::ApiStream), LoopAction::Continue);
    assert_eq!(
        s.observe(StreamOutcome::ApiRetry),
        LoopAction::Retry { delay_ms: 0 }
    );
}

#[test]
fn grace_injects_once_then_hard_stops() {
    let mut s = state();
    assert_eq!(
        s.observe_resource_budget(false, false, 0),
        BudgetAction::None
    );
    assert_eq!(
        s.observe_resource_budget(true, false, 0),
        BudgetAction::InjectGrace
    );
    assert_eq!(s.observe_resource_budget(true, true, 0), BudgetAction::None);
    assert_eq!(
        s.observe_resource_budget(true, false, 1),
        BudgetAction::Stop {
            reason: "budget_exceeded"
        }
    );
}

#[test]
fn telemetry_levels_fire_once_per_resource() {
    let mut s = state();
    assert_eq!(s.cross_budget_level(40, BudgetKind::Token), None);
    assert_eq!(s.cross_budget_level(50, BudgetKind::Token), Some(50));
    assert_eq!(s.cross_budget_level(60, BudgetKind::Token), None);
    assert_eq!(s.cross_budget_level(75, BudgetKind::Token), Some(75));
    assert_eq!(s.cross_budget_level(95, BudgetKind::Token), Some(90));
    assert_eq!(s.cross_budget_level(100, BudgetKind::Token), None);
    assert_eq!(s.cross_budget_level(50, BudgetKind::Cost), Some(50));
}

#[test]
fn promise_nudge_first_turn_short_nonquestion_fires_once() {
    let mut s = state();
    // (has_tools, is_first_turn, user_is_question, text_chars)
    assert!(s
        .decide_promise_nudge(true, true, false, false, 40, PendingWork::NotApplicable)
        .is_some());
    // One-shot: a second text-only turn completes normally.
    assert!(s
        .decide_promise_nudge(true, true, false, false, 40, PendingWork::NotApplicable)
        .is_none());
}

#[test]
fn promise_nudge_skips_questions_long_answers_and_later_turns() {
    let mut s = state();
    // A short answer to a question is legitimate.
    assert!(s
        .decide_promise_nudge(true, true, true, false, 40, PendingWork::NotApplicable)
        .is_none());
    // A long opening answer is a final answer, not a stall.
    assert!(s
        .decide_promise_nudge(true, true, false, false, 900, PendingWork::NotApplicable)
        .is_none());
    // Mid-task text-only turns are usually the final answer.
    assert!(s
        .decide_promise_nudge(true, false, false, false, 40, PendingWork::NotApplicable)
        .is_none());
}

#[test]
fn promise_nudge_trivial_opener_suppresses_first_turn_only() {
    // #1056: a greeting-shaped first exchange never nudges…
    let mut s = state();
    assert!(s
        .decide_promise_nudge(true, true, false, true, 40, PendingWork::NotApplicable)
        .is_none());
    // …and suppression does not spend the one-shot: a later genuine
    // stall in the same query still nudges.
    assert!(s
        .decide_promise_nudge(true, true, false, false, 40, PendingWork::NotApplicable)
        .is_some());

    // The error trigger is unaffected by triviality (#1056 scope).
    let mut s = state();
    s.note_tool_turn_had_error(true);
    assert!(s
        .decide_promise_nudge(true, true, false, true, 40, PendingWork::NotApplicable)
        .is_some());
}

#[test]
fn promise_nudge_after_tool_error_fires_regardless_of_shape() {
    let mut s = state();
    s.note_tool_turn_had_error(true);
    // Even long, even answering a question: explaining a failure instead
    // of retrying is the stall this trigger exists for.
    assert!(s
        .decide_promise_nudge(true, false, true, false, 5000, PendingWork::NotApplicable)
        .is_some());
}

#[test]
fn promise_nudge_requires_tools() {
    let mut s = state();
    s.note_tool_turn_had_error(true);
    assert!(s
        .decide_promise_nudge(false, true, false, false, 40, PendingWork::NotApplicable)
        .is_none());
}

#[test]
fn promise_nudge_decide_reports_distinct_triggers() {
    let mut s = state();
    // (has_tools, is_first_turn, user_is_question, text_chars, pending_work)
    assert_eq!(
        s.decide_promise_nudge(true, true, false, false, 40, PendingWork::NotApplicable),
        Some(PromiseNudgeTrigger::FirstTurn)
    );
    // One-shot across all triggers: spent.
    assert_eq!(
        s.decide_promise_nudge(true, false, false, false, 40, PendingWork::Items(2)),
        None
    );

    let mut s = state();
    s.note_tool_turn_had_error(true);
    assert_eq!(
        s.decide_promise_nudge(true, false, true, false, 5000, PendingWork::NotApplicable),
        Some(PromiseNudgeTrigger::Error)
    );

    let mut s = state();
    assert_eq!(
        s.decide_promise_nudge(true, false, false, false, 40, PendingWork::Items(1)),
        Some(PromiseNudgeTrigger::MidTaskPending)
    );
    // One-shot holds across triggers in the same query.
    assert_eq!(
        s.decide_promise_nudge(true, false, false, false, 40, PendingWork::Items(1)),
        None
    );
}

#[test]
fn promise_nudge_mid_task_requires_pending_work_and_short_reply() {
    let mut s = state();
    // Mid-task final summary: no open items -> never nudges.
    assert_eq!(
        s.decide_promise_nudge(true, false, false, false, 40, PendingWork::Empty),
        None
    );
    // No pending-work source on this surface -> today's behaviour, fail-closed.
    assert_eq!(
        s.decide_promise_nudge(true, false, false, false, 40, PendingWork::Unavailable),
        None
    );
    // A long mid-task reply is a final answer, not a stall promise.
    assert_eq!(
        s.decide_promise_nudge(true, false, false, false, 900, PendingWork::Items(1)),
        None
    );
    // First-turn path does not consult pending work (items are irrelevant).
    assert_eq!(
        s.decide_promise_nudge(true, true, false, false, 40, PendingWork::Unavailable),
        Some(PromiseNudgeTrigger::FirstTurn)
    );

    let mut s = state();
    // Without tools nothing fires, pending work or not.
    assert_eq!(
        s.decide_promise_nudge(false, false, false, false, 40, PendingWork::Items(1)),
        None
    );
    // Error trigger outranks mid-task: same query, only the error is recorded.
    s.note_tool_turn_had_error(true);
    assert_eq!(
        s.decide_promise_nudge(true, false, false, false, 40, PendingWork::Items(1)),
        Some(PromiseNudgeTrigger::Error)
    );
    assert_eq!(
        s.decide_promise_nudge(true, false, false, false, 40, PendingWork::Items(1)),
        None
    );
}

#[test]
fn api_retry_on_grace_call_does_not_consume_grace() {
    // #1198: grace decisions key on turn_count, so a 429 ApiRetry on the
    // grace call itself must not hard-stop before the grace response is
    // delivered — the same turn re-checks as None (no re-inject, no stop).
    let mut s = state();
    assert_eq!(
        s.observe_resource_budget(true, false, 3),
        BudgetAction::InjectGrace
    );
    assert!(s.grace_active());
    assert_eq!(
        s.observe(StreamOutcome::ApiRetry),
        LoopAction::Retry { delay_ms: 0 }
    );
    assert_eq!(
        s.observe_resource_budget(true, false, 3),
        BudgetAction::None
    );
    assert!(s.grace_active());
    // A genuinely later turn past the grace point still hard-stops.
    assert_eq!(
        s.observe_resource_budget(true, false, 4),
        BudgetAction::Stop {
            reason: "budget_exceeded"
        }
    );
}

#[test]
fn grace_active_after_iteration_exhaustion_and_suppresses_nudge() {
    let mut s = state();
    assert!(!s.grace_active());
    assert!(s.should_inject_exhaustion(10, 10));
    assert!(s.grace_active());
    // The promise guard must not spend a post-grace turn (#1198).
    assert!(s
        .decide_promise_nudge(true, true, false, false, 40, PendingWork::NotApplicable)
        .is_none());
}

#[test]
fn warnings_and_exhaustion_fire_once() {
    let mut s = state();
    assert_eq!(s.iteration_warnings(7, 10), (true, false));
    assert_eq!(s.iteration_warnings(7, 10), (false, false));
    assert_eq!(s.iteration_warnings(9, 10), (false, true));
    assert_eq!(s.iteration_warnings(9, 10), (false, false));
    assert!(s.should_inject_exhaustion(10, 10));
    assert!(!s.should_inject_exhaustion(10, 10));
}
