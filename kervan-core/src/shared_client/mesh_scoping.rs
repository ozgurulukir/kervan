// Peer scoping & consent-gate RPC handlers (#918).

use super::JSONRPC_APP_ERROR;
use kervan_core::ipc::protocol::RequestId;
use kervan_core::ipc::router::ClientMethod;
use kervan_core::mesh::{
    normalize_allowed_projects, refresh_registry, MeshPeer, PeerRegistry, TrustTier,
};
use serde_json::json;

use super::mesh::{
    get_state_paths, scm_mesh_block, scm_mesh_pair, scm_mesh_peers, scm_mesh_pending,
    scm_mesh_reject_consent, scm_mesh_remove_peer, scm_mesh_scan, scm_mesh_set_tier,
    scm_mesh_status, scm_mesh_unblock,
};
use super::WriterRef;
use crate::SharedState;

pub(super) async fn dispatch_mesh_rpc(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    method: ClientMethod,
) {
    match method {
        ClientMethod::MeshStatus => scm_mesh_status(shared, writer, id).await,
        ClientMethod::MeshPeers { filter, tier } => {
            scm_mesh_peers(shared, writer, id, filter, tier).await;
        }
        ClientMethod::MeshPending => scm_mesh_pending(shared, writer, id).await,
        ClientMethod::MeshScan { probe, timeout_ms } => {
            scm_mesh_scan(shared, writer, id, probe, timeout_ms).await;
        }
        ClientMethod::MeshPair { endpoint } => scm_mesh_pair(shared, writer, id, endpoint).await,
        ClientMethod::MeshApproveConsent {
            node_id,
            tier,
            projects,
        } => scm_mesh_approve_consent(shared, writer, id, node_id, tier, projects).await,
        ClientMethod::MeshRejectConsent { node_id } => {
            scm_mesh_reject_consent(shared, writer, id, node_id).await;
        }
        ClientMethod::MeshBlock { identifier } => {
            scm_mesh_block(shared, writer, id, identifier).await
        }
        ClientMethod::MeshUnblock { identifier, tier } => {
            scm_mesh_unblock(shared, writer, id, identifier, tier).await;
        }
        ClientMethod::MeshRemovePeer { identifier } => {
            scm_mesh_remove_peer(shared, writer, id, identifier).await;
        }
        ClientMethod::MeshSetTier { identifier, tier } => {
            scm_mesh_set_tier(shared, writer, id, identifier, tier).await;
        }
        ClientMethod::MeshSetProjects {
            identifier,
            projects,
        } => scm_mesh_set_projects(shared, writer, id, identifier, projects).await,
        _ => unreachable!("non-mesh ClientMethod routed to dispatch_mesh_rpc"),
    }
}

pub(super) async fn scm_mesh_approve_consent(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    node_id: String,
    tier_str: Option<String>,
    projects: Option<Vec<String>>,
) {
    let tier = match tier_str.as_deref() {
        Some(raw) => match raw.parse::<TrustTier>() {
            Ok(t) => t,
            Err(e) => {
                let mut guard = writer.lock().await;
                super::log_send(guard.send_error(Some(id), JSONRPC_APP_ERROR, e).await);
                return;
            }
        },
        None => TrustTier::Worker,
    };
    let normalized_projects = projects.map(normalize_allowed_projects);

    if let Some(srv) = shared.mesh_server() {
        let router = srv.state.stream_router.read().await.clone();
        if let Some(router) = router {
            match router.decide_tool_consent(&node_id, true).await {
                Ok(Some(req)) => {
                    let mut guard = writer.lock().await;
                    super::log_send(
                        guard
                            .send_response(id, json!({ "status": "approved", "tool_consent": req }))
                            .await,
                    );
                    return;
                }
                Err(msg) => {
                    let mut guard = writer.lock().await;
                    super::log_send(guard.send_error(Some(id), JSONRPC_APP_ERROR, msg).await);
                    return;
                }
                Ok(None) => {}
            }
        }
    }

    if let Some(srv) = shared.mesh_server() {
        match srv
            .approve_consent_flexible_with_projects(&node_id, tier, normalized_projects.clone())
            .await
        {
            Ok(peer) => {
                if let Some(disc) = shared.mesh_discovery() {
                    disc.reevaluate_discovered().await;
                }
                let mut guard = writer.lock().await;
                super::log_send(
                    guard
                        .send_response(id, json!({ "status": "approved", "peer": peer }))
                        .await,
                );
                return;
            }
            Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => {
                let mut guard = writer.lock().await;
                super::log_send(
                    guard
                        .send_error(Some(id), JSONRPC_APP_ERROR, e.to_string())
                        .await,
                );
                return;
            }
            Err(_) => {}
        }
    }

    let (_, peers_path) = get_state_paths(shared);
    let approved = if let Some(srv) = shared.mesh_server() {
        refresh_registry(&srv.state.registry).await;
        let mut reg = srv.state.registry.write().await;
        pin_with_tier(&mut reg, &node_id, tier, normalized_projects.as_deref())
    } else {
        match PeerRegistry::load_or_create(&peers_path) {
            Ok(mut reg) => pin_with_tier(&mut reg, &node_id, tier, normalized_projects.as_deref()),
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
                return;
            }
        }
    };

    if let Some(peer) = approved {
        if let Some(disc) = shared.mesh_discovery() {
            disc.reevaluate_discovered().await;
        }
        let mut guard = writer.lock().await;
        super::log_send(
            guard
                .send_response(id, json!({ "status": "approved", "peer": peer }))
                .await,
        );
    } else {
        let mut guard = writer.lock().await;
        super::log_send(
            guard
                .send_error(
                    Some(id),
                    JSONRPC_APP_ERROR,
                    format!("Peer or pending consent matching '{node_id}' not found"),
                )
                .await,
        );
    }
}

fn pin_with_tier(
    reg: &mut PeerRegistry,
    node_id: &str,
    tier: TrustTier,
    projects: Option<&[String]>,
) -> Option<MeshPeer> {
    if let Some(mut peer) = reg.find_peer(node_id).cloned() {
        peer.trust_tier = tier;
        if let Some(projs) = projects {
            peer.allowed_projects = projs.to_vec();
        }
        let _ = reg.pin_peer(peer.clone());
        Some(peer)
    } else {
        None
    }
}

pub(super) async fn scm_mesh_set_projects(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    identifier: String,
    projects: Vec<String>,
) {
    let normalized = normalize_allowed_projects(projects);
    if let Some(srv) = shared.mesh_server() {
        match srv.set_peer_projects(&identifier, normalized.clone()).await {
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
                            format!("Failed to set projects: {e}"),
                        )
                        .await,
                );
                return;
            }
        }
    }

    let (_, peers_path) = get_state_paths(shared);
    match PeerRegistry::load_or_create(&peers_path) {
        Ok(mut reg) => match reg.set_projects(&identifier, normalized) {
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
