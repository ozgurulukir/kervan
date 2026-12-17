use super::JSONRPC_APP_ERROR;
use kervan_core::ipc::protocol::RequestId;

use super::WriterRef;
use crate::SharedState;

pub(super) async fn scm_wake_add(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    name: String,
    event_pattern: String,
    prompt: String,
    cwd: Option<String>,
    min_interval_secs: Option<u64>,
    dedup_window_secs: Option<u64>,
    quiet_hours: Option<String>,
) {
    let mut conn_guard = writer.lock().await;
    match shared
        .wake_manager
        .add_subscription(
            name,
            event_pattern,
            prompt,
            cwd,
            min_interval_secs,
            dedup_window_secs,
            quiet_hours,
        )
        .await
    {
        Ok(sub) => {
            super::log_send(
                conn_guard
                    .send_response(id, serde_json::json!({ "subscription": sub }))
                    .await,
            );
        }
        Err(e) => {
            super::log_send(conn_guard.send_error(Some(id), JSONRPC_APP_ERROR, e).await);
        }
    }
}

pub(super) async fn scm_wake_remove(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    subscription_id: String,
) {
    let removed = shared
        .wake_manager
        .remove_subscription(&subscription_id)
        .await;
    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_response(id, serde_json::json!({ "removed": removed }))
            .await,
    );
}

pub(super) async fn scm_wake_toggle(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    subscription_id: String,
) {
    let mut conn_guard = writer.lock().await;
    match shared
        .wake_manager
        .toggle_subscription(&subscription_id)
        .await
    {
        Some(enabled) => {
            super::log_send(
                conn_guard
                    .send_response(id, serde_json::json!({ "enabled": enabled }))
                    .await,
            );
        }
        None => {
            super::log_send(
                conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_APP_ERROR,
                        "Subscription not found".to_string(),
                    )
                    .await,
            );
        }
    }
}

pub(super) async fn scm_wake_list(shared: &SharedState, writer: WriterRef<'_>, id: RequestId) {
    let subscriptions = shared.wake_manager.list_subscriptions().await;
    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_response(
                id,
                serde_json::json!({
                    "subscriptions": subscriptions,
                    "count": subscriptions.len()
                }),
            )
            .await,
    );
}

pub(super) async fn scm_wake_status(shared: &SharedState, writer: WriterRef<'_>, id: RequestId) {
    let status = shared.wake_manager.status().await;
    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_response(
                id,
                serde_json::json!({
                    "subscriptions": status.subscriptions,
                    "count": status.subscriptions.len(),
                    "history": status.history,
                    "fired_total": status.fired_total,
                    "skipped_total": status.skipped_total,
                    "wake_slots_available": status.wake_slots_available,
                }),
            )
            .await,
    );
}
