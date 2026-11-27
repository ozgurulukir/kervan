// Mesh IPC request handlers (Plan 23A)

use kervan_core::ipc::protocol::RequestId;
use kervan_core::mesh::{
    refresh_registry, HandshakeOutcome, MeshClient, MeshPeer, MeshStatus, NodeIdentity,
    PeerRegistry, TrustTier,
};
use serde_json::json;
use std::sync::Arc;
use tokio::sync::RwLock;

use super::WriterRef;
use crate::SharedState;

fn get_state_paths(shared: &SharedState) -> (std::path::PathBuf, std::path::PathBuf) {
    let cfg = shared.config().mesh;
    let state_dir = kervan_core::mesh::resolve_mesh_state_dir(Some(&cfg));
    kervan_core::mesh::mesh_state_paths(&state_dir)
}

pub(super) async fn scm_mesh_status(shared: &SharedState, writer: WriterRef<'_>, id: RequestId) {
    let cfg = shared.config().mesh;
    let (id_path, peers_path) = get_state_paths(shared);

    let identity = NodeIdentity::load_or_create(&id_path, cfg.node_alias.clone()).ok();
    let peers = PeerRegistry::load_or_create(&peers_path).ok();

    if let Some(ref srv) = shared.mesh_server {
        refresh_registry(&srv.state.registry).await;
    }

    let (node_id, node_urn, alias) = if let Some(ref srv) = shared.mesh_server {
        (
            srv.state.identity.node_id.clone(),
            srv.state.identity.node_urn.clone(),
            srv.state.identity.alias.clone(),
        )
    } else {
        match identity {
            Some(ref id) => (id.node_id.clone(), id.node_urn.clone(), id.alias.clone()),
            None => (
                "".to_string(),
                "".to_string(),
                cfg.node_alias
                    .unwrap_or_else(|| "uninitialized".to_string()),
            ),
        }
    };

    let pinned_peer_count = if let Some(ref srv) = shared.mesh_server {
        srv.state.registry.read().await.list_peers().len()
    } else {
        peers.map(|p| p.list_peers().len()).unwrap_or(0)
    };

    let (active_peer_count, pending_consent_count) = if let Some(ref srv) = shared.mesh_server {
        let active = srv.list_active_peers().await.len();
        let pending = srv.list_pending().await.len();
        (active, pending)
    } else {
        (0, 0)
    };

    let (discovery_enabled, discovered_peer_count) = if let Some(ref disc) = shared.mesh_discovery {
        (cfg.discovery_enabled, disc.list_discovered().await.len())
    } else {
        (cfg.discovery_enabled, 0)
    };

    let (bridge_active, bridge_fwd, bridge_recv) = if let Some(ref bridge) = shared.mesh_bridge {
        let (active, fwd, recv) = bridge.stats().await;
        (active, fwd as u64, recv as u64)
    } else {
        (0, 0, 0)
    };

    // Elevated inbound executions awaiting operator consent (#636), read
    // through the router's consent gate when the daemon runs one.
    let pending_tool_consents = if let Some(ref srv) = shared.mesh_server {
        let router = srv.state.stream_router.read().await.clone();
        match router {
            Some(router) => match router.consent_gate().await {
                Some(gate) => gate.list_pending().await,
                None => Vec::new(),
            },
            None => Vec::new(),
        }
    } else {
        Vec::new()
    };

    let status = MeshStatus {
        enabled: cfg.enabled,
        node_id,
        node_urn,
        alias,
        bind_addr: cfg.bind_addr,
        listen_port: cfg.listen_port,
        active_peer_count,
        pending_consent_count,
        pinned_peer_count,
        discovery_enabled,
        discovered_peer_count,
        bridge_active_peer_count: bridge_active,
        bridge_forwarded_event_count: bridge_fwd,
        bridge_received_event_count: bridge_recv,
        pending_tool_consents,
    };

    let mut guard = writer.lock().await;
    let _ = guard.send_response(id, json!(status)).await;
}

pub(super) async fn scm_mesh_peers(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    filter: Option<String>,
    tier: Option<String>,
) {
    let peers = if let Some(ref srv) = shared.mesh_server {
        refresh_registry(&srv.state.registry).await;
        let reg = srv.state.registry.read().await;
        let mut list = match filter.as_deref() {
            Some("approved") => reg.list_approved(),
            Some("blocked") => reg.list_blocked(),
            _ => reg.list_peers(),
        };
        if let Some(ref t_str) = tier {
            if let Ok(target_tier) = t_str.parse::<TrustTier>() {
                list.retain(|p| p.trust_tier == target_tier);
            }
        }
        list
    } else {
        let (_, peers_path) = get_state_paths(shared);
        match PeerRegistry::load_or_create(&peers_path) {
            Ok(reg) => {
                let mut list = match filter.as_deref() {
                    Some("approved") => reg.list_approved(),
                    Some("blocked") => reg.list_blocked(),
                    _ => reg.list_peers(),
                };
                if let Some(ref t_str) = tier {
                    if let Ok(target_tier) = t_str.parse::<TrustTier>() {
                        list.retain(|p| p.trust_tier == target_tier);
                    }
                }
                list
            }
            Err(_) => Vec::new(),
        }
    };

    let mut guard = writer.lock().await;
    let _ = guard.send_response(id, json!({ "peers": peers })).await;
}

pub(super) async fn scm_mesh_pending(shared: &SharedState, writer: WriterRef<'_>, id: RequestId) {
    let pending = if let Some(ref srv) = shared.mesh_server {
        srv.list_pending().await
    } else {
        Vec::new()
    };

    let mut guard = writer.lock().await;
    let _ = guard.send_response(id, json!({ "pending": pending })).await;
}

pub(super) async fn scm_mesh_scan(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    probe: Option<bool>,
    timeout_ms: Option<u64>,
) {
    let should_probe = probe.unwrap_or(true);
    let discovered = if let Some(ref disc) = shared.mesh_discovery {
        disc.scan_with_probe(should_probe, timeout_ms).await
    } else {
        Vec::new()
    };

    let mut guard = writer.lock().await;
    let _ = guard
        .send_response(id, json!({ "discovered": discovered }))
        .await;
}

pub(super) async fn scm_mesh_pair(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    endpoint: String,
) {
    let (id_path, peers_path) = get_state_paths(shared);

    let (identity, registry) = if let Some(ref srv) = shared.mesh_server {
        (srv.state.identity.clone(), srv.state.registry.clone())
    } else {
        let cfg = shared.config().mesh;
        let identity = match NodeIdentity::load_or_create(&id_path, cfg.node_alias) {
            Ok(id) => id,
            Err(e) => {
                let mut guard = writer.lock().await;
                let _ = guard
                    .send_error(Some(id), -32000, format!("Identity error: {e}"))
                    .await;
                return;
            }
        };

        let registry = match PeerRegistry::load_or_create(&peers_path) {
            Ok(reg) => Arc::new(RwLock::new(reg)),
            Err(e) => {
                let mut guard = writer.lock().await;
                let _ = guard
                    .send_error(Some(id), -32000, format!("Peer registry error: {e}"))
                    .await;
                return;
            }
        };
        (identity, registry)
    };

    match MeshClient::connect_stream(&endpoint, &identity, registry.clone()).await {
        Ok((outcome, stream_opt)) => {
            let mut guard = writer.lock().await;
            match outcome {
                HandshakeOutcome::Established(session) => {
                    let peer_meta = session.remote_peer.clone();
                    let session_arc = Arc::new(session);
                    if let Some(stream) = stream_opt {
                        if let Some(ref router) = shared.mesh_router {
                            router
                                .attach(
                                    peer_meta.node_id.clone(),
                                    session_arc,
                                    stream,
                                    kervan_core::mesh::MeshSubscriptionFilter::all(),
                                )
                                .await;
                        }
                    }
                    let _ = guard
                        .send_response(
                            id,
                            json!({
                                "status": "established",
                                "peer": peer_meta,
                            }),
                        )
                        .await;
                }
                HandshakeOutcome::Quarantined {
                    candidate_peer,
                    sas_code,
                    ..
                } => {
                    let _ = guard
                        .send_response(
                            id,
                            json!({
                                "status": "pending_consent",
                                "candidate_peer": candidate_peer,
                                "sas_code": sas_code,
                            }),
                        )
                        .await;
                }
            }
        }
        Err(e) => {
            let mut guard = writer.lock().await;
            let _ = guard
                .send_error(Some(id), -32000, format!("Pairing connection failed: {e}"))
                .await;
        }
    }
}

pub(super) async fn scm_mesh_approve_consent(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    node_id: String,
    tier_str: Option<String>,
) {
    let tier = tier_str
        .as_deref()
        .and_then(|s| s.parse::<TrustTier>().ok())
        .unwrap_or(TrustTier::Worker);

    // Tool-consent requests (#636) resolve first: an elevated inbound
    // execution waiting on the cross-node Consent Gate is decided by exact
    // request id or by an unambiguous node identifier.
    if let Some(ref srv) = shared.mesh_server {
        let router = srv.state.stream_router.read().await.clone();
        if let Some(router) = router {
            match router.decide_tool_consent(&node_id, true).await {
                Ok(Some(req)) => {
                    let mut guard = writer.lock().await;
                    let _ = guard
                        .send_response(id, json!({ "status": "approved", "tool_consent": req }))
                        .await;
                    return;
                }
                Err(msg) => {
                    let mut guard = writer.lock().await;
                    let _ = guard.send_error(Some(id), -32000, msg).await;
                    return;
                }
                Ok(None) => {}
            }
        }
    }

    if let Some(ref srv) = shared.mesh_server {
        match srv.approve_consent_flexible(&node_id, tier).await {
            Ok(peer) => {
                let mut guard = writer.lock().await;
                let _ = guard
                    .send_response(id, json!({ "status": "approved", "peer": peer }))
                    .await;
                return;
            }
            Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => {
                // Ambiguous consent-gate identifier: refuse explicitly instead
                // of silently falling through to a registry lookup (issue #412).
                let mut guard = writer.lock().await;
                let _ = guard.send_error(Some(id), -32000, e.to_string()).await;
                return;
            }
            Err(_) => {
                // Fall through to file-based update if not in pending memory
            }
        }
    }

    let (_, peers_path) = get_state_paths(shared);

    // Update the authoritative registry: daemon-held when running, on-disk otherwise.
    let approved = if let Some(ref srv) = shared.mesh_server {
        refresh_registry(&srv.state.registry).await;
        let mut reg = srv.state.registry.write().await;
        pin_with_tier(&mut reg, &node_id, tier)
    } else {
        match PeerRegistry::load_or_create(&peers_path) {
            Ok(mut reg) => pin_with_tier(&mut reg, &node_id, tier),
            Err(e) => {
                let mut guard = writer.lock().await;
                let _ = guard
                    .send_error(Some(id), -32000, format!("Peer registry error: {e}"))
                    .await;
                return;
            }
        }
    };

    if let Some(peer) = approved {
        let mut guard = writer.lock().await;
        let _ = guard
            .send_response(id, json!({ "status": "approved", "peer": peer }))
            .await;
    } else {
        let mut guard = writer.lock().await;
        let _ = guard
            .send_error(
                Some(id),
                -32000,
                format!("Peer or pending consent matching '{node_id}' not found"),
            )
            .await;
    }
}

/// Pins an existing peer at the given trust tier. Returns the updated peer when found.
fn pin_with_tier(reg: &mut PeerRegistry, node_id: &str, tier: TrustTier) -> Option<MeshPeer> {
    if let Some(mut peer) = reg.find_peer(node_id).cloned() {
        peer.trust_tier = tier;
        let _ = reg.pin_peer(peer.clone());
        Some(peer)
    } else {
        None
    }
}

pub(super) async fn scm_mesh_reject_consent(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    node_id: String,
) {
    let mut dropped = false;

    // Tool-consent requests (#636) resolve first — same precedence as the
    // approve path.
    if let Some(ref srv) = shared.mesh_server {
        let router = srv.state.stream_router.read().await.clone();
        if let Some(router) = router {
            match router.decide_tool_consent(&node_id, false).await {
                Ok(Some(req)) => {
                    let mut guard = writer.lock().await;
                    let _ = guard
                        .send_response(id, json!({ "status": "rejected", "tool_consent": req }))
                        .await;
                    return;
                }
                Err(msg) => {
                    let mut guard = writer.lock().await;
                    let _ = guard.send_error(Some(id), -32000, msg).await;
                    return;
                }
                Ok(None) => {}
            }
        }
    }

    if let Some(ref srv) = shared.mesh_server {
        match srv.reject_consent_flexible(&node_id).await {
            Ok(d) => dropped = d,
            Err(e) => {
                let mut guard = writer.lock().await;
                let _ = guard.send_error(Some(id), -32000, e.to_string()).await;
                return;
            }
        }
    }

    let (_, peers_path) = get_state_paths(shared);
    if let Some(ref srv) = shared.mesh_server {
        refresh_registry(&srv.state.registry).await;
        let mut reg = srv.state.registry.write().await;
        if let Some(id_found) = reg.find_peer_id(&node_id) {
            let _ = reg.unpin_peer(&id_found);
            dropped = true;
        }
    } else if let Ok(mut reg) = PeerRegistry::load_or_create(&peers_path) {
        if let Some(id_found) = reg.find_peer_id(&node_id) {
            let _ = reg.unpin_peer(&id_found);
            dropped = true;
        }
    }

    let mut guard = writer.lock().await;
    let _ = guard
        .send_response(
            id,
            json!({ "status": "rejected", "node_id": node_id, "dropped": dropped }),
        )
        .await;
}

pub(super) async fn scm_mesh_block(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    identifier: String,
) {
    if let Some(ref srv) = shared.mesh_server {
        match srv.block_peer(&identifier).await {
            Ok(Some(peer)) => {
                if let Some(ref router) = shared.mesh_router {
                    router.disconnect_peer(&peer.node_id).await;
                }
                if let Some(ref bridge) = shared.mesh_bridge {
                    bridge.unregister_peer(&peer.node_id).await;
                }
                let mut guard = writer.lock().await;
                let _ = guard
                    .send_response(id, json!({ "status": "blocked", "peer": peer }))
                    .await;
                return;
            }
            Ok(None) => {}
            Err(e) => {
                let mut guard = writer.lock().await;
                let _ = guard
                    .send_error(Some(id), -32000, format!("Failed to block peer: {e}"))
                    .await;
                return;
            }
        }
    }

    let (_, peers_path) = get_state_paths(shared);
    match PeerRegistry::load_or_create(&peers_path) {
        Ok(mut reg) => match reg.block_peer(&identifier, None) {
            Ok(Some(peer)) => {
                let mut guard = writer.lock().await;
                let _ = guard
                    .send_response(id, json!({ "status": "blocked", "peer": peer }))
                    .await;
            }
            Ok(None) => {
                let mut guard = writer.lock().await;
                let _ = guard
                    .send_error(
                        Some(id),
                        -32000,
                        format!("Peer matching '{identifier}' not found in registry"),
                    )
                    .await;
            }
            Err(e) => {
                let mut guard = writer.lock().await;
                let _ = guard
                    .send_error(Some(id), -32000, format!("Disk write error: {e}"))
                    .await;
            }
        },
        Err(e) => {
            let mut guard = writer.lock().await;
            let _ = guard
                .send_error(Some(id), -32000, format!("Peer registry error: {e}"))
                .await;
        }
    }
}

pub(super) async fn scm_mesh_unblock(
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

    if let Some(ref srv) = shared.mesh_server {
        match srv.unblock_peer(&identifier, tier).await {
            Ok(Some(peer)) => {
                let mut guard = writer.lock().await;
                let _ = guard
                    .send_response(id, json!({ "status": "unblocked", "peer": peer }))
                    .await;
                return;
            }
            Ok(None) => {}
            Err(e) => {
                let mut guard = writer.lock().await;
                let _ = guard
                    .send_error(Some(id), -32000, format!("Failed to unblock peer: {e}"))
                    .await;
                return;
            }
        }
    }

    let (_, peers_path) = get_state_paths(shared);
    match PeerRegistry::load_or_create(&peers_path) {
        Ok(mut reg) => match reg.unblock_peer(&identifier, tier) {
            Ok(Some(peer)) => {
                let mut guard = writer.lock().await;
                let _ = guard
                    .send_response(id, json!({ "status": "unblocked", "peer": peer }))
                    .await;
            }
            Ok(None) => {
                let mut guard = writer.lock().await;
                let _ = guard
                    .send_error(
                        Some(id),
                        -32000,
                        format!("Peer matching '{identifier}' not found in registry"),
                    )
                    .await;
            }
            Err(e) => {
                let mut guard = writer.lock().await;
                let _ = guard
                    .send_error(Some(id), -32000, format!("Disk write error: {e}"))
                    .await;
            }
        },
        Err(e) => {
            let mut guard = writer.lock().await;
            let _ = guard
                .send_error(Some(id), -32000, format!("Peer registry error: {e}"))
                .await;
        }
    }
}

pub(super) async fn scm_mesh_remove_peer(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    identifier: String,
) {
    if let Some(ref srv) = shared.mesh_server {
        match srv.remove_peer(&identifier).await {
            Ok(Some(peer)) => {
                if let Some(ref router) = shared.mesh_router {
                    router.disconnect_peer(&peer.node_id).await;
                }
                if let Some(ref bridge) = shared.mesh_bridge {
                    bridge.unregister_peer(&peer.node_id).await;
                }
                let mut guard = writer.lock().await;
                let _ = guard
                    .send_response(id, json!({ "status": "removed", "peer": peer }))
                    .await;
                return;
            }
            Ok(None) => {}
            Err(e) => {
                let mut guard = writer.lock().await;
                let _ = guard
                    .send_error(Some(id), -32000, format!("Failed to remove peer: {e}"))
                    .await;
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
                let _ = guard
                    .send_response(id, json!({ "status": "removed", "peer": removed }))
                    .await;
            } else {
                let mut guard = writer.lock().await;
                let _ = guard
                    .send_error(
                        Some(id),
                        -32000,
                        format!("Peer matching '{identifier}' not found in registry"),
                    )
                    .await;
            }
        }
        Err(e) => {
            let mut guard = writer.lock().await;
            let _ = guard
                .send_error(Some(id), -32000, format!("Peer registry error: {e}"))
                .await;
        }
    }
}

pub(super) async fn scm_mesh_set_tier(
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
            let _ = guard.send_error(Some(id), -32000, e).await;
            return;
        }
    };

    if let Some(ref srv) = shared.mesh_server {
        match srv.set_peer_tier(&identifier, tier).await {
            Ok(Some(peer)) => {
                let mut guard = writer.lock().await;
                let _ = guard
                    .send_response(id, json!({ "status": "updated", "peer": peer }))
                    .await;
                return;
            }
            Ok(None) => {}
            Err(e) => {
                let mut guard = writer.lock().await;
                let _ = guard
                    .send_error(Some(id), -32000, format!("Failed to set tier: {e}"))
                    .await;
                return;
            }
        }
    }

    let (_, peers_path) = get_state_paths(shared);
    match PeerRegistry::load_or_create(&peers_path) {
        Ok(mut reg) => match reg.set_tier(&identifier, tier) {
            Ok(Some(peer)) => {
                let mut guard = writer.lock().await;
                let _ = guard
                    .send_response(id, json!({ "status": "updated", "peer": peer }))
                    .await;
            }
            Ok(None) => {
                let mut guard = writer.lock().await;
                let _ = guard
                    .send_error(
                        Some(id),
                        -32000,
                        format!("Peer matching '{identifier}' not found in registry"),
                    )
                    .await;
            }
            Err(e) => {
                let mut guard = writer.lock().await;
                let _ = guard
                    .send_error(Some(id), -32000, format!("Disk write error: {e}"))
                    .await;
            }
        },
        Err(e) => {
            let mut guard = writer.lock().await;
            let _ = guard
                .send_error(Some(id), -32000, format!("Peer registry error: {e}"))
                .await;
        }
    }
}

// ---- Mailbox oversight RPC (issue #136): read-only views over the local ----
// ---- store-and-forward mailbox. Every leg degrades to an empty shape. ----

fn scm_mailbox_now_secs() -> u64 {
    kervan_core::utils::time::now_secs()
}

async fn scm_mailbox_resolve(
    shared: &SharedState,
) -> Option<Arc<kervan_core::mesh::mailbox::AgentMailbox>> {
    let srv = shared.mesh_server.as_ref()?;
    let router = srv.state.stream_router.read().await.clone()?;
    router.mailbox().await
}

async fn scm_mailbox_peers(shared: &SharedState) -> Vec<MeshPeer> {
    if let Some(ref srv) = shared.mesh_server {
        refresh_registry(&srv.state.registry).await;
        return srv.state.registry.read().await.list_peers();
    }
    Vec::new()
}

fn scm_mailbox_message_json(
    envelope: &kervan_core::mesh::mailbox::MailboxEnvelope,
    peers: &[MeshPeer],
    own: Option<(&str, &str)>,
) -> serde_json::Value {
    // Envelope endpoints are node URNs; registry peers key on the bare hex id.
    let sender_node_id =
        kervan_core::mesh::mailbox::node_id_from_urn(&envelope.from_node).unwrap_or_default();
    let matched = peers.iter().find(|peer| peer.node_id == sender_node_id);
    // Self-addressed mail (from == own urn, loopback notes) never matches a
    // pinned peer: resolve provenance to "self" instead of the misleading
    // "unknown_peer" (issue #186). The "self" attestation status is earned —
    // the signature must verify against the node's OWN key, because the
    // inbound gate only checks the *sender peer's* pinned key, so a pinned
    // peer could otherwise forge `from_node = our urn` mail.
    let self_key: Option<&str> =
        own.and_then(|(urn, key)| (urn == envelope.from_node).then_some(key));
    let is_self = self_key.is_some();
    let attestation_status = if let Some(own_key) = self_key {
        if envelope.attestation.is_none() {
            "missing"
        } else if envelope.verify_attestation(own_key) {
            "self"
        } else {
            "invalid"
        }
    } else {
        match envelope.attestation {
            None => "missing",
            Some(_) => match matched {
                Some(peer) if envelope.verify_attestation(&peer.public_key_base64) => "verified",
                Some(_) => "invalid",
                None => "unknown_peer",
            },
        }
    };
    json!({
        "message_id": envelope.message_id,
        "from": envelope.from_node,
        "to": envelope.to_node,
        "type": envelope.message_type.as_str(),
        "payload": envelope.payload,
        "correlation_id": envelope.correlation_id,
        "reply_to": envelope.reply_to,
        "created_at": envelope.created_at,
        "expires_at": envelope.expires_at,
        "ref_artifact_urn": envelope.ref_artifact_urn,
        "ref_artifact_hash": envelope.ref_artifact_hash,
        "sender_tier": envelope.sender_tier,
        "provenance": {
            "peer": if is_self {
                "self".to_string()
            } else {
                matched
                    .map(|peer| peer.node_id.clone())
                    .unwrap_or_else(|| "unknown_peer".to_string())
            },
            "alias": if is_self {
                Some("self".to_string())
            } else {
                matched.map(|peer| peer.alias.clone())
            },
            "tier": if is_self {
                Some(envelope.sender_tier)
            } else {
                matched.map(|peer| peer.trust_tier)
            },
            "attestation": attestation_status,
        },
    })
}

pub(super) async fn scm_mailbox_list(shared: &SharedState, writer: WriterRef<'_>, id: RequestId) {
    let peers = scm_mailbox_peers(shared).await;
    let mut inbox: Vec<serde_json::Value> = Vec::new();
    let mut outbox: Vec<serde_json::Value> = Vec::new();
    let mut queued: Vec<serde_json::Value> = Vec::new();
    let mut expired: Vec<serde_json::Value> = Vec::new();

    if let Some(mb) = scm_mailbox_resolve(shared).await {
        let identity = mb.identity();
        let own = Some((
            identity.node_urn.as_str(),
            identity.public_key_base64.as_str(),
        ));
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut outbox_slot: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        for envelope in mb.inbox_snapshot().await {
            seen.insert(envelope.message_id.clone());
            inbox.push(scm_mailbox_message_json(&envelope, &peers, own));
        }
        for entry in mb.journal().await {
            let message = scm_mailbox_message_json(&entry.envelope, &peers, own);
            match entry.event {
                kervan_core::mesh::mailbox::MailboxJournalEvent::Delivered => {
                    if seen.insert(entry.envelope.message_id.clone()) {
                        inbox.push(message);
                    }
                }
                kervan_core::mesh::mailbox::MailboxJournalEvent::Queued
                | kervan_core::mesh::mailbox::MailboxJournalEvent::Acked => {
                    // One Outbox row per message: an acked message carries both
                    // a Queued and an Acked record, and the later event wins.
                    match outbox_slot.get(&entry.envelope.message_id) {
                        Some(&slot) => outbox[slot] = message,
                        None => {
                            outbox_slot.insert(entry.envelope.message_id.clone(), outbox.len());
                            outbox.push(message);
                        }
                    }
                }
                kervan_core::mesh::mailbox::MailboxJournalEvent::Expired
                | kervan_core::mesh::mailbox::MailboxJournalEvent::Stale => {
                    expired.push(message);
                }
                _ => {}
            }
        }
        for (target_node_id, envelopes) in mb.outbound_snapshot().await {
            for envelope in envelopes {
                let mut message = scm_mailbox_message_json(&envelope, &peers, own);
                message["queued_peer"] = json!(target_node_id);
                queued.push(message);
            }
        }
    }

    let mut guard = writer.lock().await;
    let _ = guard
        .send_response(
            id,
            json!({
                "folders": {
                    "inbox": inbox,
                    "outbox": outbox,
                    "queued": queued,
                    "expired": expired,
                },
                "generated_at": scm_mailbox_now_secs(),
            }),
        )
        .await;
}

pub(super) async fn scm_mailbox_detail(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    message_id: String,
) {
    let peers = scm_mailbox_peers(shared).await;
    let mut message: Option<serde_json::Value> = None;
    if let Some(mb) = scm_mailbox_resolve(shared).await {
        let identity = mb.identity();
        let own = Some((
            identity.node_urn.as_str(),
            identity.public_key_base64.as_str(),
        ));
        message = mb
            .journal()
            .await
            .iter()
            .find(|entry| entry.envelope.message_id == message_id)
            .map(|entry| scm_mailbox_message_json(&entry.envelope, &peers, own));
        if message.is_none() {
            message = mb
                .inbox_snapshot()
                .await
                .iter()
                .find(|envelope| envelope.message_id == message_id)
                .map(|envelope| scm_mailbox_message_json(envelope, &peers, own));
        }
        if message.is_none() {
            message = mb
                .outbound_snapshot()
                .await
                .iter()
                .flat_map(|(_, envelopes)| envelopes.iter())
                .find(|envelope| envelope.message_id == message_id)
                .map(|envelope| scm_mailbox_message_json(envelope, &peers, own));
        }
    }

    let mut guard = writer.lock().await;
    let _ = guard.send_response(id, json!({ "message": message })).await;
}

pub(super) async fn scm_mailbox_thread(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    correlation_id: String,
) {
    let peers = scm_mailbox_peers(shared).await;
    let mut own: Option<(String, String)> = None;
    let mut envelopes: Vec<kervan_core::mesh::mailbox::MailboxEnvelope> = Vec::new();
    if let Some(mb) = scm_mailbox_resolve(shared).await {
        let identity = mb.identity();
        own = Some((
            identity.node_urn.clone(),
            identity.public_key_base64.clone(),
        ));
        envelopes.extend(mb.inbox_snapshot().await);
        for (_, outbound) in mb.outbound_snapshot().await {
            envelopes.extend(outbound);
        }
        // Delivered/expired/acked mail lives only in the journal — without it
        // the thread of a retired message would come back empty.
        for entry in mb.journal().await {
            envelopes.push(entry.envelope);
        }
    }
    let thread = kervan_core::mesh::mailbox::mailbox_thread(envelopes, &correlation_id);
    let messages: Vec<serde_json::Value> = thread
        .iter()
        .map(|envelope| {
            scm_mailbox_message_json(
                envelope,
                &peers,
                own.as_ref().map(|(urn, key)| (urn.as_str(), key.as_str())),
            )
        })
        .collect();

    let mut guard = writer.lock().await;
    let _ = guard
        .send_response(
            id,
            json!({ "correlation_id": correlation_id, "messages": messages }),
        )
        .await;
}

pub(super) async fn scm_mailbox_health(shared: &SharedState, writer: WriterRef<'_>, id: RequestId) {
    let peers = scm_mailbox_peers(shared).await;
    let mut peer_rows: Vec<serde_json::Value> = Vec::new();
    let mut journal_stats = serde_json::Value::Null;
    if let Some(mb) = scm_mailbox_resolve(shared).await {
        let inbox = mb.inbox_snapshot().await;
        let journal = mb.journal().await;
        let stats = mb.stats().await;
        journal_stats = json!({
            "outbound_pending": stats.outbound_pending,
            "peers_with_pending": stats.peers_with_pending,
            "inbox_depth": stats.inbox_depth,
            "outbound_dropped": stats.outbound_dropped,
            "inbox_dropped": stats.inbox_dropped,
            "delivered_total": stats.delivered_total,
            "duplicates_suppressed": stats.duplicates_suppressed,
            "expired_dropped": stats.expired_dropped,
            "stale_dropped": stats.stale_dropped,
            "rejected_total": stats.rejected_total,
            "acked_total": stats.acked_total,
            "wakes_fired": stats.wakes_fired,
        });
        for peer in &peers {
            let inbox_depth = inbox
                .iter()
                .filter(|envelope| {
                    kervan_core::mesh::mailbox::node_id_from_urn(&envelope.from_node)
                        == Some(peer.node_id.as_str())
                })
                .count();
            let outbound_depth = mb.pending_outbound(&peer.node_id).await;
            let drops = journal
                .iter()
                .filter(|entry| {
                    entry.peer_node_id.as_deref() == Some(peer.node_id.as_str())
                        && matches!(
                            entry.event,
                            kervan_core::mesh::mailbox::MailboxJournalEvent::OutboundDropped
                                | kervan_core::mesh::mailbox::MailboxJournalEvent::InboxDropped
                        )
                })
                .count();
            peer_rows.push(json!({
                "peer": peer.node_id,
                "alias": peer.alias,
                "tier": peer.trust_tier,
                "inbox_depth": inbox_depth,
                "inbox_capacity": mb.capacity(),
                "outbound_depth": outbound_depth,
                "drops": drops,
            }));
        }
    }

    let mut guard = writer.lock().await;
    let _ = guard
        .send_response(
            id,
            json!({ "peers": peer_rows, "journal_stats": journal_stats }),
        )
        .await;
}

#[cfg(test)]
mod mailbox_message_json_tests {
    use super::*;
    use kervan_core::mesh::mailbox::{MailboxEnvelope, MailboxMessageType};

    fn identity(alias: &str) -> NodeIdentity {
        NodeIdentity::generate(Some(alias.to_string()))
    }

    fn peer_record(id: &NodeIdentity, tier: TrustTier) -> MeshPeer {
        MeshPeer {
            node_id: id.node_id.clone(),
            node_urn: id.node_urn.clone(),
            alias: id.alias.clone(),
            public_key_base64: id.public_key_base64.clone(),
            trust_tier: tier,
            endpoints: vec![],
            first_seen_at: 1,
            last_seen_at: 1,
            pinned_at: 1,
            allowed_projects: vec!["*".to_string()],
            last_seen_seq: 0,
        }
    }

    fn envelope(sender: &NodeIdentity, receiver: &NodeIdentity) -> MailboxEnvelope {
        MailboxEnvelope::new(
            sender.node_urn.clone(),
            receiver.node_urn.clone(),
            MailboxMessageType::StatusPing,
            serde_json::json!({ "note": "hi" }),
        )
    }

    #[test]
    fn message_json_resolves_provenance_by_node_id() {
        let sender = identity("sender");
        let receiver = identity("receiver");
        let envelope = envelope(&sender, &receiver).signed(&sender).unwrap();
        let peers = vec![peer_record(&sender, TrustTier::Worker)];

        let value = scm_mailbox_message_json(&envelope, &peers, None);
        let provenance = &value["provenance"];
        assert_eq!(
            provenance["peer"].as_str(),
            Some(sender.node_id.as_str()),
            "from_node is a URN while peers key on the bare hex node id"
        );
        assert_eq!(provenance["alias"].as_str(), Some("sender"));
        assert_eq!(provenance["tier"].as_str(), Some("worker"));
        assert_eq!(provenance["attestation"].as_str(), Some("verified"));
    }

    #[test]
    fn message_json_degrades_unpinned_and_unattested_senders() {
        let sender = identity("sender");
        let receiver = identity("receiver");

        let mut bare = envelope(&sender, &receiver);
        bare.ref_artifact_urn = Some("urn:kervan:artifact:proj:x".to_string());
        bare.ref_artifact_hash = Some("hash-v1".to_string());
        let value = scm_mailbox_message_json(&bare, &[], None);
        assert_eq!(value["provenance"]["peer"].as_str(), Some("unknown_peer"));
        assert_eq!(value["provenance"]["attestation"].as_str(), Some("missing"));
        assert_eq!(
            value["ref_artifact_urn"].as_str(),
            Some("urn:kervan:artifact:proj:x")
        );
        assert_eq!(value["ref_artifact_hash"].as_str(), Some("hash-v1"));

        let attested = envelope(&sender, &receiver).signed(&sender).unwrap();
        let value = scm_mailbox_message_json(&attested, &[], None);
        assert_eq!(
            value["provenance"]["attestation"].as_str(),
            Some("unknown_peer")
        );
    }

    #[test]
    fn message_json_flags_key_mismatch_as_invalid() {
        let sender = identity("sender");
        let impostor = identity("impostor");
        let receiver = identity("receiver");
        let envelope = envelope(&sender, &receiver).signed(&sender).unwrap();
        let mut foreign_key = peer_record(&sender, TrustTier::Worker);
        foreign_key.public_key_base64 = impostor.public_key_base64.clone();
        let peers = vec![foreign_key];

        let value = scm_mailbox_message_json(&envelope, &peers, None);
        assert_eq!(
            value["provenance"]["peer"].as_str(),
            Some(sender.node_id.as_str())
        );
        assert_eq!(value["provenance"]["attestation"].as_str(), Some("invalid"));
    }

    /// Self-addressed mail (from == own urn) resolves provenance to "self",
    /// not "unknown_peer" — even when attested and unpinned (issue #186).
    #[test]
    fn message_json_resolves_self_addressed_as_self() {
        let me = identity("me");
        let envelope = envelope(&me, &me).signed(&me).unwrap();
        let value = scm_mailbox_message_json(
            &envelope,
            &[],
            Some((me.node_urn.as_str(), me.public_key_base64.as_str())),
        );
        let provenance = &value["provenance"];
        assert_eq!(provenance["peer"].as_str(), Some("self"));
        assert_eq!(provenance["alias"].as_str(), Some("self"));
        assert_eq!(provenance["attestation"].as_str(), Some("self"));
        assert_eq!(provenance["tier"].as_str(), Some("worker"));
    }

    /// Unsigned loopback mail is "self" provenance with a "missing"
    /// attestation — the peer/alias resolution must not depend on signing.
    #[test]
    fn message_json_self_addressed_unsigned_is_missing_attestation() {
        let me = identity("me");
        let envelope = envelope(&me, &me);
        let value = scm_mailbox_message_json(
            &envelope,
            &[],
            Some((me.node_urn.as_str(), me.public_key_base64.as_str())),
        );
        assert_eq!(value["provenance"]["peer"].as_str(), Some("self"));
        assert_eq!(value["provenance"]["attestation"].as_str(), Some("missing"));
    }

    /// A pinned peer can deliver mail whose `from_node` string-equals our own
    /// URN (the inbound gate verifies against the *sender's* pinned key, and
    /// `signer_node_urn == from_node` is a plain string check). Such a forged
    /// envelope must render "invalid" — under the pre-fix rule it showed
    /// "self" because any present attestation was trusted (issue #186).
    #[test]
    fn message_json_rejects_forged_self_attestation() {
        let me = identity("me");
        let forger = identity("forger");
        let mut forged = envelope(&me, &me).signed(&forger).unwrap();
        // Spoof the signer URN to pass the `signer_node_urn == from_node`
        // string check while keeping the forger's signature bytes.
        if let Some(attestation) = forged.attestation.as_mut() {
            attestation.signer_node_urn = me.node_urn.clone();
        }
        let value = scm_mailbox_message_json(
            &forged,
            &[],
            Some((me.node_urn.as_str(), me.public_key_base64.as_str())),
        );
        assert_eq!(value["provenance"]["peer"].as_str(), Some("self"));
        assert_eq!(value["provenance"]["attestation"].as_str(), Some("invalid"));
    }
}

/// Live-daemon loopback repro (issue #186 follow-up): the operator's daemon
/// renders GENUINE self-addressed mail as attestation "invalid", while every
/// in-memory unit test verifies fine. This module replays the exact live
/// sequence — persisted identity load (parse_persisted from a temp
/// `mesh_identity.json` in the on-disk file format) → AgentMailbox →
/// build_envelope-shaped loopback send → drain → journal Delivered entry —
/// and hex-diffs the signing bytes at sign time vs verify time to expose ANY
/// byte divergence between the two.
#[cfg(test)]
mod live_loopback_attestation_repro {
    use super::scm_mailbox_message_json;
    use kervan_core::mesh::identity::NodeIdentity;
    use kervan_core::mesh::mailbox::{
        AgentMailbox, MailboxEnvelope, MailboxJournalEvent, MailboxMessageType,
    };

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// The canonical signing bytes exactly as `MailboxEnvelope::signing_bytes`
    /// computes them: the envelope clone with the attestation cleared.
    fn signing_bytes(envelope: &MailboxEnvelope) -> Vec<u8> {
        let mut unsigned = envelope.clone();
        unsigned.attestation = None;
        serde_json::to_vec(&unsigned).expect("serialize unsigned envelope")
    }

    /// Byte-level diff of two hex dumps; returns a human-readable divergence
    /// report (empty when identical).
    fn hex_diff(a: &[u8], b: &[u8]) -> String {
        if a == b {
            return String::new();
        }
        let mut report = format!(
            "SIGN-TIME  ({} bytes): {}\nVERIFY-TIME ({} bytes): {}\n",
            a.len(),
            hex(a),
            b.len(),
            hex(b)
        );
        for (i, (x, y)) in a.iter().zip(b.iter()).enumerate() {
            if x != y {
                report.push_str(&format!(
                    "  first divergent byte at offset {i}: sign=0x{x:02x} verify=0x{y:02x}\n"
                ));
                break;
            }
        }
        if a.len() != b.len() {
            report.push_str(&format!("  length differs: {} vs {}\n", a.len(), b.len()));
        }
        report
    }

    /// The live daemon bootstrap sequence: mint-or-load the identity from the
    /// persisted file (restart path — `parse_persisted`), build the mailbox
    /// exactly like main.rs, and loopback-send a build_envelope-shaped
    /// self-addressed mail. The journal's Delivered envelope must verify
    /// against the node's OWN key and render attestation "self".
    #[tokio::test]
    async fn live_loopback_self_mail_verifies_and_renders_self() {
        let dir = tempfile::TempDir::new().expect("temp state dir");
        let id_path = dir.path().join("mesh_identity.json");

        // Mint (first boot) — save_to writes the exact live file format.
        let minted = NodeIdentity::load_or_create(&id_path, Some("live-node".to_string()))
            .expect("mint identity");
        // Restart path — the daemon loads from disk via parse_persisted.
        let loaded = NodeIdentity::load_or_create(&id_path, None).expect("reload identity");
        assert_eq!(
            minted.node_id, loaded.node_id,
            "restart must preserve the node identity"
        );
        assert_eq!(
            minted.public_key_base64, loaded.public_key_base64,
            "public key field must match the persisted seed"
        );

        let mailbox = AgentMailbox::new(loaded.clone());
        let self_urn = loaded.node_urn.clone();

        // Exactly what mailbox_tool::build_envelope produces for
        // {"action":"send","to":"self","payload":…}.
        let payload = "loopback note — redeploy went out, checks green ✅";
        let envelope = MailboxEnvelope::new(
            self_urn.clone(),
            self_urn.clone(),
            MailboxMessageType::StatusPing,
            serde_json::json!({ "text": payload }),
        );
        let sign_time_bytes = signing_bytes(&envelope);
        let message_id = envelope.message_id.clone();

        mailbox.send(envelope).await.expect("loopback send");

        // The UI renders the journal's Delivered entry (scm_mailbox_list).
        let journal = mailbox.journal().await;
        let delivered = journal
            .iter()
            .find(|entry| {
                entry.event == MailboxJournalEvent::Delivered
                    && entry.envelope.message_id == message_id
            })
            .expect("delivered journal entry for the loopback mail");

        let verify_time_bytes = signing_bytes(&delivered.envelope);
        let divergence = hex_diff(&sign_time_bytes, &verify_time_bytes);
        assert!(
            divergence.is_empty(),
            "signing bytes diverged between sign time and verify time:\n{divergence}"
        );

        assert!(
            delivered
                .envelope
                .verify_attestation(&loaded.public_key_base64),
            "genuine loopback mail must verify against the node's own key"
        );

        let value = scm_mailbox_message_json(
            &delivered.envelope,
            &[],
            Some((loaded.node_urn.as_str(), loaded.public_key_base64.as_str())),
        );
        assert_eq!(value["provenance"]["peer"].as_str(), Some("self"));
        assert_eq!(
            value["provenance"]["attestation"].as_str(),
            Some("self"),
            "genuine self-attested loopback mail must render attestation 'self', not 'invalid'"
        );
    }

    /// The queue/clone path must never round-trip the envelope through serde.
    /// If any hop between sign and verify re-serializes (queue persistence, a
    /// future journal file, the wake payload), the signature must still hold —
    /// serde Value/enum/u64 non-determinism would otherwise break it silently.
    #[tokio::test]
    async fn loopback_survives_a_serde_round_trip_of_the_envelope() {
        let identity = NodeIdentity::from_seed(&[7u8; 32], Some("rt-node".to_string()));
        let mailbox = AgentMailbox::new(identity.clone());
        let self_urn = identity.node_urn.clone();

        let envelope = MailboxEnvelope::new(
            self_urn.clone(),
            self_urn.clone(),
            MailboxMessageType::TaskRequest,
            serde_json::json!({ "text": "carry {\"nested\": true} unicode ✓ — seed 7" }),
        )
        .with_tier(kervan_core::mesh::peers::TrustTier::Worker);
        let message_id = envelope.message_id.clone();
        mailbox.send(envelope).await.expect("loopback send");

        let journal = mailbox.journal().await;
        let entry = journal
            .iter()
            .find(|e| {
                e.event == MailboxJournalEvent::Delivered && e.envelope.message_id == message_id
            })
            .expect("delivered entry");

        // Round-trip the envelope exactly like any JSON persistence hop would.
        let wire = serde_json::to_vec(&entry.envelope).expect("serialize envelope");
        let round_tripped: MailboxEnvelope = serde_json::from_slice(&wire).expect("parse envelope");
        assert_eq!(
            signing_bytes(&round_tripped),
            signing_bytes(&entry.envelope),
            "a serde round trip must not alter the canonical signing bytes"
        );
        assert!(
            round_tripped.verify_attestation(&identity.public_key_base64),
            "signature must survive a serde round trip"
        );
    }
}
