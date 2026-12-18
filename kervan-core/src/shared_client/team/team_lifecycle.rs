// Team pause / resume / inject / subscribe RPC handlers (split from team.rs).
use super::*;

pub(crate) async fn scm_team_pause(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    team_id: String,
) {
    match shared.team_executor.get_active(&team_id).await {
        Some(handle) => {
            handle.checkpoint_gate.request_pause();
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_response(
                        id,
                        serde_json::json!({
                            "team_id": team_id,
                            "paused": true,
                            "message": "Pause requested for next checkpoint"
                        }),
                    )
                    .await,
            );
        }
        None => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_APP_ERROR,
                        format!("Team {} is not actively running", team_id),
                    )
                    .await,
            );
        }
    }
}

pub(crate) async fn scm_team_resume(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    team_id: String,
    injected_state: Option<std::collections::HashMap<String, serde_json::Value>>,
) {
    match shared.team_executor.get_active(&team_id).await {
        Some(handle) => {
            if let Some(state) = injected_state {
                handle.checkpoint_gate.inject_states(state).await;
            }
            handle.checkpoint_gate.resume();
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_response(
                        id,
                        serde_json::json!({
                            "team_id": team_id,
                            "resumed": true,
                            "message": "Team resumed"
                        }),
                    )
                    .await,
            );
        }
        None => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_APP_ERROR,
                        format!("Team {} is not actively running", team_id),
                    )
                    .await,
            );
        }
    }
}

pub(crate) async fn scm_team_inject_state(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    team_id: String,
    state: std::collections::HashMap<String, serde_json::Value>,
) {
    match shared.team_executor.get_active(&team_id).await {
        Some(handle) => {
            handle.checkpoint_gate.inject_states(state).await;
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_response(
                        id,
                        serde_json::json!({
                            "team_id": team_id,
                            "injected": true,
                            "message": "State injected"
                        }),
                    )
                    .await,
            );
        }
        None => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_APP_ERROR,
                        format!("Team {} is not actively running", team_id),
                    )
                    .await,
            );
        }
    }
}

pub(crate) async fn scm_team_subscribe(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    team_id: String,
) {
    match shared.team_executor.subscribe(&team_id).await {
        Some(mut rx) => {
            let task_writer = writer.clone();
            tokio::spawn(async move {
                while let Ok(event) = rx.recv().await {
                    let mut conn_guard = task_writer.lock().await;
                    let _ =
                        kervan_core::ipc::events::send_team_event(&mut conn_guard, &event).await;
                }
            });

            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_response(
                        id,
                        serde_json::json!({
                            "team_id": team_id,
                            "subscribed": true,
                            "message": "Subscribed to team events"
                        }),
                    )
                    .await,
            );
        }
        None => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_APP_ERROR,
                        format!("Team {} is not actively running", team_id),
                    )
                    .await,
            );
        }
    }
}
