//! Telemetry turn recording & tool-health persistence helpers (#799).

use std::sync::Arc;

use crate::engine::cost_tracker::CostTracker;
use crate::engine::evolution::TrajectoryOutcome;
use crate::engine::query_engine::{QueryLoopConfig, EMPTY_USAGE};
use crate::engine::security::shell_usage_of;
use crate::engine::telemetry::collector::TelemetryCollector;
use crate::engine::telemetry::shell_usage_store::bounded_program;
use crate::engine::telemetry::types::{ToolCallRecord, TurnOutcome};
use crate::engine::tool_health::ToolHealthRecord;
use crate::mesh::wire_scrubber::WireScrubber;
use crate::tools::executor::ToolUseRequest;
use crate::tools::trait_def::canonical_tool_name;

/// Serialize a failed tool output, scrub credentials before length capping, and
/// truncate to 200 characters so partial secrets cannot evade `WireScrubber`.
pub(super) fn format_tool_failure_reason(output: &serde_json::Value) -> String {
    let raw = serde_json::to_string(output).unwrap_or_default();
    crate::mesh::wire_scrubber::WireScrubber::default()
        .scrub_text(&raw)
        .chars()
        .take(200)
        .collect()
}

/// Feed one measured tool execution into health. Aborts and health-blocked
/// refusals describe the turn/health state, not the tool, so they never move
/// the failure counters (a blocked refusal must not extend its own disable).
pub(super) fn record_health(
    tracker: &crate::engine::tool_health::ToolHealthTracker,
    result: &crate::tools::executor::ToolExecutionResult,
    timed_out: bool,
    is_known_tool: bool,
) {
    use crate::tools::executor::ToolExecutionKind;
    if matches!(
        result.kind,
        ToolExecutionKind::Aborted | ToolExecutionKind::Blocked
    ) {
        return;
    }
    if result.is_error {
        if !is_known_tool {
            return; // misspelled tool names must not accrue records
        }
        let reason = format_tool_failure_reason(&result.output);
        tracker.record_failure_with_kind(&result.tool_name, &reason, timed_out);
    } else {
        tracker.record_success(&result.tool_name);
    }
}

#[allow(clippy::too_many_arguments)]
fn record_turn_blocking(
    telemetry: Arc<TelemetryCollector>,
    tool_health_records: Vec<ToolHealthRecord>,
    model: String,
    session_id: Option<String>,
    duration_ms: u64,
    input_tokens: u64,
    output_tokens: u64,
    outcome: TurnOutcome,
    error_code: Option<String>,
    tool_calls: Vec<ToolCallRecord>,
    nudge: Option<crate::engine::telemetry::types::PromiseGuardRecord>,
) {
    let mut usage = EMPTY_USAGE;
    usage.input_tokens = input_tokens;
    usage.output_tokens = output_tokens;
    let cost = CostTracker::new().calculate_cost(&usage, &model);
    let session = session_id.as_deref().unwrap_or_default();
    if let Err(e) = telemetry.record_turn_detailed_with_nudge(
        session,
        input_tokens,
        output_tokens,
        cost,
        duration_ms,
        outcome,
        error_code.as_deref(),
        &model,
        tool_calls,
        nudge,
    ) {
        tracing::warn!("Telemetry record_turn_detailed_with_nudge failed: {}", e);
    }
    if !tool_health_records.is_empty() {
        if let Err(e) = telemetry.save_tool_health(&tool_health_records) {
            tracing::warn!("Telemetry save_tool_health failed: {}", e);
        }
    }
}

/// Record one turn (success, failure, abort, or budget exhaustion) into
/// `telemetry.db` and persist the `ToolHealthTracker` snapshot (#799) via
/// `spawn_blocking` so SQLite writes and retention pruning never block Tokio
/// worker threads.
pub(super) async fn record_turn(
    config: &QueryLoopConfig,
    duration_ms: u64,
    input_tokens: u64,
    output_tokens: u64,
    outcome: TurnOutcome,
    error_code: Option<&str>,
    tool_calls: Vec<ToolCallRecord>,
) {
    record_turn_with_nudge_inner(
        config,
        duration_ms,
        input_tokens,
        output_tokens,
        outcome,
        error_code,
        tool_calls,
        None,
    )
    .await;
}

/// [`record_turn`] plus a promise-guard firing this turn followed (#1058):
/// the trigger and the retry outcome (`retry_had_tool_call`) ride this
/// turn's own row, so the firing rate and the retry-tool rate are
/// derivable from a single `turns` row.
#[allow(clippy::too_many_arguments)]
pub(super) async fn record_turn_with_nudge(
    config: &QueryLoopConfig,
    duration_ms: u64,
    input_tokens: u64,
    output_tokens: u64,
    outcome: TurnOutcome,
    error_code: Option<&str>,
    tool_calls: Vec<ToolCallRecord>,
    nudge: crate::engine::telemetry::types::PromiseGuardRecord,
) {
    record_turn_with_nudge_inner(
        config,
        duration_ms,
        input_tokens,
        output_tokens,
        outcome,
        error_code,
        tool_calls,
        Some(nudge),
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
async fn record_turn_with_nudge_inner(
    config: &QueryLoopConfig,
    duration_ms: u64,
    input_tokens: u64,
    output_tokens: u64,
    outcome: TurnOutcome,
    error_code: Option<&str>,
    tool_calls: Vec<ToolCallRecord>,
    nudge: Option<crate::engine::telemetry::types::PromiseGuardRecord>,
) {
    let Some(telemetry) = config.telemetry.as_ref().map(Arc::clone) else {
        return;
    };
    let tool_health_records = config.tool_health.export_records();
    let model = config.model.clone();
    let session_id = config.session_id.clone();
    let error_code = error_code.map(str::to_string);
    if let Err(e) = tokio::task::spawn_blocking(move || {
        record_turn_blocking(
            telemetry,
            tool_health_records,
            model,
            session_id,
            duration_ms,
            input_tokens,
            output_tokens,
            outcome,
            error_code,
            tool_calls,
            nudge,
        );
    })
    .await
    {
        tracing::warn!("Telemetry blocking write task failed: {}", e);
    }
}

/// Every Shell *invocation attempt* contributes its programs + shape mask.
/// Counts attempts even if later denied/failed — deterministic, derived from
/// `tool_uses` only (never the results). Aliases (`Bash`/`sh`/`pwsh`) normalize
/// to `Shell` and share rows. The daemon collector's secret-aware scrubber
/// bounds the names; without a collector (telemetry off) a bare default is
/// used, matching what a bare store write would apply.
pub(crate) fn collect_shell_usage_entries(
    tool_uses: &[ToolUseRequest],
    collector: Option<&TelemetryCollector>,
) -> Vec<(String, u32)> {
    let bare = WireScrubber::default();
    let scrubber = collector.map(|c| c.scrubber()).unwrap_or(&bare);
    let mut entries = Vec::new();
    for tu in tool_uses {
        if canonical_tool_name(&tu.name) != Some("Shell") {
            continue;
        }
        let Some(cmd) = tu.input.get("command").and_then(|v| v.as_str()) else {
            // Schema drift or a malformed model call: `turns.tool_calls` still
            // counts this Shell attempt, so say why `shell_usage` will not.
            tracing::warn!(
                tool_use_id = %tu.id,
                "Shell tool call has a missing or non-string 'command'; not counted in shell_usage"
            );
            continue;
        };
        let (programs, mask) = shell_usage_of(cmd);
        for program in programs {
            entries.push((bounded_program(&program, scrubber), mask));
        }
    }
    entries
}

/// Persist a batch of shell-usage invocations via `spawn_blocking` so the
/// collector mutex and SQLite write never block a Tokio worker.
pub(super) async fn record_shell_usage(config: &QueryLoopConfig, entries: Vec<(String, u32)>) {
    if entries.is_empty() {
        return;
    }
    let Some(telemetry) = config.telemetry.as_ref().map(Arc::clone) else {
        return;
    };
    if let Err(e) = tokio::task::spawn_blocking(move || {
        if let Err(e) = telemetry.save_shell_usage(&entries) {
            tracing::warn!("Telemetry save_shell_usage failed: {}", e);
        }
    })
    .await
    {
        tracing::warn!("Telemetry shell-usage write task failed: {}", e);
    }
}

/// Record a final completed (no-tools) turn cleanly from `run_query_loop`.
pub(super) async fn record_completed_turn(
    config: &QueryLoopConfig,
    turn_start: std::time::Instant,
    total_in: u64,
    in_start: u64,
    total_out: u64,
    out_start: u64,
) {
    record_turn(
        config,
        turn_start.elapsed().as_millis() as u64,
        total_in.saturating_sub(in_start),
        total_out.saturating_sub(out_start),
        TurnOutcome::Completed,
        None,
        Vec::new(),
    )
    .await;
}

/// [`record_completed_turn`] plus the promise-guard firing this (text-only)
/// turn followed: `retry_had_tool_call` is false by construction — the
/// caller is on the no-tool-calls path (#1058).
#[allow(clippy::too_many_arguments)]
pub(super) async fn record_completed_turn_with_nudge(
    config: &QueryLoopConfig,
    turn_start: std::time::Instant,
    total_in: u64,
    in_start: u64,
    total_out: u64,
    out_start: u64,
    nudge: crate::engine::telemetry::types::PromiseGuardRecord,
) {
    record_turn_with_nudge(
        config,
        turn_start.elapsed().as_millis() as u64,
        total_in.saturating_sub(in_start),
        total_out.saturating_sub(out_start),
        TurnOutcome::Completed,
        None,
        Vec::new(),
        nudge,
    )
    .await;
}

fn map_terminal_outcome(outcome: &TrajectoryOutcome) -> Option<(TurnOutcome, &'static str)> {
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
    let err_code = match outcome {
        TrajectoryOutcome::Error { code, .. } => code.as_str(),
        _ => fixed_code,
    };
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
    let err_code = match outcome {
        TrajectoryOutcome::Error { code, .. } => code.as_str(),
        _ => fixed_code,
    };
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

#[cfg(test)]
mod tests;
