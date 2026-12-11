//! Terminal-outcome turn recording (#799, #1058): non-completed query
//! outcomes are recorded even when zero tools ran, optionally carrying a
//! still-pending promise-guard firing. Split out of `telemetry_record`
//! so that file stays under the length ratchet.

use super::telemetry_record::record_turn_with_nudge_inner;
use crate::engine::evolution::TrajectoryOutcome;
use crate::engine::query_engine::QueryLoopConfig;
use crate::engine::telemetry::types::TurnOutcome;

pub(super) fn map_terminal_outcome(
    outcome: &TrajectoryOutcome,
) -> Option<(TurnOutcome, &'static str)> {
    match outcome {
        TrajectoryOutcome::Completed { .. } => None,
        TrajectoryOutcome::Aborted => Some((TurnOutcome::Aborted, "aborted")),
        TrajectoryOutcome::MaxTurns => Some((TurnOutcome::BudgetExhausted, "max_turns")),
        TrajectoryOutcome::Error { code, .. } => {
            let turn_outcome = if code.contains("budget") || code == "max_turns" {
                TurnOutcome::BudgetExhausted
            } else {
                TurnOutcome::Failed
            };
            Some((turn_outcome, ""))
        }
    }
}

fn terminal_err_code<'a>(outcome: &'a TrajectoryOutcome, fixed_code: &'a str) -> &'a str {
    match outcome {
        TrajectoryOutcome::Error { code, .. } => code.as_str(),
        _ => fixed_code,
    }
}

/// Record non-completed terminal query outcomes (`Aborted`, `MaxTurns`, `Failed`,
/// `BudgetExhausted`) even when zero tools ran (#799).
pub(super) async fn record_terminal_outcome(
    config: &QueryLoopConfig,
    outcome: &TrajectoryOutcome,
    duration_ms: u64,
) {
    let Some((turn_outcome, fixed_code)) = map_terminal_outcome(outcome) else {
        return;
    };
    let err_code = terminal_err_code(outcome, fixed_code);
    record_turn_with_nudge_inner(
        config,
        duration_ms,
        0,
        0,
        turn_outcome,
        Some(err_code),
        Vec::new(),
        None,
    )
    .await;
}

/// [`record_terminal_outcome`] plus a promise-guard firing still pending
/// when the retry turn never produced a recordable turn (abort, provider
/// failure, budget exhaustion before the next model reply): the firing is
/// flushed onto this terminal row with `retry_had_tool_call = false` —
/// the retry turn had no tool call (#1058 acceptance 1-3). Completed
/// outcomes never reach here ([`map_terminal_outcome`] returns `None`):
/// the retry turn is then recorded as a normal completed turn carrying
/// the nudge (tool turn → true, text-only finish → false).
pub(super) async fn record_terminal_outcome_with_nudge(
    config: &QueryLoopConfig,
    outcome: &TrajectoryOutcome,
    duration_ms: u64,
    nudge: crate::engine::telemetry::types::PromiseGuardRecord,
) {
    let Some((turn_outcome, fixed_code)) = map_terminal_outcome(outcome) else {
        return;
    };
    let err_code = terminal_err_code(outcome, fixed_code);
    record_turn_with_nudge_inner(
        config,
        duration_ms,
        0,
        0,
        turn_outcome,
        Some(err_code),
        Vec::new(),
        Some(nudge),
    )
    .await;
}
