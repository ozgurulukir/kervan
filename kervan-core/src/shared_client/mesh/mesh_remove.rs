// Mesh peer removal / trust-tier RPC handlers (split from mesh.rs).
use super::*;

pub(crate) async fn scm_mesh_remove_peer(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    identifier: String,
) {
    if let Some(srv) = shared.mesh_server() {
        match srv.remove_peer(&identifier).await {
            Ok(Some(peer)) => {
                let mut guard = writer.lock().await;
                super::log_send(
                    guard
                        .send_response(id, json!({ "status": "removed", "peer": peer }))
                        .await,
                );
                return;
            }
            Ok(None) => {}
            Err(e) => {
                let mut guard = writer.lock().await;
                super::log_send(
                    guard
                        .send_error(
                            Some(id),
                            JSONRPC_APP_ERROR,
                            format!("Failed to remove peer: {e}"),
                        )
                        .await,
                );
                return;
            }
        }
    }

    let (_, peers_path) = get_state_paths(shared);
    match PeerRegistry::load_or_create(&peers_path) {
        Ok(mut reg) => {
            if let Some(peer_id) = reg.find_peer_id(&identifier) {
                let removed = reg.get_peer(&peer_id).cloned();
                let _ = reg.unpin_peer(&peer_id);
                let mut guard = writer.lock().await;
                super::log_send(
                    guard
                        .send_response(id, json!({ "status": "removed", "peer": removed }))
                        .await,
                );
            } else {
                let mut guard = writer.lock().await;
                super::log_send(
                    guard
                        .send_error(
                            Some(id),
                            JSONRPC_APP_ERROR,
                            format!("Peer matching '{identifier}' not found in registry"),
                        )
                        .await,
                );
            }
        }
        Err(e) => {
            let mut guard = writer.lock().await;
            super::log_send(
                guard
                    .send_error(
                        Some(id),
                        JSONRPC_APP_ERROR,
                        format!("Peer registry error: {e}"),
                    )
                    .await,
            );
        }
    }
}

pub(crate) async fn scm_mesh_set_tier(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    identifier: String,
    tier_str: String,
) {
    let tier = match tier_str.parse::<TrustTier>() {
        Ok(t) => t,
        Err(e) => {
            let mut guard = writer.lock().await;
            super::log_send(guard.send_error(Some(id), JSONRPC_APP_ERROR, e).await);
            return;
        }
    };

    if let Some(srv) = shared.mesh_server() {
        match srv.set_peer_tier(&identifier, tier).await {
            Ok(Some(peer)) => {
                let mut guard = writer.lock().await;
                super::log_send(
                    guard
                        .send_response(id, json!({ "status": "updated", "peer": peer }))
                        .await,
                );
                return;
            }
            Ok(None) => {}
            Err(e) => {
                let mut guard = writer.lock().await;
                super::log_send(
                    guard
                        .send_error(
                            Some(id),
                            JSONRPC_APP_ERROR,
                            format!("Failed to set tier: {e}"),
                        )
                        .await,
                );
                return;
            }
        }
    }

    let (_, peers_path) = get_state_paths(shared);
    match PeerRegistry::load_or_create(&peers_path) {
        Ok(mut reg) => match reg.set_tier(&identifier, tier) {
            Ok(Some(peer)) => {
                let mut guard = writer.lock().await;
                super::log_send(
                    guard
                        .send_response(id, json!({ "status": "updated", "peer": peer }))
                        .await,
                );
            }
            Ok(None) => {
                let mut guard = writer.lock().await;
                super::log_send(
                    guard
                        .send_error(
                            Some(id),
                            JSONRPC_APP_ERROR,
                            format!("Peer matching '{identifier}' not found in registry"),
                        )
                        .await,
                );
            }
            Err(e) => {
                let mut guard = writer.lock().await;
                super::log_send(
                    guard
                        .send_error(
                            Some(id),
                            JSONRPC_APP_ERROR,
                            format!("Disk write error: {e}"),
                        )
                        .await,
                );
            }
        },
        Err(e) => {
            let mut guard = writer.lock().await;
            super::log_send(
                guard
                    .send_error(
                        Some(id),
                        JSONRPC_APP_ERROR,
                        format!("Peer registry error: {e}"),
                    )
                    .await,
            );
        }
    }
}

// ---- Mailbox oversight RPC (issue #136): read-only views over the local ----
// ---- store-and-forward mailbox. Every leg degrades to an empty shape. ----
