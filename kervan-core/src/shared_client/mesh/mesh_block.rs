// Mesh block / unblock RPC handlers (split from mesh.rs).
use super::*;

pub(crate) async fn scm_mesh_block(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    identifier: String,
) {
    if let Some(srv) = shared.mesh_server() {
        match srv.block_peer(&identifier).await {
            Ok(Some(peer)) => {
                let mut guard = writer.lock().await;
                super::log_send(
                    guard
                        .send_response(id, json!({ "status": "blocked", "peer": peer }))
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
                            format!("Failed to block peer: {e}"),
                        )
                        .await,
                );
                return;
            }
        }
    }

    let (_, peers_path) = get_state_paths(shared);
    match PeerRegistry::load_or_create(&peers_path) {
        Ok(mut reg) => match reg.block_peer(&identifier, None) {
            Ok(Some(peer)) => {
                let mut guard = writer.lock().await;
                super::log_send(
                    guard
                        .send_response(id, json!({ "status": "blocked", "peer": peer }))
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

pub(crate) async fn scm_mesh_unblock(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    identifier: String,
    tier_str: Option<String>,
) {
    let tier = tier_str
        .as_deref()
        .and_then(|s| s.parse::<TrustTier>().ok())
        .unwrap_or(TrustTier::Worker);

    if let Some(srv) = shared.mesh_server() {
        match srv.unblock_peer(&identifier, tier).await {
            Ok(Some(peer)) => {
                let mut guard = writer.lock().await;
                super::log_send(
                    guard
                        .send_response(id, json!({ "status": "unblocked", "peer": peer }))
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
                            format!("Failed to unblock peer: {e}"),
                        )
                        .await,
                );
                return;
            }
        }
    }

    let (_, peers_path) = get_state_paths(shared);
    match PeerRegistry::load_or_create(&peers_path) {
        Ok(mut reg) => match reg.unblock_peer(&identifier, tier) {
            Ok(Some(peer)) => {
                let mut guard = writer.lock().await;
                super::log_send(
                    guard
                        .send_response(id, json!({ "status": "unblocked", "peer": peer }))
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
