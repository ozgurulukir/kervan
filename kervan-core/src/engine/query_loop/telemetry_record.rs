//! Telemetry turn recording & tool-health persistence helpers (#799, #1058).

pub(super) use super::telemetry_terminal::{
    derive_turn_origin_for, record_terminal_outcome, record_terminal_outcome_with_nudge,
};

use std::sync::Arc;

use crate::engine::cost_tracker::CostTracker;
use crate::engine::query_engine::{QueryLoopConfig, EMPTY_USAGE};
use crate::engine::telemetry::collector::TelemetryCollector;
use crate::engine::telemetry::types::{ToolCallRecord, TurnMetrics, TurnOrigin, TurnOutcome};
use crate::engine::tool_health::ToolHealthRecord;

use super::telemetry_shell::{collect_policy_refusal_entries, record_policy_refusals};
pub(crate) use super::telemetry_shell::{collect_shell_usage_entries, record_shell_usage};

pub(crate) type ShellUsageEntries = Vec<(String, u32)>;
pub(crate) type PolicyRefusalEntries = Vec<(String, String, u32)>;

/// Collect shell-usage and policy-refusal shape counters from one tool batch.
pub(crate) fn collect_usage(
    tool_uses: &[crate::tools::executor::ToolUseRequest],
    measured: &[crate::tools::executor_telemetry::MeasuredToolExecution],
    collector: Option<&TelemetryCollector>,
) -> (ShellUsageEntries, PolicyRefusalEntries) {
    (
        collect_shell_usage_entries(tool_uses, collector),
        collect_policy_refusal_entries(tool_uses, measured, collector),
    )
}

/// Persist shell-usage and policy-refusal shape counters for one tool batch.
pub(crate) async fn record_usage(
    config: &QueryLoopConfig,
    usage: ShellUsageEntries,
    refusals: PolicyRefusalEntries,
) {
    record_shell_usage(config, usage).await;
    record_policy_refusals(config, refusals).await;
}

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

/// Feed one measured tool execution into health. Aborts, health-blocked
/// refusals, and policy refusals describe the turn/health/guard state, not
/// the tool, so they never move the failure counters — and record no success
/// either, since a refusal is not a call outcome (a blocked refusal must not
/// extend its own disable, and repeated guardrail refusals must not disable
/// the tool they guard).
pub(super) fn record_health(
    tracker: &crate::engine::tool_health::ToolHealthTracker,
    result: &crate::tools::executor::ToolExecutionResult,
    timed_out: bool,
    is_known_tool: bool,
) {
    use crate::tools::executor::ToolExecutionKind;
    if matches!(
        result.kind,
        ToolExecutionKind::Aborted | ToolExecutionKind::Blocked | ToolExecutionKind::Refused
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
    origin: Option<TurnOrigin>,
    metrics: TurnMetrics,
) {
    let mut usage = EMPTY_USAGE;
    usage.input_tokens = input_tokens;
    usage.output_tokens = output_tokens;
    let cost = CostTracker::new().calculate_cost(&usage, &model);
    let session = session_id.as_deref().unwrap_or_default();
    if let Err(e) = telemetry.record_turn_detailed_with_metrics(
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
        origin,
        metrics,
    ) {
        tracing::warn!("Telemetry record_turn_detailed_with_metrics failed: {}", e);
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
#[allow(clippy::too_many_arguments)]
pub(super) async fn record_turn(
    config: &QueryLoopConfig,
    duration_ms: u64,
    input_tokens: u64,
    output_tokens: u64,
    outcome: TurnOutcome,
    error_code: Option<&str>,
    tool_calls: Vec<ToolCallRecord>,
    metrics: TurnMetrics,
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
        metrics,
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
    metrics: TurnMetrics,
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
        metrics,
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn record_turn_with_nudge_inner(
    config: &QueryLoopConfig,
    duration_ms: u64,
    input_tokens: u64,
    output_tokens: u64,
    outcome: TurnOutcome,
    error_code: Option<&str>,
    tool_calls: Vec<ToolCallRecord>,
    nudge: Option<crate::engine::telemetry::types::PromiseGuardRecord>,
    metrics: TurnMetrics,
) {
    let Some(telemetry) = config.telemetry.as_ref().map(Arc::clone) else {
        return;
    };
    let tool_health_records = config.tool_health.export_records();
    let model = config.model.clone();
    let session_id = config.session_id.clone();
    let origin = derive_turn_origin_for(config);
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
            origin,
            metrics,
        );
    })
    .await
    {
        tracing::warn!("Telemetry blocking write task failed: {}", e);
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
    metrics: TurnMetrics,
) {
    record_turn(
        config,
        turn_start.elapsed().as_millis() as u64,
        total_in.saturating_sub(in_start),
        total_out.saturating_sub(out_start),
        TurnOutcome::Completed,
        None,
        Vec::new(),
        metrics,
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
    metrics: TurnMetrics,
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
        metrics,
    )
    .await;
}

#[cfg(test)]
mod tests;
