//! Terminal-outcome turn recording (#799, #1058): non-completed query
//! outcomes are recorded even when zero tools ran, optionally carrying a
//! still-pending promise-guard firing. Split out of `telemetry_record`
//! so that file stays under the length ratchet.

use super::telemetry_record::record_turn_with_nudge_inner;
use crate::engine::evolution::TrajectoryOutcome;
use crate::engine::query_engine::QueryLoopConfig;
use crate::engine::telemetry::types::{TurnMetrics, TurnOrigin, TurnOutcome};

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
    metrics: TurnMetrics,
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
        metrics,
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
    metrics: TurnMetrics,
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
        metrics,
    )
    .await;
}

/// Spawning-path attribution for a turn (#1106), derived from fields
/// the spawning paths already stamp on `QueryLoopConfig` — no manager
/// threading needed: the team executor sets `team_id`, the task
/// manager sets `task_id`, and the cron/wake headless runners stamp
/// `agent_label` plus a `{label}-{uuid}` session id (`startup.rs`).
/// `None` is an ordinary user-driven turn (stored as NULL origin).
pub(super) fn derive_turn_origin(
    team_id: Option<&str>,
    task_id: Option<&str>,
    agent_label: Option<&str>,
    session_id: Option<&str>,
) -> Option<TurnOrigin> {
    if team_id.is_some() {
        return Some(TurnOrigin::Team);
    }
    if task_id.is_some() {
        return Some(TurnOrigin::Task);
    }
    let label = agent_label.unwrap_or("");
    let session = session_id.unwrap_or("");
    if label == "cron" || session.starts_with("cron-") {
        return Some(TurnOrigin::Cron);
    }
    if label == "wake" || session.starts_with("wake-") {
        return Some(TurnOrigin::Wake);
    }
    // Prefix, not substring: a live cwd-derived or peer-supplied session
    // id that merely contains "fixture" is not a fixture run (#1119 review).
    if session.starts_with("fixture-") {
        return Some(TurnOrigin::Fixture);
    }
    None
}

/// [`derive_turn_origin`] over a live config's stamped fields (#1106).
pub(super) fn derive_turn_origin_for(config: &QueryLoopConfig) -> Option<TurnOrigin> {
    derive_turn_origin(
        config.team_id.as_deref(),
        config.task_id.as_deref(),
        config.agent_label.as_deref(),
        config.session_id.as_deref(),
    )
}
