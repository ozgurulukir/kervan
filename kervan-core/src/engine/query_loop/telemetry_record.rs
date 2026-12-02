//! Telemetry turn recording & tool-health persistence helpers (#799).

use std::sync::Arc;

use crate::engine::cost_tracker::CostTracker;
use crate::engine::evolution::TrajectoryOutcome;
use crate::engine::query_engine::{QueryLoopConfig, EMPTY_USAGE};
use crate::engine::telemetry::collector::TelemetryCollector;
use crate::engine::telemetry::types::{ToolCallRecord, TurnOutcome};
use crate::engine::tool_health::ToolHealthRecord;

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
) {
    let mut usage = EMPTY_USAGE;
    usage.input_tokens = input_tokens;
    usage.output_tokens = output_tokens;
    let cost = CostTracker::new().calculate_cost(&usage, &model);
    let session = session_id.as_deref().unwrap_or_default();
    if let Err(e) = telemetry.record_turn_detailed(
        session,
        input_tokens,
        output_tokens,
        cost,
        duration_ms,
        outcome,
        error_code.as_deref(),
        &model,
        tool_calls,
    ) {
        tracing::warn!("Telemetry record_turn_detailed failed: {}", e);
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
    record_turn(
        config,
        duration_ms,
        0,
        0,
        turn_outcome,
        Some(err_code),
        Vec::new(),
    )
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::tool_health::ToolHealthTracker;
    use tempfile::tempdir;

    #[test]
    fn terminal_and_turn_recorders_cover_all_outcomes_and_tool_health() {
        let dir = tempdir().unwrap();
        let collector = Arc::new(TelemetryCollector::with_path(&dir.path().join("t.db")).unwrap());
        let health = ToolHealthTracker::new();
        health.record_failure_with_kind("Bash", "timed out", true);

        record_turn_blocking(
            Arc::clone(&collector),
            health.export_records(),
            "claude-sonnet".into(),
            Some("s1".into()),
            120,
            100,
            40,
            TurnOutcome::Completed,
            None,
            vec![ToolCallRecord {
                tool_name: "Bash".into(),
                duration_ms: 80,
                success: false,
                permission_decision: "allow".into(),
                timed_out: true,
            }],
        );
        for outcome in [
            TrajectoryOutcome::Completed {
                final_text_preview: "ok".into(),
            },
            TrajectoryOutcome::Aborted,
            TrajectoryOutcome::MaxTurns,
            TrajectoryOutcome::Error {
                code: "budget_exceeded".into(),
                message: "cap".into(),
            },
            TrajectoryOutcome::Error {
                code: "provider_error".into(),
                message: "502".into(),
            },
        ] {
            let Some((turn_outcome, fixed_code)) = map_terminal_outcome(&outcome) else {
                continue;
            };
            let err_code = match &outcome {
                TrajectoryOutcome::Error { code, .. } => code.clone(),
                _ => fixed_code.to_string(),
            };
            record_turn_blocking(
                Arc::clone(&collector),
                health.export_records(),
                "claude-sonnet".into(),
                Some("s1".into()),
                50,
                0,
                0,
                turn_outcome,
                Some(err_code),
                Vec::new(),
            );
        }

        let stats = collector.get_stats().unwrap();
        assert_eq!(stats.total_turns, 5);
        assert_eq!(stats.failed_turns, 1);
        assert_eq!(stats.aborted_turns, 1);
        let page = collector.query_events(Some(10), None, None).unwrap();
        let codes: Vec<Option<&str>> = page
            .events
            .iter()
            .map(|e| e.error_code.as_deref())
            .collect();
        assert!(codes.contains(&Some("aborted")));
        assert!(codes.contains(&Some("max_turns")));
        assert!(codes.contains(&Some("budget_exceeded")));
        assert!(codes.contains(&Some("provider_error")));
        assert_eq!(collector.load_tool_health().unwrap().len(), 1);
    }

    #[test]
    fn tool_failure_reason_scrubs_secret_spanning_truncation_boundary() {
        let padding = "x".repeat(170);
        let payload = serde_json::json!({
            "error": format!("{padding} sk-abcdefghijklmnopqrstuvwxyz012345 tail")
        });
        let reason = format_tool_failure_reason(&payload);
        assert!(
            !reason.contains("sk-abcdefgh"),
            "partial secret across 200-char cap must be redacted first: {reason}"
        );
        assert!(reason.contains("[REDACTED_SECRET]"));
    }
}
