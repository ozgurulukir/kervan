//! `session.info` — the one place a client can ask about session state.

use super::{JSONRPC_APP_ERROR, JSONRPC_SESSION_MUTATION_BUSY};
use std::path::PathBuf;
use std::sync::Arc;

use kervan_core::ipc::protocol::{RequestId, JSONRPC_INVALID_PARAMS};

use super::WriterRef;
use crate::{SharedSession, SharedState};

pub(super) async fn scm_session_info(
    session: &Arc<SharedSession>,
    shared: &SharedState,
    session_id: &str,
    work_cwd: &PathBuf,
    writer: WriterRef<'_>,
    id: RequestId,
) {
    let engine = session.engine_read().await;
    let msg_count = engine.get_messages().len();
    let model = engine.get_model().to_string();
    drop(engine);
    let client_count = session.client_count().await;
    let created_at = session.created_at().to_string();
    let last_active = session.last_active().await;
    // Sampled LAST, immediately before the reply is built: `engine_read` can park
    // behind a compaction, and a flag taken before that wait describes a moment
    // the client is no longer in. This is the same submitter lock the `JSONRPC_SESSION_BUSY`
    // guard consults, and a reconnecting tab has no other way to learn whether
    // the turn it was watching is still running — a restarted gateway's
    // in-memory turn record knows nothing (#741).
    let turn_busy = session.has_active_submitter().await;
    let threshold = shared.session_registry.stall_threshold_secs();
    let progress = session.peek_progress_for_busy(turn_busy, threshold).await;

    let result = info_payload(
        session_id,
        &work_cwd.to_string_lossy(),
        msg_count,
        client_count,
        &model,
        &created_at,
        &last_active,
        turn_busy,
        progress.turn_started_at.as_deref(),
        progress.last_progress_at.as_deref(),
        progress.turn_stalled,
        progress.current_tool.as_deref(),
        progress.current_tool_elapsed_ms,
        progress.tool_overdue,
    );
    let mut conn_guard = writer.lock().await;
    super::log_send(conn_guard.send_response(id, result).await);
}

/// Switch a session's active model (#925). Targets `target_session_id` when
/// provided, or the caller's session otherwise. Keeps `JSONRPC_SESSION_MUTATION_BUSY` refusal when the
/// target has an in-flight submitter and reports `current_model` honestly.
pub(super) async fn scm_switch_model_for(
    caller: (&Arc<SharedSession>, &str),
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    new_model: String,
    target_session_id: Option<String>,
) {
    switch_model_in_registry(
        caller,
        &shared.session_registry,
        Some(&shared.state_manager),
        writer,
        id,
        new_model,
        target_session_id,
    )
    .await;
}

pub(super) async fn switch_model_in_registry(
    caller: (&Arc<SharedSession>, &str),
    registry: &kervan_core::engine::shared_session::SessionRegistry,
    state_manager: Option<&crate::state::manager::StateManager>,
    writer: WriterRef<'_>,
    id: RequestId,
    new_model: String,
    target_session_id: Option<String>,
) {
    let new_model = new_model.trim().to_string();
    if new_model.is_empty() {
        let mut conn_guard = writer.lock().await;
        super::log_send(
            conn_guard
                .send_error(
                    Some(id),
                    JSONRPC_INVALID_PARAMS,
                    "model must not be empty".into(),
                )
                .await,
        );
        return;
    }
    let (caller_session, caller_session_id) = caller;
    let target_id = target_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let (target, resolved_id): (Arc<SharedSession>, String) = match target_id {
        Some(tid) if tid != caller_session_id => match registry.get(tid).await {
            Some(found) => (found, tid.to_string()),
            None => {
                let mut conn_guard = writer.lock().await;
                // Not-found follows the repo-wide APP_ERROR convention; it must
                // never carry SESSION_BUSY, whose value clients read as proof of
                // a live turn on the submit path (web `isBusyRefusal`).
                super::log_send(
                    conn_guard
                        .send_error(
                            Some(id),
                            JSONRPC_APP_ERROR,
                            format!("session not found: {tid}"),
                        )
                        .await,
                );
                return;
            }
        },
        Some(tid) => (Arc::clone(caller_session), tid.to_string()),
        None => (Arc::clone(caller_session), caller_session_id.to_string()),
    };

    // Fast path avoids waiting behind an active submitter; re-checked under
    // `engine_write()` below so a concurrent `submitMessage` cannot race (#925).
    if target.has_active_submitter().await {
        let current_model = target.try_engine_read().map(|e| e.get_model().to_string());
        send_busy_model_error(writer, id, &resolved_id, &new_model, current_model).await;
        return;
    }

    let mut engine = target.engine_write().await;
    if target.has_active_submitter().await {
        let current_model = engine.get_model().to_string();
        drop(engine);
        send_busy_model_error(writer, id, &resolved_id, &new_model, Some(current_model)).await;
        return;
    }
    engine.update_model(new_model.clone());
    drop(engine);
    let _ = registry.persist_session(&resolved_id).await;
    if resolved_id == caller_session_id {
        if let Some(sm) = state_manager {
            sm.update(|s| {
                s.model = new_model.clone();
            });
        }
    }
    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_response(
                id,
                serde_json::json!({
                    "switched": true,
                    "model": new_model,
                    "session_id": resolved_id,
                }),
            )
            .await,
    );
}

async fn send_busy_model_error(
    writer: WriterRef<'_>,
    id: RequestId,
    resolved_id: &str,
    requested_model: &str,
    current_model: Option<String>,
) {
    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_error_with_data(
                Some(id),
                JSONRPC_SESSION_MUTATION_BUSY,
                format!(
                    "session busy: cannot switch model while a message is being processed{}",
                    current_model
                        .as_deref()
                        .map(|m| format!(" (current_model={m})"))
                        .unwrap_or_default()
                ),
                serde_json::json!({
                    "code": "session_busy",
                    "session_id": resolved_id,
                    "current_model": current_model,
                    "requested_model": requested_model,
                    "deferred": false,
                }),
            )
            .await,
    );
}

/// The reply body. Split out so the wire shape — in particular `turn_busy`,
/// which a reconnecting web tab reconciles its whole busy state against
/// (#741) — is testable without a live daemon.
#[allow(clippy::too_many_arguments)]
fn info_payload(
    session_id: &str,
    cwd: &str,
    message_count: usize,
    client_count: usize,
    model: &str,
    created_at: &str,
    last_active: &str,
    turn_busy: bool,
    turn_started_at: Option<&str>,
    last_progress_at: Option<&str>,
    turn_stalled: bool,
    current_tool: Option<&str>,
    current_tool_elapsed_ms: Option<u64>,
    tool_overdue: bool,
) -> serde_json::Value {
    serde_json::json!({
        "session_id": session_id,
        "cwd": cwd,
        "message_count": message_count,
        "client_count": client_count,
        "model": model,
        "created_at": created_at,
        "last_active": last_active,
        "turn_busy": turn_busy,
        "turn_started_at": turn_started_at,
        "last_progress_at": last_progress_at,
        "turn_stalled": turn_stalled,
        "current_tool": current_tool,
        "current_tool_elapsed_ms": current_tool_elapsed_ms,
        "tool_overdue": tool_overdue,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_the_submitter_lock_as_a_boolean_turn_busy() {
        let busy = info_payload(
            "home",
            "/tmp",
            7,
            2,
            "m",
            "c",
            "l",
            true,
            Some("t0"),
            Some("t1"),
            false,
            Some("Bash"),
            Some(42_000),
            true,
        );
        assert_eq!(busy["turn_busy"], serde_json::json!(true));
        assert_eq!(busy["turn_started_at"], serde_json::json!("t0"));
        assert_eq!(busy["turn_stalled"], serde_json::json!(false));
        assert_eq!(busy["current_tool"], serde_json::json!("Bash"));
        assert_eq!(busy["current_tool_elapsed_ms"], serde_json::json!(42_000));
        assert_eq!(busy["tool_overdue"], serde_json::json!(true));
        let idle = info_payload(
            "home", "/tmp", 7, 2, "m", "c", "l", false, None, None, false, None, None, false,
        );
        assert_eq!(idle["turn_busy"], serde_json::json!(false));
        assert_eq!(idle["message_count"], serde_json::json!(7));
        assert_eq!(idle["client_count"], serde_json::json!(2));
        assert_eq!(idle["session_id"], serde_json::json!("home"));
        assert_eq!(idle["current_tool"], serde_json::Value::Null);
    }
}
