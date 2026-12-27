//! Shell-usage and policy-refusal derivation and persistence for the
//! telemetry store (#886, #1403), split out of `telemetry_record.rs` to keep
//! it under the length ratchet.

use std::sync::Arc;

use crate::engine::query_engine::QueryLoopConfig;
use crate::engine::security::{check_dangerous_command, shell_usage_of};
use crate::engine::telemetry::collector::TelemetryCollector;
use crate::engine::telemetry::refusal_store::refusal_shape;
use crate::engine::telemetry::shell_usage_store::bounded_program;
use crate::mesh::wire_scrubber::WireScrubber;
use crate::tools::execution_result::ToolExecutionKind;
use crate::tools::executor::ToolUseRequest;
use crate::tools::executor_telemetry::MeasuredToolExecution;
use crate::tools::trait_def::canonical_tool_name;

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
pub(crate) async fn record_shell_usage(config: &QueryLoopConfig, entries: Vec<(String, u32)>) {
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

/// Derive refusal counter entries from refused `Shell` calls only (#1403).
///
/// A `Refused` result with a `Permission denied:` message lands in the
/// `permission_denied` class; otherwise the closed `SecurityError` variant
/// that `bash_tool::validate_input` saw is recovered by re-running the pure
/// checker on the command (no message parsing), with `other_validation` for
/// non-safety pre-execution refusals. Results and requests correspond 1:1 by
/// index (see `execute_tools_measured`).
pub(crate) fn collect_policy_refusal_entries(
    tool_uses: &[ToolUseRequest],
    measured: &[MeasuredToolExecution],
    collector: Option<&TelemetryCollector>,
) -> Vec<(String, String, u32)> {
    let bare = WireScrubber::default();
    let scrubber = collector.map(|c| c.scrubber()).unwrap_or(&bare);
    let mut entries = Vec::new();
    for (tu, m) in tool_uses.iter().zip(measured.iter()) {
        if m.result.kind != ToolExecutionKind::Refused
            || canonical_tool_name(&tu.name) != Some("Shell")
        {
            continue;
        }
        let Some(cmd) = tu.input.get("command").and_then(|v| v.as_str()) else {
            continue;
        };
        let kind = if m
            .result
            .output
            .as_str()
            .unwrap_or_default()
            .contains("Permission denied:")
        {
            "permission_denied"
        } else if let Err(err) = check_dangerous_command(cmd) {
            err.command_refusal_kind().unwrap_or("other_validation")
        } else {
            "other_validation"
        };
        if let Some(entry) = refusal_shape(cmd, kind, scrubber) {
            entries.push(entry);
        }
    }
    entries
}

/// Persist a batch of refusal shape counters via `spawn_blocking`.
pub(crate) async fn record_policy_refusals(
    config: &QueryLoopConfig,
    entries: Vec<(String, String, u32)>,
) {
    if entries.is_empty() {
        return;
    }
    let Some(telemetry) = config.telemetry.as_ref().map(Arc::clone) else {
        return;
    };
    if let Err(e) = tokio::task::spawn_blocking(move || {
        if let Err(e) = telemetry.save_policy_refusals(&entries) {
            tracing::warn!("Telemetry save_policy_refusals failed: {}", e);
        }
    })
    .await
    {
        tracing::warn!("Telemetry policy-refusal write task failed: {}", e);
    }
}
