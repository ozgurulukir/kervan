//! `session.info` — the one place a client can ask about session state.

use std::path::PathBuf;
use std::sync::Arc;

use kervan_core::ipc::protocol::RequestId;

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
    drop(engine);
    let client_count = session.client_count().await;
    let created_at = session.created_at().to_string();
    let last_active = session.last_active().await;
    let model = shared.kervan_config.read().unwrap().model.clone();
    // Sampled LAST, immediately before the reply is built: `engine_read` can park
    // behind a compaction, and a flag taken before that wait describes a moment
    // the client is no longer in. This is the same submitter lock the `-32001`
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
    let _ = conn_guard.send_response(id, result).await;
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
