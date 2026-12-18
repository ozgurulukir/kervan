// Broadcaster tasks spawned for each shared client (split from mod.rs).
use super::*;

pub(crate) struct Broadcasters {
    pub broadcast_handle: tokio::task::JoinHandle<()>,
    pub cron_broadcast_handle: tokio::task::JoinHandle<()>,
    pub wake_broadcast_handle: tokio::task::JoinHandle<()>,
}

/// Spawn the broadcast forwarders (engine events, cron results, wake results).
pub(crate) fn spawn_result_broadcasters(
    writer: Arc<TokioMutex<IpcWriter>>,
    session: Arc<SharedSession>,
    client_id: u64,
    broadcast_rx: tokio::sync::broadcast::Receiver<(EngineEvent, Option<ClientId>)>,
    shared: &SharedState,
) -> Broadcasters {
    // Spawn background task to forward broadcast events to this client (Task 5.2)
    let broadcast_handle =
        spawn_shared_broadcast(writer.clone(), session.clone(), client_id, broadcast_rx);

    // Dynamic subscription handle for fleet catalog events (Plan 17)

    // Spawn background task to forward cron results to this client.
    // Cron jobs run independently (not tied to any session), so their
    // results are delivered via a separate broadcast channel.
    let conn_for_cron = Arc::clone(&writer);
    let mut cron_rx = shared.cron_manager.subscribe();
    let cron_broadcast_handle = tokio::spawn(async move {
        loop {
            match cron_rx.recv().await {
                Ok(cron_result) => {
                    let mut conn_guard = conn_for_cron.lock().await;
                    let params = serde_json::json!({
                        "job_id": cron_result.job_id,
                        "job_name": cron_result.job_name,
                        "text": cron_result.text,
                        "timestamp": cron_result.timestamp,
                    });
                    if conn_guard
                        .send_notification("cron_result", params)
                        .await
                        .is_err()
                    {
                        break; // Client disconnected
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                    kervan_core::log_lifecycle!(
                        warn,
                        client_id = client_id,
                        "Cron result receiver lagged by {} events",
                        n
                    );
                    continue;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    break;
                }
            }
        }
    });

    // Spawn background task to forward wake results to this client.
    // Wake sessions run independently (not tied to any session), so their
    // results ride a separate broadcast channel, mirroring cron results.
    let conn_for_wake = Arc::clone(&writer);
    let mut wake_rx = shared.wake_manager.subscribe();
    let wake_broadcast_handle = tokio::spawn(async move {
        loop {
            match wake_rx.recv().await {
                Ok(wake_result) => {
                    let mut conn_guard = conn_for_wake.lock().await;
                    let params = serde_json::json!({
                        "subscription_id": wake_result.subscription_id,
                        "subscription_name": wake_result.subscription_name,
                        "event_kind": wake_result.event_kind,
                        "text": wake_result.text,
                        "timestamp": wake_result.timestamp,
                    });
                    if conn_guard
                        .send_notification("wake_result", params)
                        .await
                        .is_err()
                    {
                        break; // Client disconnected
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                    kervan_core::log_lifecycle!(
                        warn,
                        client_id = client_id,
                        "Wake result receiver lagged by {} events",
                        n
                    );
                    continue;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    break;
                }
            }
        }
    });
    Broadcasters {
        broadcast_handle,
        cron_broadcast_handle,
        wake_broadcast_handle,
    }
}
