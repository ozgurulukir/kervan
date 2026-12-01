//! Telemetry turn recording & tool-health persistence helpers (#799).

use std::sync::Arc;

use crate::engine::cost_tracker::CostTracker;
use crate::engine::evolution::TrajectoryOutcome;
use crate::engine::query_engine::{QueryLoopConfig, EMPTY_USAGE};
use crate::engine::telemetry::collector::TelemetryCollector;
use crate::engine::telemetry::types::{ToolCallRecord, TurnOutcome};
use crate::engine::tool_health::ToolHealthTracker;

#[allow(clippy::too_many_arguments)]
fn record_turn_inner(
    telemetry: Option<&Arc<TelemetryCollector>>,
    tool_health: &ToolHealthTracker,
    model: &str,
    session_id: Option<&str>,
    duration_ms: u64,
    input_tokens: u64,
    output_tokens: u64,
    outcome: TurnOutcome,
    error_code: Option<&str>,
    tool_calls: Vec<ToolCallRecord>,
) {
    let Some(telemetry) = telemetry else {
        return;
    };
    let mut usage = EMPTY_USAGE;
    usage.input_tokens = input_tokens;
    usage.output_tokens = output_tokens;
    let cost = CostTracker::new().calculate_cost(&usage, model);
    let session = session_id.unwrap_or_default();
    if let Err(e) = telemetry.record_turn_detailed(
        session,
        input_tokens,
        output_tokens,
        cost,
        duration_ms,
        outcome,
        error_code,
        model,
        tool_calls,
    ) {
        tracing::warn!("Telemetry record_turn_detailed failed: {}", e);
    }
    let records = tool_health.export_records();
    if !records.is_empty() {
        if let Err(e) = telemetry.save_tool_health(&records) {
            tracing::warn!("Telemetry save_tool_health failed: {}", e);
        }
    }
}

/// Record one turn (success, failure, abort, or budget exhaustion) into
/// `telemetry.db` and persist the `ToolHealthTracker` snapshot (#799).
pub(super) fn record_turn(
    config: &QueryLoopConfig,
    duration_ms: u64,
    input_tokens: u64,
    output_tokens: u64,
    outcome: TurnOutcome,
    error_code: Option<&str>,
    tool_calls: Vec<ToolCallRecord>,
) {
    record_turn_inner(
        config.telemetry.as_ref(),
        &config.tool_health,
        &config.model,
        config.session_id.as_deref(),
        duration_ms,
        input_tokens,
        output_tokens,
        outcome,
        error_code,
        tool_calls,
    );
}

/// Record a final completed (no-tools) turn cleanly from `run_query_loop`.
pub(super) fn record_completed_turn(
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
    );
}

fn record_terminal_inner(
    telemetry: Option<&Arc<TelemetryCollector>>,
    tool_health: &ToolHealthTracker,
    model: &str,
    session_id: Option<&str>,
    outcome: &TrajectoryOutcome,
    duration_ms: u64,
) {
    match outcome {
        TrajectoryOutcome::Completed { .. } => {}
        TrajectoryOutcome::Aborted => {
            record_turn_inner(
                telemetry,
                tool_health,
                model,
                session_id,
                duration_ms,
                0,
                0,
                TurnOutcome::Aborted,
                Some("aborted"),
                Vec::new(),
            );
        }
        TrajectoryOutcome::MaxTurns => {
            record_turn_inner(
                telemetry,
                tool_health,
                model,
                session_id,
                duration_ms,
                0,
                0,
                TurnOutcome::BudgetExhausted,
                Some("max_turns"),
                Vec::new(),
            );
        }
        TrajectoryOutcome::Error { code, .. } => {
            let turn_outcome = if code.contains("budget") || code == "max_turns" {
                TurnOutcome::BudgetExhausted
            } else {
                TurnOutcome::Failed
            };
            record_turn_inner(
                telemetry,
                tool_health,
                model,
                session_id,
                duration_ms,
                0,
                0,
                turn_outcome,
                Some(code.as_str()),
                Vec::new(),
            );
        }
    }
}

/// Record non-completed terminal query outcomes (`Aborted`, `MaxTurns`, `Failed`,
/// `BudgetExhausted`) even when zero tools ran (#799).
pub(super) fn record_terminal_outcome(
    config: &QueryLoopConfig,
    outcome: &TrajectoryOutcome,
    duration_ms: u64,
) {
    record_terminal_inner(
        config.telemetry.as_ref(),
        &config.tool_health,
        &config.model,
        config.session_id.as_deref(),
        outcome,
        duration_ms,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn terminal_and_turn_recorders_cover_all_outcomes_and_tool_health() {
        let dir = tempdir().unwrap();
        let collector = Arc::new(TelemetryCollector::with_path(&dir.path().join("t.db")).unwrap());
        let health = ToolHealthTracker::new();
        health.record_failure_with_kind("Bash", "timed out", true);

        record_turn_inner(
            Some(&collector),
            &health,
            "claude-sonnet",
            Some("s1"),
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
            record_terminal_inner(
                Some(&collector),
                &health,
                "claude-sonnet",
                Some("s1"),
                &outcome,
                50,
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
}
