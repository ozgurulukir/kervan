//! Terminal exit helpers for `run_query_loop` (#1167): one place to record a
//! terminal trajectory + telemetry row and emit the Result event.

use tokio::sync::mpsc;

use crate::engine::cost_tracker::CostTracker;
use crate::engine::query_engine::{EngineError, EngineEvent, QueryLoopConfig, QueryStatus};
use crate::engine::telemetry::types::TurnMetrics;
use crate::models::message::Usage;

use super::record_query_trajectory;
use super::send_terminal_result;

/// Record an aborted query's trajectory + terminal telemetry row.
pub(super) async fn record_aborted_trajectory(
    config: &QueryLoopConfig,
    traj_prompt: &str,
    traj_actions: &mut Vec<crate::engine::evolution::TrajectoryAction>,
    pending_nudge: Option<crate::engine::telemetry::types::PromiseGuardRecord>,
    start_time: std::time::Instant,
    metrics: TurnMetrics,
) {
    record_query_trajectory(
        config,
        traj_prompt,
        std::mem::take(traj_actions),
        crate::engine::evolution::TrajectoryOutcome::Aborted,
        start_time.elapsed().as_millis() as u64,
        pending_nudge,
        metrics,
    )
    .await;
}

/// Record an aborted query and emit the terminal `Result{Aborted}` event
/// (awaited, so a full channel cannot silently drop it). Shared by the
/// loop-top abort and the mid-stream ingest abort (#1183 review).
#[allow(clippy::too_many_arguments)]
pub(super) async fn finish_aborted_query(
    config: &QueryLoopConfig,
    traj_prompt: &str,
    traj_actions: &mut Vec<crate::engine::evolution::TrajectoryAction>,
    pending_nudge: Option<crate::engine::telemetry::types::PromiseGuardRecord>,
    tx: &mpsc::Sender<EngineEvent>,
    start_time: std::time::Instant,
    cost_tracker: &CostTracker,
    total_usage: Usage,
    turn_count: u32,
    metrics: TurnMetrics,
) {
    record_aborted_trajectory(
        config,
        traj_prompt,
        traj_actions,
        pending_nudge,
        start_time,
        metrics,
    )
    .await;
    send_terminal_result(
        tx,
        start_time,
        cost_tracker,
        total_usage,
        turn_count,
        QueryStatus::Aborted,
        None,
        None,
        None,
    )
    .await;
}

/// Record a terminal error trajectory + telemetry row and emit the terminal
/// `Result{Error}` event. Callers that own the `EngineEvent::Error` send do it
/// before calling; failover/ingest already sent it on their Fatal paths.
#[allow(clippy::too_many_arguments)]
pub(super) async fn finalize_error_query(
    config: &QueryLoopConfig,
    traj_prompt: &str,
    traj_actions: &mut Vec<crate::engine::evolution::TrajectoryAction>,
    pending_nudge: Option<crate::engine::telemetry::types::PromiseGuardRecord>,
    tx: &mpsc::Sender<EngineEvent>,
    start_time: std::time::Instant,
    cost_tracker: &CostTracker,
    total_usage: Usage,
    turn_count: u32,
    err: EngineError,
    stop_reason: Option<String>,
    metrics: TurnMetrics,
) {
    record_query_trajectory(
        config,
        traj_prompt,
        std::mem::take(traj_actions),
        crate::engine::evolution::TrajectoryOutcome::Error {
            code: err.code.clone(),
            message: err.message.clone(),
        },
        start_time.elapsed().as_millis() as u64,
        pending_nudge,
        metrics,
    )
    .await;
    send_terminal_result(
        tx,
        start_time,
        cost_tracker,
        total_usage,
        turn_count,
        QueryStatus::Error,
        Some(err),
        None,
        stop_reason,
    )
    .await;
}
