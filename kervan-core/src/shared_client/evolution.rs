//! Evolution RPC handlers split out of `system.rs` (#1052): the
//! session-scoped trajectory rating.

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
            let _ = conn_guard
                .send_error(
                    Some(id),
                    JSONRPC_APP_ERROR,
                    format!("invalid rating '{}': expected good, bad, or neutral", other),
                )
                .await;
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
    let mut conn_guard = writer.lock().await;
    match outcome {
        Ok(rated) => {
            let _ = conn_guard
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
                    }),
                )
                .await;
        }
        Err(e) => {
            let _ = conn_guard
                .send_error(Some(id), JSONRPC_APP_ERROR, e.to_string())
                .await;
        }
    }
}
