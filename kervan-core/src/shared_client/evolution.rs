//! Evolution RPC handlers split out of `system.rs`: the
//! session-scoped trajectory rating (#1052) and the pending
//! skill-candidate listing (#1053).

use super::{WriterRef, JSONRPC_APP_ERROR};
use crate::SharedState;
use kervan_core::ipc::protocol::RequestId;

pub(super) async fn scm_rate_trajectory(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    rating: String,
    session_id: Option<String>,
    connection_session_id: &str,
) {
    use kervan_core::engine::evolution::TrajectoryRating;
    let parsed = match rating.to_ascii_lowercase().as_str() {
        "good" => TrajectoryRating::Good,
        "bad" => TrajectoryRating::Bad,
        "neutral" => TrajectoryRating::Neutral,
        other => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_APP_ERROR,
                        format!("invalid rating '{}': expected good, bad, or neutral", other),
                    )
                    .await,
            );
            return;
        }
    };
    // Scope (#1052): an explicit session_id wins; otherwise the
    // connection's daemon session scopes the rating (gateways share one
    // connection per surface, so this is what stops a gateway /rate
    // from stamping a CLI turn). No session anywhere = unscoped legacy.
    let effective_session_id = session_id.filter(|s| !s.is_empty()).or_else(|| {
        if connection_session_id.is_empty() {
            None
        } else {
            Some(connection_session_id.to_string())
        }
    });
    // Rate before locking the writer: the rewrite runs on a blocking
    // task and must not stall other responses on this connection.
    let outcome = shared
        .evolution_engine
        .rate_last_trajectory(effective_session_id.as_deref(), parsed)
        .await;
    // Name the candidate this trajectory produced, if any (#1053):
    // candidates record their source trajectory id at extraction.
    let (candidate_name, pending_candidates) = match &outcome {
        Ok(rated) => {
            let pending = shared.evolution_engine.list_candidates().await;
            let name = pending
                .iter()
                .find(|c| c.source_trajectory_id == rated.id)
                .map(|c| c.name.clone());
            (name, pending.len())
        }
        Err(_) => (None, 0),
    };
    let mut conn_guard = writer.lock().await;
    match outcome {
        Ok(rated) => {
            super::log_send(
                conn_guard
                    .send_response(
                        id,
                        serde_json::json!({
                            "success": true,
                            "message": format!(
                                "rating recorded for trajectory {} at {}",
                                rated.id, rated.timestamp
                            ),
                            "trajectory_id": rated.id,
                            "timestamp": rated.timestamp,
                            "session_id": rated.session_id,
                            "candidate_name": candidate_name,
                            "pending_candidates": pending_candidates,
                        }),
                    )
                    .await,
            );
        }
        Err(e) => {
            super::log_send(
                conn_guard
                    .send_error(Some(id), JSONRPC_APP_ERROR, e.to_string())
                    .await,
            );
        }
    }
}

/// `evolution.candidates` (#1053): pending skill candidates, newest
/// first, each joined with its source trajectory's rating. Bounded:
/// default 20, hard cap at the 200-file store cap.
pub(super) async fn scm_evolution_candidates(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    limit: Option<u32>,
) {
    let limit = limit.map(|l| l as usize).unwrap_or(20).min(200);
    let (candidates, total) = shared
        .evolution_engine
        .list_candidate_summaries(limit)
        .await;
    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_response(
                id,
                serde_json::json!({
                    "success": true,
                    "candidates": serde_json::to_value(&candidates)
                        .unwrap_or_else(|_| serde_json::json!([])),
                    "total": total,
                }),
            )
            .await,
    );
}
