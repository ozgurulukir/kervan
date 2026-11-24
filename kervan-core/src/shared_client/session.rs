use kervan_core::engine::shared_session::ClearConversationError;
use kervan_core::ipc::protocol::JSONRPC_INVALID_REQUEST;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use kervan_core::engine::query_engine::{EngineEvent, ThinkingConfig};
use kervan_core::ipc::events::send_engine_event_owned;
use kervan_core::ipc::protocol::RequestId;
use kervan_core::permissions::gate::PermissionDecision;

use super::{ScmFlow, WriterRef};
use crate::{
    render_loop_header, update_loop_header, ClientId, SharedSession, SharedState, SubmitterGuard,
};

pub(super) async fn scm_submit_message(
    session: &Arc<SharedSession>,
    writer: WriterRef<'_>,
    shared: &SharedState,
    client_id: ClientId,
    session_id: &str,
    id: RequestId,
    prompt: serde_json::Value,
    attachments: Option<Vec<serde_json::Value>>,
) -> ScmFlow {
    if !session.try_acquire_submitter(client_id).await {
        let mut conn_guard = writer.lock().await;
        let _ = conn_guard
            .send_error(
                Some(id),
                -32001,
                "session busy: another client is currently submitting a message".into(),
            )
            .await;
        return ScmFlow::Continue;
    }
    session.touch_active().await;

    let prompt_str = match prompt.as_str() {
        Some(s) => s.to_string(),
        None => serde_json::to_string(&prompt).unwrap_or_default(),
    };

    // The drain runs in its own task so this
    // connection's serial loop keeps serving requests
    // while the turn streams — previously every request
    // on this connection (including abort and
    // permission responses) waited for the turn to end.
    let task_shared = shared.clone();
    let task_session = session.clone();
    let task_writer = writer.clone();
    let task_session_id = session_id.to_string();
    let task_client_id = client_id;
    tokio::spawn(async move {
        let rx = {
            let mut engine = task_session.engine_write().await;
            engine
                .submit_message_with_attachments(prompt_str, attachments)
                .await
        };
        drain_submit_events(
            rx,
            task_shared.model_budget.clone(),
            task_shared.session_registry.clone(),
            task_session,
            task_writer,
            task_session_id,
            task_client_id,
            id,
        )
        .await;
    });
    ScmFlow::Continue
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn drain_submit_events(
    mut rx: tokio::sync::mpsc::Receiver<EngineEvent>,
    model_budget: Arc<std::sync::Mutex<kervan_core::engine::model_router::budget::BudgetManager>>,
    session_registry: Arc<kervan_core::engine::shared_session::SessionRegistry>,
    task_session: Arc<SharedSession>,
    task_writer: Arc<tokio::sync::Mutex<kervan_core::ipc::server::IpcWriter>>,
    task_session_id: String,
    task_client_id: ClientId,
    id: RequestId,
) {
    // Declared first so it drops last: releases submitter even if drain panics.
    let mut submitter_guard = SubmitterGuard {
        session: task_session.clone(),
        client_id: task_client_id,
        armed: true,
    };
    let mut disconnected = false;
    let mut turn_finished = false;
    let mut terminal_error: Option<(String, String)> = None;
    while let Some(event) = rx.recv().await {
        match &event {
            EngineEvent::TurnStart {
                turn_id,
                agent_label,
                ..
            } => render_loop_header(*turn_id, agent_label.as_deref()),
            EngineEvent::TurnEnd {
                turn_id,
                tool_count,
                duration_ms,
                ..
            } => update_loop_header(*turn_id, *tool_count, *duration_ms),
            _ => {}
        }

        let terminal_event = matches!(&event, EngineEvent::Result(_) | EngineEvent::Error(_));
        if terminal_event {
            task_session.arm_terminal_handoff(task_client_id).await;
        }
        terminal_error = match &event {
            EngineEvent::Error(err) => Some((err.code.clone(), err.message.clone())),
            EngineEvent::Result(result) => result
                .error
                .as_ref()
                .map(|e| (e.code.clone(), e.message.clone())),
            _ => None,
        };
        // Record realized spend into daemon-wide budget tracker (#639).
        if let EngineEvent::Result(result) = &event {
            if result.total_cost_usd > 0.0 {
                let mut budget = model_budget.lock().unwrap_or_else(|e| e.into_inner());
                budget.record_cost(result.total_cost_usd);
            }
        }
        task_session.broadcast_as(event.clone(), Some(task_client_id));

        {
            let mut conn_guard = task_writer.lock().await;
            if send_engine_event_owned(&mut conn_guard, &event, Some(task_client_id))
                .await
                .is_err()
            {
                disconnected = true;
                turn_finished = terminal_event;
                break;
            }
        }

        if terminal_event {
            turn_finished = true;
            break;
        }
    }

    // Always sync and persist partial or completed turns, even on client
    // disconnect (#666). The producer's message buffer is awaited with no engine
    // lock held (§3D): the detached query loop holds it for the whole turn, so
    // waiting under the write guard stalled every abort and history reader
    // (#676) for the length of an orphaned turn.
    task_session.sync_turn_messages().await;
    if let Err(e) = session_registry.persist_session(&task_session_id).await {
        eprintln!(
            "[daemon] session {} persistence warning: {}",
            task_session_id, e
        );
    }

    // Release submitter AFTER the loop ends to prevent broadcast re-delivery.
    task_session.release_submitter(task_client_id).await;
    submitter_guard.armed = false;

    if disconnected {
        return;
    }

    if !turn_finished && terminal_error.is_none() {
        terminal_error = Some((
            "STREAM_CLOSED".to_string(),
            "Turn stream closed without a terminal event".to_string(),
        ));
    }

    let mut conn_guard = task_writer.lock().await;
    match terminal_error {
        Some((code, message)) => {
            let _ = conn_guard
                .send_response(
                    id,
                    serde_json::json!({
                        "status": "error",
                        "error": {"code": code, "message": message}
                    }),
                )
                .await;
        }
        None => {
            let _ = conn_guard
                .send_response(id, serde_json::json!({"status": "complete"}))
                .await;
        }
    }
}

pub(super) async fn scm_abort(session: &Arc<SharedSession>, writer: WriterRef<'_>, id: RequestId) {
    let engine = session.engine_read().await;
    engine.abort();
    let mut conn_guard = writer.lock().await;
    let _ = conn_guard.send_response(id, serde_json::json!("ok")).await;
}

pub(super) async fn scm_shutdown(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
) -> ScmFlow {
    let mut conn_guard = writer.lock().await;
    let _ = conn_guard.send_response(id, serde_json::json!("ok")).await;
    // Shutdown terminates the daemon for all clients. The graceful work
    // (persist_all + MCP teardown) runs in main.rs after the accept loop
    // breaks on this flag — see `startup::graceful_stop` (issue #419).
    eprintln!("Shutdown requested — setting should_exit flag");
    shared.should_exit.store(true, Ordering::Relaxed);
    ScmFlow::Break
}

pub(super) async fn scm_update_settings(
    session: &Arc<SharedSession>,
    writer: WriterRef<'_>,
    id: RequestId,
    settings: serde_json::Value,
) {
    if let Some(thinking) = settings.get("thinking") {
        if let Some(mode) = thinking.get("mode").and_then(|v| v.as_str()) {
            let mut engine = session.engine_write().await;
            match mode {
                "enabled" => {
                    let budget = thinking
                        .get("budget_tokens")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(10240) as u32;
                    engine.update_thinking_config(ThinkingConfig::Enabled {
                        budget_tokens: budget,
                    });
                }
                "adaptive" => {
                    engine.update_thinking_config(ThinkingConfig::Adaptive);
                }
                _ => {
                    engine.update_thinking_config(ThinkingConfig::Disabled);
                }
            }
        }
    }
    let mut conn_guard = writer.lock().await;
    let _ = conn_guard.send_response(id, serde_json::json!("ok")).await;
}

pub(super) async fn scm_permission_response(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    session_id: &str,
    tool_use_id: String,
    decision: String,
    rule: Option<String>,
) {
    // Wire rule is ignored; executor derives allow-always rule server-side (#442).
    let _ = rule;
    let perm_decision = match decision.as_str() {
        "allow" => PermissionDecision::Allow,
        "allow_always" => PermissionDecision::AllowAlways { rule: None },
        _ => PermissionDecision::Deny,
    };
    // Only the session that raised the prompt may answer it.
    let delivered = shared
        .permission_gate
        .respond(session_id, &tool_use_id, perm_decision);
    let mut conn_guard = writer.lock().await;
    let _ = conn_guard
        .send_response(id, serde_json::json!({"delivered": delivered}))
        .await;
}

pub(super) async fn scm_initialize(writer: WriterRef<'_>, id: RequestId) {
    let mut conn_guard = writer.lock().await;
    let _ = conn_guard
        .send_error(
            Some(id),
            JSONRPC_INVALID_REQUEST,
            "Already initialized".into(),
        )
        .await;
}

pub(super) async fn scm_compact(
    session: &Arc<SharedSession>,
    writer: WriterRef<'_>,
    id: RequestId,
) -> ScmFlow {
    if session.has_active_submitter().await {
        let mut conn_guard = writer.lock().await;
        let _ = conn_guard
            .send_error(
                Some(id),
                -32002,
                "session busy: cannot compact while a message is being processed".into(),
            )
            .await;
        return ScmFlow::Continue;
    }
    let mut engine = session.engine_write().await;
    match engine.compact().await {
        Ok(result) => {
            let mut conn_guard = writer.lock().await;
            let _ = conn_guard
                .send_response(
                    id,
                    serde_json::json!({
                        "tokens_saved": result.tokens_saved,
                        "summary_tokens": result.summary_tokens,
                        "tokens_before": result.tokens_before,
                        "tokens_after": result.tokens_after,
                    }),
                )
                .await;
        }
        Err(e) => {
            let mut conn_guard = writer.lock().await;
            let _ = conn_guard.send_error(Some(id), -32000, e.message).await;
        }
    }
    ScmFlow::Continue
}

/// Empty the session's conversation in memory and on disk (fresh start).
/// Long-term memory is kept. Rejected while a turn is in flight.
pub(super) async fn scm_clear_session(
    shared: &SharedState,
    session: &Arc<SharedSession>,
    session_id: &str,
    writer: WriterRef<'_>,
    id: RequestId,
) {
    if session.has_active_submitter().await {
        let mut conn_guard = writer.lock().await;
        let _ = conn_guard
            .send_error(
                Some(id),
                -32002,
                "session busy: cannot clear while a message is being processed".into(),
            )
            .await;
        return;
    }
    match shared.session_registry.clear_conversation(session_id).await {
        Ok(removed) => {
            let mut conn_guard = writer.lock().await;
            let _ = conn_guard
                .send_response(
                    id,
                    serde_json::json!({
                        "cleared": true,
                        "messages_removed": removed,
                    }),
                )
                .await;
        }
        // The pre-check above is only a fast path: the registry layer
        // re-checks under the engine write lock (#424), so a submitter
        // acquired in between still maps to the session-busy error.
        Err(ClearConversationError::SessionBusy) => {
            let mut conn_guard = writer.lock().await;
            let _ = conn_guard
                .send_error(
                    Some(id),
                    -32002,
                    "session busy: cannot clear while a message is being processed".into(),
                )
                .await;
        }
        Err(other) => {
            let mut conn_guard = writer.lock().await;
            let _ = conn_guard
                .send_error(Some(id), -32000, other.to_string())
                .await;
        }
    }
}

pub(super) async fn scm_switch_model(
    session: &Arc<SharedSession>,
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    new_model: String,
) -> ScmFlow {
    if session.has_active_submitter().await {
        let mut conn_guard = writer.lock().await;
        let _ = conn_guard
            .send_error(
                Some(id),
                -32002,
                "session busy: cannot switch model while a message is being processed".into(),
            )
            .await;
        return ScmFlow::Continue;
    }
    let mut engine = session.engine_write().await;
    engine.update_model(new_model.clone());
    shared.state_manager.update(|s| {
        s.model = new_model.clone();
    });
    let mut conn_guard = writer.lock().await;
    let _ = conn_guard
        .send_response(id, serde_json::json!({"model": new_model}))
        .await;
    ScmFlow::Continue
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
